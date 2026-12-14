#pragma once
#include "pose_tracking.hpp"

#include <cstdint>
#include <string>

namespace tracking {
constexpr size_t pose_bytes = 168;
using PoseRecord = std::array<unsigned char, pose_bytes>;
PoseRecord encode(uint32_t sequence, uint32_t recenter, const std::optional<Matrix>& head) noexcept;

class Publisher {
  public:
    explicit Publisher(std::string directory);
    bool publish(const std::optional<Matrix>& head) noexcept;

    void recentered() noexcept {
        ++recenter_;
    }

  private:
    std::string directory_;
    uint32_t sequence_ = 0;
    uint32_t recenter_ = 0;
    bool initialized_ = false;
};
} // namespace tracking
