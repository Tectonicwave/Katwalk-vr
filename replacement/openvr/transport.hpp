#pragma once
#include <array>
#include <chrono>
#include <cstdint>
#include <optional>
#include <string>
#include <vector>

namespace locomotion {
using Clock = std::chrono::steady_clock;

struct Axes {
    float x = 0;
    float y = 0;
};

struct Sample {
    Axes axes;
    std::uint32_t flags;
    std::uint32_t sequence;
};

std::optional<Sample> decode_input(const std::array<unsigned char, 16>& bytes);
std::vector<std::string> default_input_directories();

class InputReader {
  public:
    explicit InputReader(std::vector<std::string> directories);
    Axes read(Clock::time_point now);
    void reset();

  private:
    std::vector<std::string> directories_;
    std::optional<Sample> previous_;
    std::optional<Clock::time_point> advanced_;
    std::size_t source_ = 0;
    std::uint64_t source_device_ = 0;
    std::uint64_t source_inode_ = 0;
};

using Matrix = std::array<float, 12>;
using PoseRecord = std::array<unsigned char, 168>;
PoseRecord encode_pose(std::uint32_t sequence, const std::optional<Matrix>& head);

class PoseWriter {
  public:
    explicit PoseWriter(std::string directory);
    bool publish(const std::optional<Matrix>& head);

  private:
    std::string directory_;
    std::uint32_t sequence_ = 0;
};
}
