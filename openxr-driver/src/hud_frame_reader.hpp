#pragma once

#include "katwalk_shm.h"
#include "safety.hpp"

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <fcntl.h>
#include <optional>
#include <span>
#include <stdexcept>
#include <string>
#include <sys/stat.h>
#include <unistd.h>
#include <utility>

namespace kat {

// Reads the overlay's regular-file HUD ABI without mmap. A producer may replace
// or truncate the file while the OpenXR layer is alive; pread turns truncation
// into an ordinary short-read error instead of a SIGBUS in the render thread.
// The seq_start/seq_end pair is checked on both sides of the pixel snapshot.
class HudFrameReader {
    using Clock = std::chrono::steady_clock;
    static constexpr auto reopen_after = std::chrono::milliseconds(250);
    static constexpr auto identity_interval = std::chrono::seconds(1);

    std::string path_;
    safety::UniqueFd fd_;
    std::optional<std::uint32_t> last_sequence_;
    Clock::time_point retry_after_{};
    Clock::time_point identity_check_{};

    void close_file() noexcept {
        (void)fd_.reset();
        last_sequence_.reset();
    }

    bool identity_matches() const noexcept {
        struct stat opened{};
        struct stat current{};

        return fd_ && ::fstat(fd_.get(), &opened) == 0 &&
               safety::owned_shared_file(opened) &&
               opened.st_size >= static_cast<off_t>(KATWALK_HUD_MAP_BYTES) &&
               safety::trusted_shared_parent(path_) && ::lstat(path_.c_str(), &current) == 0 &&
               safety::owned_shared_file(current) &&
               current.st_size >= static_cast<off_t>(KATWALK_HUD_MAP_BYTES) &&
               opened.st_dev == current.st_dev && opened.st_ino == current.st_ino;
    }

    bool open_or_revalidate(Clock::time_point now) {
        if (fd_ && now >= identity_check_) {
            identity_check_ = now + identity_interval;
            if (!identity_matches()) {
                close_file();
                retry_after_ = now + reopen_after;
            }
        }

        if (!fd_ && now >= retry_after_) {
            retry_after_ = now + reopen_after;
            if (!safety::trusted_shared_parent(path_))
                return false;
            safety::UniqueFd candidate(
                ::open(path_.c_str(), O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW));
            if (!candidate)
                return false;

            struct stat opened{};
            struct stat current{};
            if (::fstat(candidate.get(), &opened) != 0 || !safety::owned_shared_file(opened) ||
                opened.st_size < static_cast<off_t>(KATWALK_HUD_MAP_BYTES) ||
                ::lstat(path_.c_str(), &current) != 0 || !safety::owned_shared_file(current) ||
                current.st_size < static_cast<off_t>(KATWALK_HUD_MAP_BYTES) ||
                opened.st_dev != current.st_dev || opened.st_ino != current.st_ino)
                return false;

            fd_ = std::move(candidate);
            last_sequence_.reset();
            identity_check_ = now + identity_interval;
        }

        return static_cast<bool>(fd_);
    }

    void invalidate(Clock::time_point now) noexcept {
        close_file();
        retry_after_ = now + reopen_after;
    }

  public:
    explicit HudFrameReader(std::string path) : path_(std::move(path)) {}

    ~HudFrameReader() {
        close();
    }

    HudFrameReader(const HudFrameReader&) = delete;
    HudFrameReader& operator=(const HudFrameReader&) = delete;

    void close() noexcept {
        close_file();
        retry_after_ = Clock::time_point{};
        identity_check_ = Clock::time_point{};
    }

    bool read_new_frame(std::span<std::byte> pixels, std::uint32_t& sequence,
                        Clock::time_point now = Clock::now()) {
        if (pixels.size() != KATWALK_HUD_BYTES)
            throw std::invalid_argument("HUD pixel destination has the wrong size");

        if (!open_or_revalidate(now))
            return false;

        KatHud before{};
        try {
            safety::pread_exact(fd_.get(), std::as_writable_bytes(std::span(&before, 1)), 0);
        } catch (...) {
            invalidate(now);
            return false;
        }

        if (before.seq_start == 0 || before.seq_start != before.seq_end ||
            before.w != KATWALK_HUD_W || before.h != KATWALK_HUD_H ||
            (last_sequence_ && before.seq_start == *last_sequence_))
            return false;

        try {
            safety::pread_exact(fd_.get(), pixels, static_cast<off_t>(sizeof(KatHud)));
        } catch (...) {
            invalidate(now);
            return false;
        }

        KatHud after{};
        try {
            safety::pread_exact(fd_.get(), std::as_writable_bytes(std::span(&after, 1)), 0);
        } catch (...) {
            invalidate(now);
            return false;
        }

        if (after.seq_start != before.seq_start || after.seq_end != before.seq_end ||
            after.seq_start != after.seq_end || after.w != KATWALK_HUD_W ||
            after.h != KATWALK_HUD_H)
            return false;

        last_sequence_ = after.seq_start;
        sequence = after.seq_start;

        return true;
    }
};

} // namespace kat
