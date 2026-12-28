#include "walk_merge.hpp"

#include <cassert>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <limits>

int main() {
    float current = .25f;
    assert(kat::merge_walk_axis(-.5f, current) && current == -.5f);
    assert(!kat::merge_walk_axis(.5f, current) && current == -.5f);
    assert(!kat::merge_walk_axis(.1f, current) && current == -.5f);
    assert(kat::merge_walk_axis(.75f, current) && current == .75f);

    current = -0.f;
    assert(!kat::merge_walk_axis(0.f, current) && std::signbit(current));
    assert(kat::merge_walk_axis(.01f, current) && current == .01f);

    const float nan = std::numeric_limits<float>::quiet_NaN();
    assert(!kat::merge_walk_axis(nan, current) && current == .01f);
    current = nan;
    assert(!kat::merge_walk_axis(.5f, current) && std::isnan(current));

    current = std::numeric_limits<float>::infinity();
    assert(!kat::merge_walk_axis(1.f, current) && std::isinf(current));

    float x = .8f;
    float y = 0;
    assert(kat::merge_walk_vector(0, .9f, x, y) && x == 0 && y == .9f);
    assert(!kat::merge_walk_vector(.9f, 0, x, y) && x == 0 && y == .9f);
    assert(!kat::merge_walk_vector(nan, 1, x, y) && x == 0 && y == .9f);
    assert(!kat::merge_walk_vector(.6f, .6f, x, y) && x == 0 && y == .9f);
    // The same treadmill sample arriving through two integrations must not
    // double magnitude or flip on an equal-magnitude opposite input.
    x = .4f;
    y = -.3f;
    assert(!kat::merge_walk_vector(.4f, -.3f, x, y) && x == .4f && y == -.3f);
    assert(!kat::merge_walk_vector(-.4f, .3f, x, y) && x == .4f && y == -.3f);

    kat::WalkActionHistory history;
    assert(!history.observe(1, false, false, 0, 0));
    assert(history.observe(2, false, true, .5f, 0));
    assert(history.observe(2, false, true, .5f, 0)); // repeat getter
    assert(!history.observe(3, true, true, .5f, 0)); // hidden controller motion
    assert(!history.observe(4, true, false, .5f, 0)); // identical handover
    assert(history.observe(5, true, false, 0, 0)); // runtime only
    assert(history.observe(6, false, true, .01f, 0));
    assert(history.observe(7, false, false, 0, 0)); // release
    assert(!history.observe(10, false, true, .5f, 0)); // inactive gap

    uint64_t state = 0x9e3779b97f4a7c15ULL;
    auto next = [&] {
        state = state * 6364136223846793005ULL + 1442695040888963407ULL;
        return static_cast<uint32_t>(state >> 32);
    };
    auto next_float = [&] { return (static_cast<float>(next() % 2001) - 1000.f) / 1000.f; };
    for (int i = 0; i < 5000; ++i) {
        const float walk = next_float();
        float current = next_float();
        const float previous = current;
        const bool injected = kat::merge_walk_axis(walk, current);
        assert(injected == (std::fabs(walk) > std::fabs(previous)));
        assert(injected ? current == walk : current == previous);
    }
    for (int i = 0; i < 5000; ++i) {
        const bool was = (next() & 1) != 0;
        const bool active = (next() & 1) != 0;
        const float px = next_float();
        const float py = next_float();
        const float x = (next() & 1) ? px : next_float();
        const float y = (next() & 1) ? py : next_float();
        kat::WalkActionHistory observed;
        const bool runtime_changed = (next() & 1) != 0;
        observed.observe(1, false, was, px, py);
        const bool expected = was || active ? px != x || py != y : runtime_changed;
        assert(observed.observe(2, runtime_changed, active, x, y) == expected);
        assert(observed.observe(2, runtime_changed, active, x, y) == expected);
        float vx = px, vy = py;
        const bool longer = std::hypot(x, y) > std::hypot(px, py);
        assert(kat::merge_walk_vector(x, y, vx, vy) == longer);
        assert(vx == (longer ? x : px) && vy == (longer ? y : py));
    }
    std::puts("OpenXR movement merge: dominance, ties, unordered comparisons, change tracking and randomized properties PASS");
}
