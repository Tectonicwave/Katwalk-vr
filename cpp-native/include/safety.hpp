#pragma once

#include <algorithm>
#include <cerrno>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <functional>
#include <limits>
#include <span>
#include <stdexcept>
#include <system_error>
#include <type_traits>
#include <utility>

#include <fcntl.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>

namespace kat::safety {

inline bool ensure_owned_directory(const std::string& path, mode_t mode = 0755) {
    if (::mkdir(path.c_str(), mode) != 0 && errno != EEXIST)
        return false;
    struct stat st{};
    if (::lstat(path.c_str(), &st) != 0 || !S_ISDIR(st.st_mode) || st.st_uid != ::getuid())
        return false;
    if ((st.st_mode & 0022) != 0 &&
        ::chmod(path.c_str(), (st.st_mode & 0777) & ~0022u) != 0)
        return false;

    return true;
}

inline bool owned_shared_file(const struct stat& st) noexcept {
    return S_ISREG(st.st_mode) && st.st_uid == ::getuid() && st.st_nlink == 1 &&
           (st.st_mode & 0022) == 0;
}

inline bool owned_directory(const struct stat& st) noexcept {
    return S_ISDIR(st.st_mode) && st.st_uid == ::getuid() && (st.st_mode & 0022) == 0;
}

inline bool trusted_shared_parent(const std::string& path) noexcept {
    const auto slash = path.find_last_of('/');
    const std::string parent = slash == std::string::npos ? std::string(".")
                                : slash == 0                 ? std::string("/")
                                                             : path.substr(0, slash);
    struct stat st{};
    if (::lstat(parent.c_str(), &st) != 0)
        return false;
    return owned_directory(st) ||
           (S_ISDIR(st.st_mode) && st.st_uid == 0 && (st.st_mode & S_ISVTX) != 0);
}

namespace detail {

struct PosixClose {
    int operator()(int fd) const noexcept {
        return ::close(fd);
    }
};

struct PosixMunmap {
    int operator()(void* address, std::size_t size) const noexcept {
        return ::munmap(address, size);
    }
};

struct PosixFclose {
    int operator()(std::FILE* file) const noexcept {
        return std::fclose(file);
    }
};

struct PosixWrite {
    ssize_t operator()(int fd, const void* data, std::size_t size) const noexcept {
        return ::write(fd, data, size);
    }
};

struct PosixPwrite {
    ssize_t operator()(int fd, const void* data, std::size_t size, off_t offset) const noexcept {
        return ::pwrite(fd, data, size, offset);
    }
};

struct PosixPread {
    ssize_t operator()(int fd, void* data, std::size_t size, off_t offset) const noexcept {
        return ::pread(fd, data, size, offset);
    }
};

template <class Closer> class UniqueFdImpl {
    static_assert(std::is_nothrow_invocable_r_v<int, Closer&, int>);
    static_assert(std::is_nothrow_move_constructible_v<Closer>);
    static_assert(std::is_nothrow_move_assignable_v<Closer>);

  public:
    UniqueFdImpl() noexcept = default;

    explicit UniqueFdImpl(int fd, Closer closer = {}) noexcept
        : fd_(fd), closer_(std::move(closer)) {}

    ~UniqueFdImpl() noexcept {
        (void)reset();
    }

    UniqueFdImpl(const UniqueFdImpl&) = delete;
    UniqueFdImpl& operator=(const UniqueFdImpl&) = delete;

    UniqueFdImpl(UniqueFdImpl&& other) noexcept
        : fd_(std::exchange(other.fd_, -1)), closer_(std::move(other.closer_)) {}

    UniqueFdImpl& operator=(UniqueFdImpl&& other) noexcept {
        if (this != &other) {
            (void)reset();
            closer_ = std::move(other.closer_);
            fd_ = std::exchange(other.fd_, -1);
        }

        return *this;
    }

    [[nodiscard]] int get() const noexcept {
        return fd_;
    }

    [[nodiscard]] explicit operator bool() const noexcept {
        return fd_ >= 0;
    }

    // Transfer ownership without closing. The caller becomes responsible for
    // exactly one close attempt; close(2) is deliberately never retried on EINTR.
    [[nodiscard]] int release() noexcept {
        return std::exchange(fd_, -1);
    }

    // Close the current descriptor once, then optionally adopt fd. Returning
    // the close result lets explicit callers observe errors; destruction ignores it.
    int reset(int fd = -1) noexcept {
        if (fd_ == fd)
            return 0;

        const int old = std::exchange(fd_, fd);

        return old >= 0 ? closer_(old) : 0;
    }

    int close() noexcept {
        return reset();
    }

  private:
    int fd_ = -1;
    [[no_unique_address]] Closer closer_{};
};

template <class Unmapper> class MappedRegionImpl {
    static_assert(std::is_nothrow_invocable_r_v<int, Unmapper&, void*, std::size_t>);
    static_assert(std::is_nothrow_move_constructible_v<Unmapper>);
    static_assert(std::is_nothrow_move_assignable_v<Unmapper>);

  public:
    MappedRegionImpl() noexcept = default;

    explicit MappedRegionImpl(std::size_t bytes, int protection = PROT_READ | PROT_WRITE,
                              int flags = MAP_PRIVATE | MAP_ANONYMOUS, int fd = -1,
                              off_t offset = 0, Unmapper unmapper = {})
        : unmapper_(std::move(unmapper)) {
        if (bytes == 0)
            throw std::invalid_argument("cannot map zero bytes");

        address_ = ::mmap(nullptr, bytes, protection, flags, fd, offset);

        if (address_ == MAP_FAILED) {
            const int error = errno;

            throw std::system_error(error, std::generic_category(), "mmap");
        }

        size_ = bytes;
    }

    ~MappedRegionImpl() noexcept {
        (void)reset();
    }

    MappedRegionImpl(const MappedRegionImpl&) = delete;
    MappedRegionImpl& operator=(const MappedRegionImpl&) = delete;

    MappedRegionImpl(MappedRegionImpl&& other) noexcept
        : address_(std::exchange(other.address_, MAP_FAILED)), size_(std::exchange(other.size_, 0)),
          unmapper_(std::move(other.unmapper_)) {}

    MappedRegionImpl& operator=(MappedRegionImpl&& other) noexcept {
        if (this != &other) {
            (void)reset();
            unmapper_ = std::move(other.unmapper_);
            address_ = std::exchange(other.address_, MAP_FAILED);
            size_ = std::exchange(other.size_, 0);
        }

        return *this;
    }

    [[nodiscard]] void* get() const noexcept {
        return address_ == MAP_FAILED ? nullptr : address_;
    }

    [[nodiscard]] void* data() const noexcept {
        return get();
    }

    [[nodiscard]] std::size_t size() const noexcept {
        return size_;
    }

    [[nodiscard]] explicit operator bool() const noexcept {
        return address_ != MAP_FAILED;
    }

    // The region is relinquished after one munmap attempt. The result is
    // returned for callers that need to diagnose an unexpected unmap failure.
    int reset() noexcept {
        if (address_ == MAP_FAILED)
            return 0;

        void* old_address = std::exchange(address_, MAP_FAILED);
        const std::size_t old_size = std::exchange(size_, 0);

        return unmapper_(old_address, old_size);
    }

  private:
    void* address_ = MAP_FAILED;
    std::size_t size_ = 0;
    [[no_unique_address]] Unmapper unmapper_{};
};

template <class Closer> class UniqueFileImpl {
    static_assert(std::is_nothrow_invocable_r_v<int, Closer&, std::FILE*>);
    static_assert(std::is_nothrow_move_constructible_v<Closer>);
    static_assert(std::is_nothrow_move_assignable_v<Closer>);

  public:
    UniqueFileImpl() noexcept = default;

    explicit UniqueFileImpl(std::FILE* file, Closer closer = {}) noexcept
        : file_(file), closer_(std::move(closer)) {}

    ~UniqueFileImpl() noexcept {
        (void)reset();
    }

    UniqueFileImpl(const UniqueFileImpl&) = delete;
    UniqueFileImpl& operator=(const UniqueFileImpl&) = delete;

    UniqueFileImpl(UniqueFileImpl&& other) noexcept
        : file_(std::exchange(other.file_, nullptr)), closer_(std::move(other.closer_)) {}

    UniqueFileImpl& operator=(UniqueFileImpl&& other) noexcept {
        if (this != &other) {
            (void)reset();
            closer_ = std::move(other.closer_);
            file_ = std::exchange(other.file_, nullptr);
        }

        return *this;
    }

    [[nodiscard]] std::FILE* get() const noexcept {
        return file_;
    }

    [[nodiscard]] explicit operator bool() const noexcept {
        return file_ != nullptr;
    }

    [[nodiscard]] std::FILE* release() noexcept {
        return std::exchange(file_, nullptr);
    }

    int reset(std::FILE* file = nullptr) noexcept {
        if (file_ == file)
            return 0;

        std::FILE* old = std::exchange(file_, file);

        return old ? closer_(old) : 0;
    }

    int close() noexcept {
        return reset();
    }

  private:
    std::FILE* file_ = nullptr;
    [[no_unique_address]] Closer closer_{};
};

} // namespace detail

using UniqueFd = detail::UniqueFdImpl<detail::PosixClose>;
using MappedRegion = detail::MappedRegionImpl<detail::PosixMunmap>;
using UniqueFile = detail::UniqueFileImpl<detail::PosixFclose>;

inline UniqueFd open_owned_directory(const std::string& path, struct stat& st) {
    UniqueFd directory(::open(path.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW));
    if (!directory || ::fstat(directory.get(), &st) != 0 || !owned_directory(st))
        return {};

    return directory;
}

inline UniqueFd open_owned_shared_at(int directory, const char* name, struct stat& st) {
    UniqueFd fd(::openat(directory, name,
                         O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK, 0600));
    if (!fd || ::fstat(fd.get(), &st) != 0 || !owned_shared_file(st))
        return {};

    return fd;
}

// Owns both the descriptor and its flock. If explicit unlock fails, closing
// the descriptor in destruction still releases the kernel lock.
class LockedFile {
  public:
    explicit LockedFile(UniqueFd fd, int operation = LOCK_EX) : fd_(std::move(fd)) {
        if (!fd_)
            throw std::invalid_argument("cannot lock an invalid descriptor");

        int result;
        do {
            result = ::flock(fd_.get(), operation);
        } while (result < 0 && errno == EINTR);

        if (result < 0) {
            const int error = errno;

            throw std::system_error(error, std::generic_category(), "flock");
        }

        locked_ = true;
    }

    ~LockedFile() noexcept {
        (void)unlock();
        (void)fd_.reset();
    }

    LockedFile(const LockedFile&) = delete;
    LockedFile& operator=(const LockedFile&) = delete;

    LockedFile(LockedFile&& other) noexcept
        : fd_(std::move(other.fd_)), locked_(std::exchange(other.locked_, false)) {}

    LockedFile& operator=(LockedFile&& other) noexcept {
        if (this != &other) {
            (void)unlock();
            (void)fd_.reset();
            fd_ = std::move(other.fd_);
            locked_ = std::exchange(other.locked_, false);
        }

        return *this;
    }

    [[nodiscard]] int fd() const noexcept {
        return fd_.get();
    }

    int unlock() noexcept {
        if (!locked_)
            return 0;

        int result;
        do {
            result = ::flock(fd_.get(), LOCK_UN);
        } while (result < 0 && errno == EINTR);

        if (result == 0)
            locked_ = false;

        return result;
    }

  private:
    UniqueFd fd_;
    bool locked_ = false;
};

constexpr std::size_t checked_add(std::size_t left, std::size_t right) {
    if (right > std::numeric_limits<std::size_t>::max() - left)
        throw std::overflow_error("size addition overflow");

    return left + right;
}

constexpr std::size_t checked_mul(std::size_t left, std::size_t right) {
    if (left != 0 && right > std::numeric_limits<std::size_t>::max() / left)
        throw std::overflow_error("size multiplication overflow");

    return left * right;
}

constexpr std::size_t checked_byte_count(std::size_t count, std::size_t element_size) {
    return checked_mul(count, element_size);
}

template <class T> constexpr std::size_t checked_byte_count(std::size_t count) {
    return checked_mul(count, sizeof(T));
}

template <class T, std::size_t Extent>
std::span<T> checked_span_range(std::span<T, Extent> values, std::size_t offset,
                                std::size_t count) {
    if (offset > values.size() || count > values.size() - offset)
        throw std::out_of_range("span range out of bounds");

    return values.subspan(offset, count);
}

template <class T, std::size_t Extent>
T& checked_span_at(std::span<T, Extent> values, std::size_t index) {
    if (index >= values.size())
        throw std::out_of_range("span index out of bounds");

    return values[index];
}

template <class Writer> void write_all(int fd, std::span<const std::byte> bytes, Writer&& writer) {
    std::size_t completed = 0;
    constexpr std::size_t max_transfer =
        static_cast<std::size_t>(std::numeric_limits<ssize_t>::max());
    while (completed < bytes.size()) {
        const std::size_t request = std::min(bytes.size() - completed, max_transfer);
        const auto result =
            std::invoke(writer, fd, static_cast<const void*>(bytes.data() + completed), request);

        if (result < 0) {
            const int error = errno;

            if (error == EINTR)
                continue;

            throw std::system_error(error, std::generic_category(), "write");
        }

        if (result == 0 || static_cast<std::uintmax_t>(result) > request)
            throw std::system_error(EIO, std::generic_category(), "write made invalid progress");

        completed += static_cast<std::size_t>(result);
    }
}

inline void write_all(int fd, std::span<const std::byte> bytes) {
    write_all(fd, bytes, detail::PosixWrite{});
}

// Fixed-size protocol records must remain one kernel transfer. In particular,
// never retry EINTR or turn a short HID/shared-memory frame into multiple writes:
// the receiver may observe a partial or mixed record. Use write_all only for
// ordinary streams/files where splitting a transfer is valid.
template <class Writer>
void write_frame_once(int fd, std::span<const std::byte> bytes, Writer&& writer) {
    constexpr std::size_t max_transfer =
        static_cast<std::size_t>(std::numeric_limits<ssize_t>::max());
    if (bytes.size() > max_transfer)
        throw std::length_error("fixed frame exceeds the maximum single write size");

    const auto result =
        std::invoke(writer, fd, static_cast<const void*>(bytes.data()), bytes.size());

    if (result < 0) {
        const int error = errno;

        throw std::system_error(error, std::generic_category(), "write fixed frame");
    }

    if (static_cast<std::uintmax_t>(result) != bytes.size())
        throw std::system_error(EIO, std::generic_category(), "short write of fixed frame");
}

inline void write_frame_once(int fd, std::span<const std::byte> bytes) {
    write_frame_once(fd, bytes, detail::PosixWrite{});
}

namespace detail {

inline off_t checked_pread_offset(off_t base, std::size_t displacement) {
    if (base < 0)
        throw std::invalid_argument("pread offset must be non-negative");

    const auto maximum = static_cast<std::uintmax_t>(std::numeric_limits<off_t>::max());
    const auto start = static_cast<std::uintmax_t>(base);

    if (static_cast<std::uintmax_t>(displacement) > maximum - start)
        throw std::overflow_error("pread offset overflow");

    return static_cast<off_t>(start + static_cast<std::uintmax_t>(displacement));
}

} // namespace detail

// Positioned equivalent for fixed-size records, e.g. the legacy 16-byte VR
// input ABI. Exactly one pwrite is issued; EINTR and short writes fail closed.
template <class Writer>
void pwrite_frame_once(int fd, std::span<const std::byte> bytes, off_t offset, Writer&& writer) {
    constexpr std::size_t max_transfer =
        static_cast<std::size_t>(std::numeric_limits<ssize_t>::max());
    if (bytes.size() > max_transfer)
        throw std::length_error("fixed frame exceeds the maximum single pwrite size");

    if (offset < 0)
        throw std::invalid_argument("pwrite offset must be non-negative");

    if (!bytes.empty())
        (void)detail::checked_pread_offset(offset, bytes.size());

    const auto result =
        std::invoke(writer, fd, static_cast<const void*>(bytes.data()), bytes.size(), offset);

    if (result < 0) {
        const int error = errno;

        throw std::system_error(error, std::generic_category(), "pwrite fixed frame");
    }

    if (static_cast<std::uintmax_t>(result) != bytes.size())
        throw std::system_error(EIO, std::generic_category(), "short pwrite of fixed frame");
}

inline void pwrite_frame_once(int fd, std::span<const std::byte> bytes, off_t offset) {
    pwrite_frame_once(fd, bytes, offset, detail::PosixPwrite{});
}

template <class Reader>
void pread_exact(int fd, std::span<std::byte> bytes, off_t offset, Reader&& reader) {
    if (offset < 0)
        throw std::invalid_argument("pread offset must be non-negative");

    std::size_t completed = 0;
    constexpr std::size_t max_transfer =
        static_cast<std::size_t>(std::numeric_limits<ssize_t>::max());
    while (completed < bytes.size()) {
        const std::size_t request = std::min(bytes.size() - completed, max_transfer);
        const off_t current = detail::checked_pread_offset(offset, completed);
        const auto result =
            std::invoke(reader, fd, static_cast<void*>(bytes.data() + completed), request, current);

        if (result < 0) {
            const int error = errno;

            if (error == EINTR)
                continue;

            throw std::system_error(error, std::generic_category(), "pread");
        }

        if (result == 0 || static_cast<std::uintmax_t>(result) > request)
            throw std::system_error(EIO, std::generic_category(),
                                    "pread reached EOF or made invalid progress");

        completed += static_cast<std::size_t>(result);
    }
}

inline void pread_exact(int fd, std::span<std::byte> bytes, off_t offset) {
    pread_exact(fd, bytes, offset, detail::PosixPread{});
}

} // namespace kat::safety
