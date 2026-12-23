#include "safety.hpp"

#include <array>
#include <cerrno>
#include <cstdio>
#include <cstring>
#include <fcntl.h>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>
#include <vector>

namespace {

void require(bool condition, const char* message) {
    if (!condition)
        throw std::runtime_error(message);
}

template <class Exception, class Function>
void require_throws(Function&& function, const char* message) {
    try {
        function();
    } catch (const Exception&) {
        return;
    }

    throw std::runtime_error(message);
}

struct CloseCounter {
    std::shared_ptr<int> calls;

    int operator()(int) const noexcept {
        ++*calls;

        return 0;
    }
};

struct UnmapCounter {
    std::shared_ptr<int> calls;

    int operator()(void* address, std::size_t size) const noexcept {
        ++*calls;

        return ::munmap(address, size);
    }
};

struct FileCloseCounter {
    std::shared_ptr<int> calls;

    int operator()(std::FILE* file) const noexcept {
        ++*calls;

        return std::fclose(file);
    }
};

void test_unique_fd_moves_and_exactly_once_close() {
    auto calls = std::make_shared<int>(0);
    using TestFd = kat::safety::detail::UniqueFdImpl<CloseCounter>;
    {
        TestFd first(10, CloseCounter{calls});
        TestFd second(std::move(first));
        require(!first && second.get() == 10, "UniqueFd move construction transfers ownership");
        TestFd third(11, CloseCounter{calls});
        third = std::move(second);
        require(!second && third.get() == 10, "UniqueFd move assignment transfers ownership");
        require(*calls == 1, "move assignment closes the previous owned descriptor once");
        require(third.close() == 0 && !third, "explicit close releases the descriptor");
        require(third.close() == 0, "repeated close is harmless");
    }

    require(*calls == 2, "each adopted descriptor receives exactly one close attempt");

    int pipe_fds[2]{};
    require(::pipe2(pipe_fds, O_CLOEXEC) == 0, "pipe2 creates real descriptors");
    kat::safety::UniqueFd read_end(pipe_fds[0]);
    kat::safety::UniqueFd write_end(pipe_fds[1]);
    const int raw = read_end.release();
    require(!read_end && ::fcntl(raw, F_GETFD) >= 0, "release transfers descriptor ownership");
    require(::close(raw) == 0, "released descriptor is closed by its new owner");
}

void test_mapped_region_moves_and_invalid_size() {
    auto calls = std::make_shared<int>(0);
    using TestMapping = kat::safety::detail::MappedRegionImpl<UnmapCounter>;
    {
        TestMapping first(4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0,
                          UnmapCounter{calls});
        require(first && first.size() == 4096 && first.data(),
                "mapping exposes valid owned storage");
        TestMapping second(std::move(first));
        require(!first && second && second.size() == 4096,
                "mapping move transfers address and length");
        TestMapping third;
        third = std::move(second);
        require(!second && third, "mapping move assignment transfers ownership");
        require(*calls == 0, "moving a mapping does not unmap it");
        require(third.reset() == 0 && !third, "explicit unmap releases mapping");
        require(third.reset() == 0, "repeated unmap is harmless");
    }

    require(*calls == 1, "mapping is unmapped exactly once");
    require_throws<std::invalid_argument>([] { kat::safety::MappedRegion invalid(0); },
                                          "zero-sized mapping is rejected");
}

void test_unique_file_moves_and_close() {
    auto calls = std::make_shared<int>(0);
    using TestFile = kat::safety::detail::UniqueFileImpl<FileCloseCounter>;
    {
        TestFile first(std::tmpfile(), FileCloseCounter{calls});
        require(static_cast<bool>(first), "tmpfile creates a valid FILE handle");
        TestFile second(std::move(first));
        require(!first && second, "FILE ownership transfers on move");
        TestFile third;
        third = std::move(second);
        require(!second && third, "FILE ownership transfers on move assignment");
        require(third.close() == 0 && !third, "explicit fclose succeeds");
    }

    require(*calls == 1, "FILE handle is closed exactly once");
}

void test_locked_file_releases_lock() {
    char path[] = "/tmp/katwalk-safety-lock-XXXXXX";
    const int raw = ::mkstemp(path);
    require(raw >= 0, "mkstemp creates lock test file");
    kat::safety::UniqueFd owner(raw);
    const int contender_raw = ::open(path, O_RDWR | O_CLOEXEC);
    require(contender_raw >= 0, "second open creates independent lock contender");
    kat::safety::UniqueFd contender(contender_raw);
    {
        kat::safety::LockedFile locked(std::move(owner));
        require(locked.fd() == raw, "LockedFile retains descriptor ownership");
        errno = 0;
        require(::flock(contender.get(), LOCK_EX | LOCK_NB) < 0 &&
                    (errno == EWOULDBLOCK || errno == EAGAIN),
                "second open cannot acquire an exclusive lock while owned");
    }

    require(::flock(contender.get(), LOCK_EX | LOCK_NB) == 0,
            "destroying LockedFile releases lock and descriptor");
    require(::flock(contender.get(), LOCK_UN) == 0, "contender releases test lock");
    contender.reset();
    require(::unlink(path) == 0, "lock test file is removed");
}

void test_checked_arithmetic_and_spans() {
    using kat::safety::checked_add;
    using kat::safety::checked_byte_count;
    using kat::safety::checked_mul;
    using kat::safety::checked_span_at;
    using kat::safety::checked_span_range;
    require(checked_add(4, 5) == 9, "checked_add computes valid sums");
    require(checked_mul(7, 9) == 63, "checked_mul computes valid products");
    require(checked_byte_count<std::uint32_t>(3) == 12, "typed byte count uses element size");
    require_throws<std::overflow_error>([] { (void)checked_add(SIZE_MAX, 1); },
                                        "checked_add rejects overflow");
    require_throws<std::overflow_error>([] { (void)checked_mul(SIZE_MAX, 2); },
                                        "checked_mul rejects overflow");
    require_throws<std::overflow_error>([] { (void)checked_byte_count(SIZE_MAX, 2); },
                                        "checked_byte_count rejects overflow");

    std::array<int, 4> values{10, 20, 30, 40};
    const std::span<int> view(values);
    require(checked_span_at(view, 2) == 30, "checked span access returns in-range element");
    require(checked_span_range(view, 1, 2).size() == 2, "checked span range returns valid subspan");
    require_throws<std::out_of_range>([&] { (void)checked_span_at(view, view.size()); },
                                      "checked span access rejects end index");
    require_throws<std::out_of_range>([&] { (void)checked_span_range(view, 3, 2); },
                                      "checked span range rejects overflow past end");
}

void test_write_all_handles_short_writes_and_eintr() {
    using kat::safety::write_all;
    const std::string source = "partial writes are completed";
    const auto bytes = std::as_bytes(std::span(source.data(), source.size()));
    std::string destination;
    int calls = 0;
    write_all(5, bytes, [&](int fd, const void* data, std::size_t size) -> ssize_t {
        require(fd == 5, "write_all preserves descriptor");
        ++calls;

        if (calls == 1) {
            errno = EINTR;

            return -1;
        }

        const std::size_t amount = std::min<std::size_t>(3, size);
        destination.append(static_cast<const char*>(data), amount);

        return static_cast<ssize_t>(amount);
    });
    require(destination == source && calls > 2,
            "write_all retries EINTR and completes multiple short writes");

    require_throws<std::system_error>(
        [&] { write_all(5, bytes, [](int, const void*, std::size_t) -> ssize_t { return 0; }); },
        "write_all rejects zero progress");
    require_throws<std::system_error>(
        [&] {
            write_all(5, bytes, [](int, const void*, std::size_t) -> ssize_t {
                errno = EIO;

                return -1;
            });
        },
        "write_all propagates non-EINTR errors");
}

void test_fixed_frame_writes_are_single_syscalls() {
    using kat::safety::write_frame_once;
    const std::array<std::byte, 4> frame{std::byte{0x10}, std::byte{0x20}, std::byte{0x30},
                                         std::byte{0x40}};

    int calls = 0;
    write_frame_once(7, frame, [&](int fd, const void* data, std::size_t size) -> ssize_t {
        ++calls;
        require(fd == 7 && data == frame.data() && size == frame.size(),
                "write_frame_once passes the complete fixed frame");
        return static_cast<ssize_t>(size);
    });
    require(calls == 1, "successful fixed frame uses exactly one write");

    calls = 0;
    require_throws<std::system_error>(
        [&] {
            write_frame_once(7, frame, [&](int, const void*, std::size_t) -> ssize_t {
                ++calls;
                errno = EINTR;

                return -1;
            });
        },
        "fixed frame does not retry EINTR");
    require(calls == 1, "EINTR fixed frame failure uses exactly one write");

    calls = 0;
    require_throws<std::system_error>(
        [&] {
            write_frame_once(7, frame, [&](int, const void*, std::size_t size) -> ssize_t {
                ++calls;

                return static_cast<ssize_t>(size - 1);
            });
        },
        "fixed frame rejects a short write");
    require(calls == 1, "short fixed frame is not completed with another write");
}

void test_positioned_frame_writes_are_single_syscalls() {
    using kat::safety::pwrite_frame_once;
    const std::array<std::byte, 4> frame{std::byte{0x10}, std::byte{0x20}, std::byte{0x30},
                                         std::byte{0x40}};

    int calls = 0;
    pwrite_frame_once(
        8, frame, 16, [&](int fd, const void* data, std::size_t size, off_t offset) -> ssize_t {
            ++calls;
            require(fd == 8 && data == frame.data() && size == frame.size() && offset == 16,
                    "pwrite_frame_once preserves descriptor, bytes and offset");
            return static_cast<ssize_t>(size);
        });
    require(calls == 1, "successful positioned fixed frame uses exactly one pwrite");

    calls = 0;
    require_throws<std::system_error>(
        [&] {
            pwrite_frame_once(8, frame, 16, [&](int, const void*, std::size_t, off_t) -> ssize_t {
                ++calls;
                errno = EINTR;

                return -1;
            });
        },
        "positioned fixed frame does not retry EINTR");
    require(calls == 1, "EINTR positioned frame failure uses exactly one pwrite");

    require_throws<std::invalid_argument>(
        [&] {
            pwrite_frame_once(8, frame, -1,
                              [](int, const void*, std::size_t size, off_t) -> ssize_t {
                                  return static_cast<ssize_t>(size);
                              });
        },
        "positioned fixed frame rejects negative offsets before I/O");

    calls = 0;
    require_throws<std::overflow_error>(
        [&] {
            pwrite_frame_once(8, frame, std::numeric_limits<off_t>::max(),
                              [&](int, const void*, std::size_t size, off_t) -> ssize_t {
                                  ++calls;

                                  return static_cast<ssize_t>(size);
                              });
        },
        "positioned fixed frame rejects end-offset overflow before I/O");
    require(calls == 0, "overflowing positioned frame performs no pwrite");
}

void test_pread_exact_handles_short_reads_and_eintr() {
    using kat::safety::pread_exact;
    const std::string source = "exact positioned read";
    std::array<std::byte, 64> storage{};
    auto output = std::span<std::byte>(storage.data(), source.size());
    std::size_t cursor = 0;
    int calls = 0;
    pread_exact(8, output, 12, [&](int fd, void* data, std::size_t size, off_t offset) -> ssize_t {
        require(fd == 8, "pread_exact preserves descriptor");
        require(offset == static_cast<off_t>(12 + cursor),
                "pread_exact advances file offset safely");
        ++calls;

        if (calls == 1) {
            errno = EINTR;

            return -1;
        }

        const std::size_t amount = std::min<std::size_t>(4, size);
        std::memcpy(data, source.data() + cursor, amount);
        cursor += amount;

        return static_cast<ssize_t>(amount);
    });
    require(std::memcmp(storage.data(), source.data(), source.size()) == 0 && calls > 2,
            "pread_exact retries EINTR and completes short reads");

    require_throws<std::system_error>(
        [&] {
            pread_exact(8, output, 0, [](int, void*, std::size_t, off_t) -> ssize_t { return 0; });
        },
        "pread_exact rejects EOF before the requested size");
    require_throws<std::overflow_error>(
        [&] {
            std::array<std::byte, 2> small{};
            pread_exact(8, std::span<std::byte>(small), std::numeric_limits<off_t>::max(),
                        [](int, void*, std::size_t size, off_t) -> ssize_t {
                            return static_cast<ssize_t>(size - 1);
                        });
        },
        "pread_exact rejects offset arithmetic overflow");
}

} // namespace

void test_ensure_owned_directory_repairs_shared_modes() {
    const std::string base = "/tmp/katwalk-safety-dir-test-" + std::to_string(::getpid());
    (void)::rmdir(base.c_str());
    require(::mkdir(base.c_str(), 0775) == 0, "test creates a group-writable directory");
    require(::chmod(base.c_str(), 0775) == 0, "test applies group-writable mode");
    require(kat::safety::ensure_owned_directory(base), "owned shared directory is accepted");
    struct stat st{};
    require(::lstat(base.c_str(), &st) == 0 && (st.st_mode & 0022) == 0,
            "shared directory drops group and other write bits");

    const std::string file = base + "/file";
    kat::safety::UniqueFd fd(::open(file.c_str(), O_WRONLY | O_CREAT | O_EXCL, 0600));
    require(static_cast<bool>(fd), "test creates a blocking file");
    require(!kat::safety::ensure_owned_directory(file), "regular file is not a shared directory");

    const std::string link = base + "/link";
    require(::symlink(base.c_str(), link.c_str()) == 0, "test creates a symlink");
    require(!kat::safety::ensure_owned_directory(link), "symlink is not accepted as a directory");
    require(::unlink(link.c_str()) == 0 && ::unlink(file.c_str()) == 0 &&
                ::rmdir(base.c_str()) == 0,
            "test cleans up shared directory fixtures");
}

void test_shared_path_trust_checks() {
    const std::string base = "/tmp/katwalk-safety-trust-" + std::to_string(::getpid());
    (void)::rmdir(base.c_str());
    require(::mkdir(base.c_str(), 0755) == 0, "test creates trusted directory");
    require(kat::safety::trusted_shared_parent(base + "/input"),
            "owned private directory is a trusted parent");
    require(::chmod(base.c_str(), 0775) == 0, "test makes directory group writable");
    require(!kat::safety::trusted_shared_parent(base + "/input"),
            "group writable directory is rejected");
    require(kat::safety::trusted_shared_parent("/tmp/input"),
            "root owned sticky directory is a trusted parent");

    const std::string file = base + "/file";
    kat::safety::UniqueFd fd(::open(file.c_str(), O_WRONLY | O_CREAT | O_EXCL, 0600));
    require(static_cast<bool>(fd), "test creates shared file");
    struct stat st{};
    require(::stat(file.c_str(), &st) == 0 && kat::safety::owned_shared_file(st),
            "owned private regular file is accepted");
    require(::chmod(file.c_str(), 0666) == 0, "test makes file world writable");
    require(::stat(file.c_str(), &st) == 0 && !kat::safety::owned_shared_file(st),
            "world writable file is rejected");
    require(::chmod(file.c_str(), 0600) == 0, "test restores file mode");
    require(::link(file.c_str(), (base + "/link").c_str()) == 0, "test hardlinks file");
    require(::stat(file.c_str(), &st) == 0 && !kat::safety::owned_shared_file(st),
            "singly linked file is required");
    require(::unlink((base + "/link").c_str()) == 0, "test removes hardlink");
    for (mode_t mode = 0; mode <= 0777; ++mode) {
        require(::chmod(base.c_str(), mode) == 0, "test sets directory mode");
        require(kat::safety::ensure_owned_directory(base), "owned directory is accepted");
        require(::lstat(base.c_str(), &st) == 0 && (st.st_mode & 0022) == 0,
                "group and other write bits are removed for every input mode");
        require(::fchmod(fd.get(), mode) == 0, "test sets file mode");
        require(::fstat(fd.get(), &st) == 0, "test stats shared file");
        require(kat::safety::owned_shared_file(st) == ((mode & 0022) == 0),
                "shared file ownership depends only on write bits for owned regular files");
    }
    require(::chmod(file.c_str(), 0600) == 0, "test restores file mode");
    require(::unlink(file.c_str()) == 0 && ::rmdir(base.c_str()) == 0,
            "test cleans up trust fixtures");
}

int main() {
    try {
        test_unique_fd_moves_and_exactly_once_close();
        test_mapped_region_moves_and_invalid_size();
        test_unique_file_moves_and_close();
        test_locked_file_releases_lock();
        test_checked_arithmetic_and_spans();
        test_write_all_handles_short_writes_and_eintr();
        test_fixed_frame_writes_are_single_syscalls();
        test_positioned_frame_writes_are_single_syscalls();
        test_pread_exact_handles_short_reads_and_eintr();
        test_ensure_owned_directory_repairs_shared_modes();
        test_shared_path_trust_checks();
        std::cout << "shared safety primitives: PASS\n";

        return 0;
    } catch (const std::exception& error) {
        std::cerr << "shared safety primitives: FAIL: " << error.what() << '\n';

        return 1;
    }
}
