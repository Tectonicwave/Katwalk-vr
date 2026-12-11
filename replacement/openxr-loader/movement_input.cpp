#include "movement_input.hpp"

#include <cmath>
#include <cerrno>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

namespace movement {
namespace {
using Packet = std::array<unsigned char, 16>;
constexpr uint32_t gamepad_route = uint32_t{1} << 31;

uint32_t word(const Packet& packet, size_t offset) {
    uint32_t value = 0;
    for (size_t i = 0; i < 4; ++i)
        value |= uint32_t{packet[offset + i]} << (i * 8);
    return value;
}

float scalar(uint32_t value) {
    static_assert(sizeof(float) == sizeof(value) && std::numeric_limits<float>::is_iec559);
    float output;
    std::memcpy(&output, &value, sizeof(output));
    return output;
}

struct ReadResult {
    bool absent;
    std::optional<Packet> packet;
};

ReadResult read_packet(const std::string& path) {
    if (path.empty())
        return {true, {}};
    const int fd = open(path.c_str(), O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW);
    if (fd < 0)
        return {errno == ENOENT || errno == ENOTDIR, {}};

    struct stat metadata{};
    Packet first{}, second{};
    const bool valid = fstat(fd, &metadata) == 0 && S_ISREG(metadata.st_mode)
        && metadata.st_uid == getuid() && metadata.st_size == static_cast<off_t>(first.size())
        && pread(fd, first.data(), first.size(), 0) == static_cast<ssize_t>(first.size())
        && pread(fd, second.data(), second.size(), 0) == static_cast<ssize_t>(second.size())
        && first == second;
    close(fd);
    return {false, valid ? std::optional<Packet>{first} : std::nullopt};
}
} // namespace

SearchPaths input_paths() {
    const char* runtime = std::getenv("XDG_RUNTIME_DIR");
    return {runtime && *runtime == '/' ? std::string(runtime) + "/katwalk/input" : "",
            "/run/user/" + std::to_string(getuid()) + "/katwalk/input",
            "/tmp/katwalk/input"};
}

void InputReader::reset() noexcept {
    source_.clear();
    sequence_.reset();
    accepted_.reset();
}

bool InputReader::fresh(Clock::time_point now) const noexcept {
    return accepted_.has_value() && now >= advanced_at_ && now - advanced_at_ <= maximum_age;
}

std::optional<Axes> InputReader::sample(const SearchPaths& paths, Clock::time_point now) {
    for (const auto& path : paths) {
        const auto result = read_packet(path);
        if (result.absent)
            continue;
        if (!result.packet) {
            reset();
            return {};
        }
        const auto& packet = *result.packet;
        const Axes axes{scalar(word(packet, 0)), scalar(word(packet, 4))};
        const auto flags = word(packet, 8);
        const auto sequence = word(packet, 12);
        if ((flags & gamepad_route) || !std::isfinite(axes.x) || !std::isfinite(axes.y)
            || std::abs(axes.x) > 1 || std::abs(axes.y) > 1) {
            reset();
            return {};
        }
        if (path != source_ || !sequence_ || now < observed_at_
            || now - observed_at_ > maximum_age) {
            source_ = path;
            sequence_ = sequence;
            accepted_.reset();
            observed_at_ = now;
            return {};
        }
        observed_at_ = now;
        const uint32_t delta = sequence - *sequence_;
        if (delta == 0) {
            if (accepted_ && (axes.x != accepted_->x || axes.y != accepted_->y))
                accepted_.reset(); // Payload changed without a sequence advance.
            return fresh(now) ? accepted_ : std::nullopt;
        }
        sequence_ = sequence;
        if (delta >= (uint32_t{1} << 31)) {
            accepted_.reset(); // Restart or backward sequence: re-establish liveness.
            return {};
        }
        accepted_ = axes;
        advanced_at_ = now;
        return accepted_;
    }
    reset();
    return {};
}
} // namespace movement
