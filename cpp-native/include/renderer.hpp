#pragma once
#include "common.hpp"
#include <array>
#include <cstdint>
#include <string_view>

namespace kat::hud {
// Injected from the project VERSION file by the native build.
inline constexpr std::string_view kPackageVersion = KATWALK_VERSION;
std::vector<uint8_t> render(const Json& state, bool flash, int view, bool locked,
                            std::optional<std::array<float, 2>> cursor = std::nullopt);
Json demo_state(double seconds);
// Release Cairo's process-global font/surface caches after all Painter objects die.
void renderer_shutdown() noexcept;
} // namespace kat::hud
