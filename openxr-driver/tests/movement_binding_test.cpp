#include "movement_binding.hpp"
#include <cassert>
#include <cstdio>
using kat::MovementAxis;
int main() {
    kat::MovementBinding vector_binding;
    vector_binding.add("/user/hand/left/input/thumbstick");
    assert(vector_binding.axis(false, true, false) == MovementAxis::Vector);
    assert(vector_binding.axis(true, false, true) == MovementAxis::None);
    assert(vector_binding.axis(false, false, false) == MovementAxis::None);

    vector_binding.add("/user/hand/right/input/thumbstick");
    assert(vector_binding.axis(false, true, false) == MovementAxis::None);
    assert(vector_binding.axis(true, false, false) == MovementAxis::Vector);

    vector_binding.add("/user/hand/left/input/trigger/value");
    assert(vector_binding.axis(true, false, false) == MovementAxis::None);

    kat::MovementBinding scalar;
    scalar.add("/user/hand/left/input/trackpad/y");
    assert(scalar.axis(true, false, true) == MovementAxis::Y);
    assert(scalar.axis(false, true, false) == MovementAxis::None);
    scalar.add("/user/hand/left/input/thumbstick/x");
    assert(scalar.axis(true, false, true) == MovementAxis::None);
    assert(scalar.axis(true, false, false) == MovementAxis::Vector);

    kat::MovementBinding joystick;
    joystick.add("/user/hand/left/input/joystick");
    assert(joystick.axis(false, true, false) == MovementAxis::Vector);
    joystick.add("/user/hand/left/input/trackpad/x");
    assert(joystick.axis(true, false, false) == MovementAxis::Vector);
    joystick.add("/user/hand/left/input/joystick/y");
    assert(joystick.axis(true, false, true) == MovementAxis::None);

    kat::MovementBinding joystick_scalar;
    joystick_scalar.add("/user/hand/left/input/joystick/x");
    assert(joystick_scalar.axis(true, false, true) == MovementAxis::X);
    joystick_scalar.add("/user/hand/right/input/joystick");
    assert(joystick_scalar.axis(false, true, false) == MovementAxis::None);

    kat::MovementBinding both_hands;
    both_hands.add("/user/hand/left/input/thumbstick");
    both_hands.add("/user/hand/right/input/thumbstick");
    assert(both_hands.axis(false, true, true) == MovementAxis::None);
    assert(both_hands.axis(false, true, false) == MovementAxis::None);

    kat::MovementBinding false_match;
    false_match.add("/user/hand/left/input/thumbstick/click");
    false_match.add("/user/hand/left/input/thumbstick_extra");
    assert(false_match.axis(true, false, false) == MovementAxis::None);

    std::puts("OpenXR movement binding: exact vector/scalar paths, joystick aliases, "
              "ambiguous/right-hand rejection PASS");
}
