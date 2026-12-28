#pragma once

#include "walk_input.hpp"
#include <cmath>
#include <cstdint>

namespace kat {

// Preserve the application's axis on ties or unordered comparisons.
inline bool merge_walk_axis(float walk, float& current) {
    if (std::fabs(walk) > std::fabs(current)) {
        current = walk;
        return true;
    }

    return false;
}

// OpenXR resolves Vector2 sources by length. Merging axes separately can
// produce a direction neither source requested, even exceeding unit length.
inline bool merge_walk_vector(float x, float y, float& current_x, float& current_y) {
    if (std::hypot(x, y) > std::hypot(current_x, current_y)) {
        current_x = x;
        current_y = y;
        return true;
    }
    return false;
}

struct SyncedWalk {
    uint64_t generation = 0;
    float x = 0;
    float y = 0;
    WalkInput::Clock::time_point expires{};

    void sync(WalkInput& input, WalkInput::Clock::time_point now) {
        ++generation;
        x = y = 0;
        input.read(x, y, now, &expires);
    }

    void checkExpiry(WalkInput::Clock::time_point now) {
        // Never renew the writer's deadline from a cached sample. A stalled
        // sync loop must still fail neutral at the original stale boundary.
        if ((x != 0 || y != 0) && now >= expires) {
            x = y = 0;
            ++generation;
        }
    }
};

// The runtime's changed flag describes its own value. When either of two
// consecutive observations used treadmill input, compare the effective values
// delivered to the app. Repeated getters share that same comparison.
struct WalkActionHistory {
    uint64_t sync = 0;
    bool injected = false;
    bool changed = false;
    float x = 0;
    float y = 0;

    bool observe(uint64_t generation, bool runtime_changed, bool active, float vx, float vy) {
        if (generation == sync)
            return changed;
        const bool consecutive = sync != 0 && generation == sync + 1;
        changed = consecutive && (injected || active) ? x != vx || y != vy : runtime_changed;
        sync = generation;
        injected = active;
        x = vx;
        y = vy;
        return changed;
    }
};

} // namespace kat
