#pragma once

#include "safety.hpp"

#include <cstdint>
#include <string>
#include <type_traits>

#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

namespace kat {

// Small fixed-size records do not need a mapping. Positioned writes remain
// safe if a reader or another process truncates the backing file.
template <typename Frame> class FrameOutput {
    static_assert(std::is_trivially_copyable_v<Frame>);

  public:
    FrameOutput(std::string directory, std::string name)
        : directory_(std::move(directory)), name_(std::move(name)) {}

    bool open() {
        if (file_)
            return true;

        safety::UniqueFd directory(
            ::open(directory_.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW));
        struct stat info{};

        if (!directory || ::fstat(directory.get(), &info) != 0 || info.st_uid != getuid() ||
            (info.st_mode & 0022))
            return false;

        directory_device_ = info.st_dev;
        directory_inode_ = info.st_ino;

        safety::UniqueFd file(::openat(directory.get(), name_.c_str(),
                                       O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK,
                                       0600));

        if (!file || ::fstat(file.get(), &info) != 0 || !S_ISREG(info.st_mode) ||
            info.st_uid != getuid() || info.st_nlink != 1 || (info.st_mode & 0022))
            return false;

        if (info.st_size != 0 && info.st_size < static_cast<off_t>(sizeof(Frame)))
            return false;

        if (info.st_size != static_cast<off_t>(sizeof(Frame)) &&
            ::ftruncate(file.get(), sizeof(Frame)) != 0)
            return false;

        device_ = info.st_dev;
        inode_ = info.st_ino;
        directory_fd_ = std::move(directory);
        file_ = std::move(file);

        return true;
    }

    bool publish(const Frame& frame) {
        if (file_ && !current_file())
            close();

        if (!open())
            return false;

        try {
            safety::pwrite_frame_once(file_.get(), std::as_bytes(std::span(&frame, 1)), 0);
        } catch (const std::system_error&) {
            // Invalidate a partial record when possible.
            (void)::ftruncate(file_.get(), 0);
            close();
            return false;
        }

        return true;
    }

    void close() noexcept {
        (void)file_.reset();
        (void)directory_fd_.reset();
    }

  private:
    bool current_file() const {
        struct stat directory_info{};
        if (::lstat(directory_.c_str(), &directory_info) != 0 || !S_ISDIR(directory_info.st_mode) ||
            directory_info.st_uid != getuid() || (directory_info.st_mode & 0022) ||
            directory_info.st_dev != directory_device_ || directory_info.st_ino != directory_inode_)
            return false;

        struct stat info{};

        return ::fstatat(directory_fd_.get(), name_.c_str(), &info, AT_SYMLINK_NOFOLLOW) == 0 &&
               S_ISREG(info.st_mode) && info.st_dev == device_ && info.st_ino == inode_ &&
               info.st_uid == getuid() && info.st_nlink == 1 && !(info.st_mode & 0022);
    }

    std::string directory_;
    std::string name_;
    safety::UniqueFd directory_fd_;
    safety::UniqueFd file_;
    dev_t directory_device_{};
    ino_t directory_inode_{};
    dev_t device_{};
    ino_t inode_{};
};

} // namespace kat
