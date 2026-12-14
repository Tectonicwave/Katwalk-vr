#include "transport.hpp"
#include <algorithm>
#include <bit>
#include <cerrno>
#include <cmath>
#include <cstdlib>
#include <fcntl.h>
#include <numbers>
#include <limits>
#include <sys/stat.h>
#include <unistd.h>
#include <utility>

namespace locomotion {
namespace {
class Fd {
  public:
    explicit Fd(int value = -1) : value_(value) {}

    ~Fd() {
        if (value_ >= 0)
            ::close(value_);
    }

    Fd(const Fd&) = delete;
    Fd& operator=(const Fd&) = delete;

    Fd(Fd&& other) noexcept : value_(std::exchange(other.value_, -1)) {}

    Fd& operator=(Fd&& other) noexcept {
        if (this != &other) {
            if (value_ >= 0)
                ::close(value_);
            value_ = std::exchange(other.value_, -1);
        }
        return *this;
    }

    int get() const {
        return value_;
    }

    explicit operator bool() const {
        return value_ >= 0;
    }

    bool close_checked() {
        return ::close(std::exchange(value_, -1)) == 0;
    }

  private:
    int value_;
};

constexpr auto input_expiry = std::chrono::milliseconds(100);
constexpr std::uint32_t gamepad_flag = std::uint32_t{1} << 31;
static_assert(sizeof(float) == 4 && std::numeric_limits<float>::is_iec559);

std::uint32_t read_word(const unsigned char* bytes) {
    return std::uint32_t(bytes[0]) | (std::uint32_t(bytes[1]) << 8) |
           (std::uint32_t(bytes[2]) << 16) | (std::uint32_t(bytes[3]) << 24);
}

void write_word(unsigned char* bytes, std::uint32_t value) {
    for (unsigned i = 0; i < 4; ++i)
        bytes[i] = static_cast<unsigned char>(value >> (8 * i));
}

void write_float(unsigned char* bytes, float value) {
    write_word(bytes, std::bit_cast<std::uint32_t>(value));
}

bool owned_file(const struct stat& info) {
    return S_ISREG(info.st_mode) && info.st_uid == geteuid() && info.st_nlink == 1 &&
           !(info.st_mode & (S_IWGRP | S_IWOTH));
}

// Traverse every component using directory descriptors so intermediate links
// cannot redirect a checked path. Only trusted owners may control ancestors.
Fd open_directory(const std::string& path, bool create_leaf = false) {
    if (path.empty() || path.front() != '/' || path.back() == '/') {
        errno = EINVAL;
        return Fd();
    }
    Fd current(open("/", O_RDONLY | O_DIRECTORY | O_CLOEXEC));
    if (!current)
        return current;
    std::size_t begin = 1;
    while (begin < path.size()) {
        auto end = path.find('/', begin);
        const bool leaf = end == std::string::npos;
        const auto part = path.substr(begin, end - begin);
        if (part.empty() || part == "." || part == "..") {
            errno = EINVAL;
            return Fd();
        }
        if (leaf && create_leaf && mkdirat(current.get(), part.c_str(), 0700) < 0 &&
            errno != EEXIST)
            return Fd();
        Fd next(
            openat(current.get(), part.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC));
        if (!next) {
            const int saved = errno;
            current.close_checked();
            errno = saved;
            return Fd();
        }
        struct stat info{};
        if (fstat(next.get(), &info) < 0)
            return Fd();
        const bool trusted_owner = info.st_uid == 0 || info.st_uid == geteuid();
        const bool writable = info.st_mode & (S_IWGRP | S_IWOTH);
        const bool trusted_sticky = info.st_uid == 0 && (info.st_mode & S_ISVTX);
        if (!trusted_owner || (writable && !trusted_sticky) ||
            (leaf && (info.st_uid != geteuid() || writable))) {
            errno = EACCES;
            return Fd();
        }
        current = std::move(next);
        if (leaf)
            return current;
        begin = end + 1;
    }
    errno = EINVAL;
    return Fd();
}

std::optional<Sample> read_sample(int fd) {
    struct stat before{}, after{};
    if (fstat(fd, &before) < 0 || !owned_file(before) || before.st_size != 16)
        return {};
    std::array<unsigned char, 17> buffer{};
    ssize_t size;
    do {
        size = pread(fd, buffer.data(), buffer.size(), 0);
    } while (size < 0 && errno == EINTR);
    if (size != 16 || fstat(fd, &after) < 0 || !owned_file(after) || after.st_size != 16 ||
        before.st_mtim.tv_sec != after.st_mtim.tv_sec ||
        before.st_mtim.tv_nsec != after.st_mtim.tv_nsec ||
        before.st_ctim.tv_sec != after.st_ctim.tv_sec ||
        before.st_ctim.tv_nsec != after.st_ctim.tv_nsec)
        return {};
    std::array<unsigned char, 16> bytes{};
    std::copy_n(buffer.begin(), bytes.size(), bytes.begin());
    return decode_input(bytes);
}

bool write_all(int fd, const PoseRecord& bytes) {
    std::size_t offset = 0;
    while (offset < bytes.size()) {
        const auto count = write(fd, bytes.data() + offset, bytes.size() - offset);
        if (count < 0 && errno == EINTR)
            continue;
        if (count <= 0)
            return false;
        offset += static_cast<std::size_t>(count);
    }
    return true;
}
}

std::optional<Sample> decode_input(const std::array<unsigned char, 16>& bytes) {
    Sample sample{{std::bit_cast<float>(read_word(bytes.data())),
                   std::bit_cast<float>(read_word(bytes.data() + 4))},
                  read_word(bytes.data() + 8),
                  read_word(bytes.data() + 12)};
    if ((sample.flags & gamepad_flag) || !std::isfinite(sample.axes.x) ||
        !std::isfinite(sample.axes.y) || std::abs(sample.axes.x) > 1 || std::abs(sample.axes.y) > 1)
        return {};
    return sample;
}

std::vector<std::string> default_input_directories() {
    std::vector<std::string> paths;
    if (const char* runtime = std::getenv("XDG_RUNTIME_DIR"); runtime && *runtime)
        paths.emplace_back(std::string(runtime) + "/katwalk");
    paths.emplace_back("/run/user/" + std::to_string(geteuid()) + "/katwalk");
    paths.emplace_back("/tmp/katwalk");
    return paths;
}

InputReader::InputReader(std::vector<std::string> directories)
    : directories_(std::move(directories)) {}

void InputReader::reset() {
    previous_.reset();
    advanced_.reset();
}

Axes InputReader::read(Clock::time_point now) {
    for (std::size_t i = 0; i < directories_.size(); ++i) {
        auto directory = open_directory(directories_[i]);
        if (!directory) {
            if (errno == ENOENT)
                continue;
            break;
        }
        Fd input(openat(directory.get(), "input", O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC));
        if (!input) {
            if (errno == ENOENT)
                continue;
            break;
        }
        struct stat info{};
        if (fstat(directory.get(), &info) < 0)
            break;
        const auto sample = read_sample(input.get());
        if (!sample)
            break;
        if (!previous_ || source_ != i || source_device_ != info.st_dev ||
            source_inode_ != info.st_ino) {
            reset();
            source_ = i;
            source_device_ = info.st_dev;
            source_inode_ = info.st_ino;
        } else if (sample->sequence != previous_->sequence) {
            advanced_ = now;
        } else if (sample->axes.x != previous_->axes.x || sample->axes.y != previous_->axes.y ||
                   sample->flags != previous_->flags) {
            break;
        }
        previous_ = sample;
        if (!advanced_ || now - *advanced_ >= input_expiry)
            return {};
        return sample->axes;
    }
    reset();
    return {};
}

PoseRecord encode_pose(std::uint32_t sequence, const std::optional<Matrix>& head) {
    PoseRecord record{};
    write_word(record.data(), sequence);
    if (!head)
        return record;
    for (float value : *head)
        if (!std::isfinite(value))
            return record;
    // The HMD's forward vector is the negative third rotation column.
    const float right = -(*head)[2];
    const float forward = (*head)[10];
    if (std::hypot(right, forward) < 1e-6f)
        return record;
    const float yaw = std::atan2(right, forward) * (180.0f / std::numbers::pi_v<float>);
    write_word(record.data() + 4, 1);
    for (std::size_t i = 0; i < head->size(); ++i)
        write_float(record.data() + 8 + i * 4, (*head)[i]);
    write_float(record.data() + 160, yaw == 0 ? 0.0f : yaw);
    return record;
}

PoseWriter::PoseWriter(std::string directory) : directory_(std::move(directory)) {}

bool PoseWriter::publish(const std::optional<Matrix>& head) {
    auto directory = open_directory(directory_, true);
    if (!directory)
        return false;
    constexpr auto name = "poses_openvr";
    struct stat existing{};
    if (fstatat(directory.get(), name, &existing, AT_SYMLINK_NOFOLLOW) == 0) {
        if (!owned_file(existing))
            return false;
    } else if (errno != ENOENT)
        return false;

    auto next = sequence_ + 1;
    if (!next)
        next = 1;
    const auto temporary =
        std::string(".poses_openvr.") + std::to_string(getpid()) + "." + std::to_string(next);
    Fd file(openat(directory.get(), temporary.c_str(),
                   O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600));
    if (!file)
        return false;
    const bool written = write_all(file.get(), encode_pose(next, head));
    const bool closed = file.close_checked();
    if (!written || !closed ||
        renameat(directory.get(), temporary.c_str(), directory.get(), name) != 0) {
        unlinkat(directory.get(), temporary.c_str(), 0);
        return false;
    }
    sequence_ = next;
    return true;
}
}
