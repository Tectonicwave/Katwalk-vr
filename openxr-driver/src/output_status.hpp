#pragma once
#include "safety.hpp"
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <string>
#include <mutex>
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>

namespace kat {

// This is consumer acknowledgement, not proof of avatar movement. Each backend
// owns its own PID-specific file. Freshness is bounded by the reader.
struct OutputStatus {
    uint32_t pid;
    uint32_t sequence;
    uint32_t flags;
    float x;
    float y;
};

static_assert(sizeof(OutputStatus) == 20);

enum OutputFlag : uint32_t { OutputReady = 1u, OutputError = 2u };

class OutputStatusWriter {
  public:
    explicit OutputStatusWriter(const char* backend, std::string directory = "/tmp/katwalk")
        : directory_(std::move(directory)),
          name_(std::string("output-") + backend + "-" + std::to_string(getpid())) {}

    ~OutputStatusWriter() {
        close();
    }

    OutputStatusWriter(const OutputStatusWriter&) = delete;
    OutputStatusWriter& operator=(const OutputStatusWriter&) = delete;

    void report(uint32_t flags, float x, float y) {
        std::lock_guard guard(mutex_);
        auto now = Clock::now();
        if (!std::isfinite(x) || !std::isfinite(y)) {
            flags = OutputError;
            x = y = 0;
        }

        if (last_ == flags && (x != 0 || y != 0) == moving_ && now < next_)
            return;

        if (!fd_ && !open()) {
            next_ = now + report_interval;
            last_ = flags;
            moving_ = x != 0 || y != 0;
            return;
        }

        OutputStatus value{static_cast<uint32_t>(getpid()), ++seq_, flags, x, y};
        if (!value.sequence)
            value.sequence = ++seq_;
        ssize_t n;
        do {
            n = ::pwrite(fd_.get(), &value, sizeof(value), 0);
        } while (n < 0 && errno == EINTR);
        if (n != sizeof(value)) {
            (void)fd_.reset();
        }

        last_ = flags;
        moving_ = x != 0 || y != 0;
        next_ = now + report_interval;
    }

    void close() noexcept {
        std::lock_guard guard(mutex_);
        if (dir_ && fd_) {
            struct stat open_st{};
            struct stat name_st{};
            if (::fstat(fd_.get(), &open_st) == 0 &&
                ::fstatat(dir_.get(), name_.c_str(), &name_st, AT_SYMLINK_NOFOLLOW) == 0 &&
                open_st.st_dev == name_st.st_dev && open_st.st_ino == name_st.st_ino)
                (void)::unlinkat(dir_.get(), name_.c_str(), 0);
        }

        (void)fd_.reset();
        (void)dir_.reset();
        last_ = UINT32_MAX;
        moving_ = false;
        next_ = {};
    }

  private:
    using Clock = std::chrono::steady_clock;
    static constexpr auto report_interval = std::chrono::milliseconds(250);

    bool open() {
        kat::safety::UniqueFd dir(
            ::open(directory_.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW));
        struct stat st{};
        if (!dir || ::fstat(dir.get(), &st) || st.st_uid != getuid() || (st.st_mode & 0022))
            return false;

        kat::safety::UniqueFd fd(::openat(dir.get(), name_.c_str(),
                                          O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK,
                                          0600));
        if (!fd || ::fstat(fd.get(), &st) || !S_ISREG(st.st_mode) || st.st_uid != getuid() ||
            st.st_nlink != 1 || (st.st_mode & 0022))
            return false;

        if (::ftruncate(fd.get(), sizeof(OutputStatus)))
            return false;

        dir_ = std::move(dir);
        fd_ = std::move(fd);

        return true;
    }

    std::mutex mutex_;
    std::string directory_;
    std::string name_;
    kat::safety::UniqueFd dir_;
    kat::safety::UniqueFd fd_;
    uint32_t seq_ = 0;
    uint32_t last_ = UINT32_MAX;
    bool moving_ = false;
    Clock::time_point next_{};
};

} // namespace kat
