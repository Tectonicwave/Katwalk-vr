#pragma once

#include "katwalk_shm.h"
#include "safety.hpp"
#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cmath>
#include <cstring>
#include <fcntl.h>
#include <mutex>
#include <string>
#include <sys/stat.h>
#include <unistd.h>
#include <vector>

namespace kat {

// A producer may crash without clearing the last stick value. Require an
// advancing real sequence and expire it even when the game keeps polling.
// 100 ms is a fail-safe ceiling, not an input sampling or delivery interval.
class WalkInput {
  public:
    using Clock = std::chrono::steady_clock;
    static constexpr auto stale_after = std::chrono::milliseconds(100);
    static constexpr auto reopen_after = std::chrono::milliseconds(250);

    explicit WalkInput(std::vector<std::string> paths) {
        for (auto& path : paths) {
            if (std::none_of(sources_.begin(), sources_.end(),
                             [&](const auto& source) { return source.path == path; }))
                sources_.emplace_back(std::move(path));
        }
    }

    ~WalkInput() {
        close();
    }

    WalkInput(const WalkInput&) = delete;
    WalkInput& operator=(const WalkInput&) = delete;

    bool read(float& x, float& y, Clock::time_point now = Clock::now(),
              Clock::time_point* expires = nullptr) {
        KatInput frame{};
        if (!read_sample(frame, now, expires) || (frame.buttons & KATWALK_INPUT_GAMEPAD))
            return false;

        return movement(frame, x, y);
    }

    // Consumers share the same sequence/freshness checks, including neutral samples.
    bool read_sample(KatInput& frame, Clock::time_point now = Clock::now(),
                     Clock::time_point* expires = nullptr) {
        std::lock_guard<std::mutex> guard(mutex_);
        // Prefer the most recently proven source; no path scans during
        // ordinary live delivery.
        if (active_ < sources_.size() && sample(sources_[active_], now)) {
            frame = sources_[active_].frame;
            if (expires)
                *expires = sources_[active_].changed + stale_after;
            return true;
        }

        active_ = sources_.size();
        for (std::size_t i = 0; i < sources_.size(); ++i) {
            if (sample(sources_[i], now)) {
                active_ = i;
                frame = sources_[i].frame;
                if (expires)
                    *expires = sources_[i].changed + stale_after;
                return true;
            }
        }

        return false;
    }

    void close() {
        std::lock_guard<std::mutex> guard(mutex_);
        for (auto& source : sources_)
            reset(source);
        active_ = sources_.size();
    }

  private:
    struct Source {
        explicit Source(std::string value) : path(std::move(value)) {}

        std::string path;
        safety::UniqueFd fd;
        KatInput frame{};
        bool observed = false;
        bool advanced = false;
        Clock::time_point changed{};
        Clock::time_point observed_at{};
        Clock::time_point retry{};
    };

    std::vector<Source> sources_;
    std::size_t active_ = static_cast<std::size_t>(-1);
    std::mutex mutex_;

    static void reset(Source& source) {
        (void)source.fd.reset();
        source.observed = source.advanced = false;
        source.changed = {};
        source.observed_at = {};
        source.retry = {};
    }

    static bool read_frame(int fd, KatInput& frame) {
        ssize_t count;
        do {
            count = ::pread(fd, &frame, sizeof(frame), 0);
        } while (count < 0 && errno == EINTR);

        return count == static_cast<ssize_t>(sizeof(frame));
    }

    static bool sample(Source& source, Clock::time_point now) {
        if (!source.fd) {
            if (now < source.retry)
                return false;

            source.retry = now + reopen_after;
            if (!safety::trusted_shared_parent(source.path))
                return false;

            safety::UniqueFd fd(
                ::open(source.path.c_str(), O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW));
            if (!fd)
                return false;

            struct stat st{};
            if (::fstat(fd.get(), &st) < 0 || !safety::owned_shared_file(st) ||
                st.st_size != static_cast<off_t>(sizeof(KatInput))) {
                return false;
            }

            source.fd = std::move(fd);
        }

        KatInput first{};
        KatInput second{};
        // The frozen 16-byte format has no seqlock pair. Full-record
        // positioned writes and two identical reads avoid accepting a
        // changing snapshot; pread also avoids SIGBUS on truncation.
        if (!read_frame(source.fd.get(), first) || !read_frame(source.fd.get(), second)) {
            reset(source);
            source.retry = now + reopen_after;
            return false;
        }

        if (std::memcmp(&first, &second, sizeof(first)) != 0 || !std::isfinite(first.x) ||
            !std::isfinite(first.y))
            return false;

        if (source.observed && now - source.observed_at >= stale_after) {
            // A game returning from pause must not mistake a final update
            // written before the pause for proof that the writer is alive now.
            source.observed = source.advanced = false;
        }

        source.observed_at = now;
        if (!source.observed) {
            source.frame = first;
            source.observed = true;
            source.changed = now;
            return false; // a preexisting frame is not evidence of a live writer
        }

        if (first.seq != source.frame.seq) {
            source.frame = first;
            source.changed = now;
            source.advanced = true;
        } else if (std::memcmp(&first, &source.frame, sizeof(first)) != 0) {
            return false; // values changed without a complete sequence update
        }

        if (now - source.changed >= stale_after) {
            source.advanced = false;
            // Retain the existing descriptor so same-inode writers can
            // resume immediately. Check replacement only on the stale path.
            if (now >= source.retry) {
                source.retry = now + reopen_after;
                struct stat opened{};
                struct stat current{};
                if (::fstat(source.fd.get(), &opened) != 0 ||
                    !safety::trusted_shared_parent(source.path) ||
                    ::lstat(source.path.c_str(), &current) != 0 ||
                    !safety::owned_shared_file(current) || opened.st_dev != current.st_dev ||
                    opened.st_ino != current.st_ino) {
                    reset(source);
                }
            }

            return false;
        }

        return source.advanced;
    }

    static bool movement(const KatInput& frame, float& x, float& y) {
        const float vx = std::clamp(frame.x, -1.f, 1.f);
        const float vy = std::clamp(frame.y, -1.f, 1.f);
        // The producer already validates sensor noise and applies the
        // configured deadzone. A second 5% radial deadzone erases deliberate
        // small steps, especially with per-game speed scaling.
        if (vx == 0.f && vy == 0.f)
            return false;

        x = vx;
        y = vy;

        return true;
    }
};

} // namespace kat
