#include "walk_merge.hpp"

#include <cassert>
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
    std::puts("OpenXR movement merge: dominance, ties, unordered comparisons and change tracking PASS");
}
