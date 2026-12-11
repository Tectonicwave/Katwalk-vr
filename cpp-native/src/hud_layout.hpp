#pragma once

#include "katwalk_shm.h"

namespace kat::hud::layout {

// These bounds are shared by drawing and laser hit testing.
inline constexpr int tab_count = 3;
inline constexpr double tab_left = 20.0;
inline constexpr double tab_gap = 12.0;
inline constexpr double tab_top = 252.0;
inline constexpr double tab_bottom = 294.0;
inline constexpr double tab_width =
    (KATWALK_HUD_W - 2 * tab_left - (tab_count - 1) * tab_gap) / tab_count;

inline constexpr double tab_x(int index) {
    return tab_left + index * (tab_width + tab_gap);
}

inline constexpr double control_left = 300.0;
inline constexpr double control_right = 488.0;
inline constexpr double minus_right = 344.0;
inline constexpr double plus_left = 444.0;
inline constexpr double lock_top = 50.0;
inline constexpr double lock_bottom = 90.0;

inline constexpr double stepper_height = 36.0;
inline constexpr double speed_row = 98.0;
inline constexpr double deadzone_row = 142.0;
inline constexpr double distance_row = 186.0;

} // namespace kat::hud::layout
