#include "pose_record.hpp"

#include <cerrno>
#include <cmath>
#include <cstring>
#include <limits>
#include <utility>
#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

namespace tracking {
namespace {
void put(PoseRecord& record, size_t offset, uint32_t value) noexcept {
    for (unsigned i = 0; i < 4; ++i)
        record[offset + i] = static_cast<unsigned char>(value >> (8 * i));
}

void put_float(PoseRecord& record, size_t offset, float value) noexcept {
    static_assert(sizeof(float) == 4 && std::numeric_limits<float>::is_iec559);
    uint32_t bits;
    std::memcpy(&bits, &value, 4);
    put(record, offset, bits);
}

uint32_t get(const PoseRecord& record, size_t offset) noexcept {
    uint32_t value = 0;
    for (unsigned i = 0; i < 4; ++i)
        value |= uint32_t(record[offset + i]) << (8 * i);
    return value;
}

struct File {
    int fd;

    ~File() {
        if (fd >= 0)
            close(fd);
    }
};
} // namespace

PoseRecord encode(uint32_t sequence, uint32_t recenter,
                  const std::optional<Matrix>& head) noexcept {
    PoseRecord record{};
    put(record, 0, sequence);
    put(record, 164, recenter);
    if (head) {
        put(record, 4, 1);
        for (size_t i = 0; i < head->size(); ++i)
            put_float(record, 8 + 4 * i, (*head)[i]);
        const double right = -(*head)[2], forward = (*head)[10];
        constexpr double degrees_per_radian = 57.2957795130823208768;
        const float yaw = std::hypot(right, forward) > 1e-6
                              ? float(std::atan2(right, forward) * degrees_per_radian)
                              : 0.0f;
        put_float(record, 160, yaw);
    }
    // Left/right grip matrices and validity remain zero until tracked.
    return record;
}

Publisher::Publisher(std::string directory) : directory_(std::move(directory)) {}

bool Publisher::publish(const std::optional<Matrix>& head) noexcept {
    if (mkdir(directory_.c_str(), 0700) != 0 && errno != EEXIST)
        return false;
    File dir{open(directory_.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)};
    struct stat status{};
    if (dir.fd < 0 || fstat(dir.fd, &status) != 0 || status.st_uid != getuid() ||
        (status.st_mode & (S_IWGRP | S_IWOTH)))
        return false;

    File file{
        openat(dir.fd, "poses", O_RDWR | O_CREAT | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC, 0600)};
    if (file.fd < 0 || fstat(file.fd, &status) != 0 || !S_ISREG(status.st_mode) ||
        status.st_uid != getuid() || status.st_nlink != 1 || flock(file.fd, LOCK_EX | LOCK_NB) != 0)
        return false;

    if (!initialized_) {
        PoseRecord old{};
        if (status.st_size == static_cast<off_t>(pose_bytes) &&
            pread(file.fd, old.data(), old.size(), 0) == static_cast<ssize_t>(old.size())) {
            sequence_ = get(old, 0);
            recenter_ += get(old, 164);
        }
        initialized_ = true;
    }
    if (++sequence_ == 0)
        ++sequence_;
    const auto record = encode(sequence_, recenter_, head);
    if (status.st_size != static_cast<off_t>(pose_bytes) && ftruncate(file.fd, pose_bytes) != 0)
        return false;
    ssize_t written;
    do {
        written = pwrite(file.fd, record.data(), record.size(), 0);
    } while (written < 0 && errno == EINTR);
    if (written == static_cast<ssize_t>(record.size()))
        return true;
    // Never advertise a partially written valid head. Best-effort invalidation.
    const uint32_t invalid = 0;
    (void)pwrite(file.fd, &invalid, sizeof(invalid), 4);
    return false;
}
} // namespace tracking
