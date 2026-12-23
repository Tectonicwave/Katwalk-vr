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

    assert(!kat::injected_state_changed(false, 0.f, 0.f, false, 0.f, 0.f));
    assert(kat::injected_state_changed(false, 0.f, 0.f, true, 0.5f, 0.f));
    assert(!kat::injected_state_changed(true, 0.5f, 0.f, true, 0.5f, 0.f));
    assert(kat::injected_state_changed(true, 0.5f, 0.f, true, 0.6f, 0.f));
    assert(kat::injected_state_changed(true, 0.5f, 0.f, true, 0.5f, 0.1f));
    assert(kat::injected_state_changed(true, 0.5f, 0.f, false, 0.f, 0.f));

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
        const bool expected = was != active || (active && (px != x || py != y));
        assert(kat::injected_state_changed(was, px, py, active, x, y) == expected);
    }
    std::puts("OpenXR movement merge: dominance, ties, unordered comparisons, change tracking and randomized properties PASS");
}
