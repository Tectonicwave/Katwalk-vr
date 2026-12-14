#pragma once

#include <array>
#include <chrono>
#include <cstdint>
#include <optional>
#include <string>

namespace movement {
using Clock = std::chrono::steady_clock;
constexpr auto maximum_age = std::chrono::milliseconds(100);

struct Axes {
    float x;
    float y;
};

using SearchPaths = std::array<std::string, 3>;
SearchPaths input_paths();

class InputReader {
  public:
    // The first observation of a source only establishes a sequence baseline.
    std::optional<Axes> sample(const SearchPaths&, Clock::time_point now);
    void reset() noexcept;
    bool fresh(Clock::time_point now) const noexcept;

  private:
    std::string source_;
    std::optional<uint32_t> sequence_;
    std::optional<Axes> accepted_;
    Clock::time_point advanced_at_{};
    Clock::time_point observed_at_{};
};
} // namespace movement
