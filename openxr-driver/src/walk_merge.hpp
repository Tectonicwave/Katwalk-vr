#pragma once

#include <cmath>

namespace kat {

// Preserve the application's axis on ties or unordered comparisons.
inline bool merge_walk_axis(float walk, float& current) {
    if (std::fabs(walk) > std::fabs(current)) {
        current = walk;
        return true;
    }

    return false;
}

// True when the reported injected value differs from the previous report, so
// changedSinceLastSync follows actual value changes instead of staying set.
inline bool injected_state_changed(bool was_active, float previous_x, float previous_y,
                                   bool active, float x, float y) {
    return was_active != active || (active && (previous_x != x || previous_y != y));
}

} // namespace kat
