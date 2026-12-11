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

} // namespace kat
