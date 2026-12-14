#include "hud_record.hpp"
#include <array>
#include <cerrno>
#include <cmath>
#include <cstring>
#include <limits>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

namespace hud {
namespace {
using Header = std::array<unsigned char, header_bytes>;

struct File {
    int fd;

    ~File() {
        if (fd >= 0)
            close(fd);
    }
};

bool read_exact(int fd, void* data, size_t size, off_t offset) {
    auto* bytes = static_cast<unsigned char*>(data);
    while (size) {
        const auto n = pread(fd, bytes, size, offset);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            return false;
        bytes += n;
        offset += n;
        size -= static_cast<size_t>(n);
    }
    return true;
}

uint32_t word(const Header& h, size_t offset) {
    uint32_t value = 0;
    for (unsigned i = 0; i < 4; ++i)
        value |= uint32_t(h[offset + i]) << (8 * i);
    return value;
}

float number(const Header& h, size_t offset) {
    static_assert(sizeof(float) == 4 && std::numeric_limits<float>::is_iec559);
    const auto bits = word(h, offset);
    float value;
    std::memcpy(&value, &bits, 4);
    return value;
}

std::optional<XrPosef> pose(const Header& h) {
    double m[3][4];
    for (size_t row = 0; row < 3; ++row)
        for (size_t col = 0; col < 4; ++col) {
            m[row][col] = number(h, 24 + 4 * (row * 4 + col));
            if (!std::isfinite(m[row][col]))
                return {};
        }
    // A quad pose must be rigid, not a scaled, reflected or sheared transform.
    for (size_t i = 0; i < 3; ++i)
        for (size_t j = i; j < 3; ++j) {
            double dot = 0;
            for (size_t k = 0; k < 3; ++k)
                dot += m[i][k] * m[j][k];
            if (std::abs(dot - (i == j ? 1.0 : 0.0)) > .001)
                return {};
        }
    const double determinant = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) -
                               m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) +
                               m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if (std::abs(determinant - 1.0) > .002)
        return {};

    // Select the largest quaternion component to avoid a near-zero divisor.
    const double candidates[] = {1 + m[0][0] + m[1][1] + m[2][2], 1 + m[0][0] - m[1][1] - m[2][2],
                                 1 - m[0][0] + m[1][1] - m[2][2], 1 - m[0][0] - m[1][1] + m[2][2]};
    size_t largest = 0;
    for (size_t i = 1; i < 4; ++i)
        if (candidates[i] > candidates[largest])
            largest = i;
    const double a = .5 * std::sqrt(candidates[largest]), scale = .25 / a;
    double x, y, z, w;
    switch (largest) {
    case 0:
        w = a;
        x = (m[2][1] - m[1][2]) * scale;
        y = (m[0][2] - m[2][0]) * scale;
        z = (m[1][0] - m[0][1]) * scale;
        break;
    case 1:
        x = a;
        w = (m[2][1] - m[1][2]) * scale;
        y = (m[0][1] + m[1][0]) * scale;
        z = (m[0][2] + m[2][0]) * scale;
        break;
    case 2:
        y = a;
        w = (m[0][2] - m[2][0]) * scale;
        x = (m[0][1] + m[1][0]) * scale;
        z = (m[1][2] + m[2][1]) * scale;
        break;
    default:
        z = a;
        w = (m[1][0] - m[0][1]) * scale;
        x = (m[0][2] + m[2][0]) * scale;
        y = (m[1][2] + m[2][1]) * scale;
        break;
    }
    const double length = std::hypot(std::hypot(x, y), std::hypot(z, w));
    if (!std::isfinite(length) || length == 0)
        return {};
    return XrPosef{{float(x / length), float(y / length), float(z / length), float(w / length)},
                   {float(m[0][3]), float(m[1][3]), float(m[2][3])}};
}
} // namespace

std::optional<Record> read_record(const std::string& path) {
    File file{open(path.c_str(), O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC)};
    struct stat status{};
    if (file.fd < 0 || fstat(file.fd, &status) != 0 || !S_ISREG(status.st_mode) ||
        status.st_uid != getuid() ||
        status.st_size != static_cast<off_t>(header_bytes + pixel_bytes))
        return {};
    Header before{}, after{};
    if (!read_exact(file.fd, before.data(), before.size(), 0))
        return {};
    const auto sequence = word(before, 0);
    if (!sequence || sequence != word(before, 72) || word(before, 4) != width_pixels ||
        word(before, 8) != height_pixels || word(before, 12) != 1 || word(before, 16) != 3)
        return {};
    const float width = number(before, 20);
    const float height = width * (float(height_pixels) / float(width_pixels));
    const auto transform = pose(before);
    if (!transform || !std::isfinite(width) || !std::isfinite(height) || width <= 0 || height <= 0)
        return {};
    Record result{sequence, *transform, {width, height}, std::vector<unsigned char>(pixel_bytes)};
    if (!read_exact(file.fd, result.pixels.data(), result.pixels.size(), header_bytes) ||
        !read_exact(file.fd, after.data(), after.size(), 0) || before != after)
        return {};
    return result;
}
} // namespace hud
