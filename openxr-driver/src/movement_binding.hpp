#pragma once
#include <string_view>

namespace kat {

// Classify exact runtime-resolved input paths, not action names or substrings.
enum class MovementAxis { None, Vector, X, Y };

struct MovementBinding {
    bool vector = false;
    bool x = false;
    bool y = false;
    bool right = false;
    bool other_left = false;
    bool other = false;

    void add(std::string_view path) {
        constexpr std::string_view left = "/user/hand/left/input/";
        if (path.starts_with("/user/hand/right/")) {
            right = true;
            return;
        }

        if (!path.starts_with(left)) {
            if (path.starts_with("/user/hand/left/"))
                other_left = true;
            else
                other = true;
            return;
        }

        auto part = path.substr(left.size());
        if (part == "thumbstick" || part == "trackpad" || part == "joystick")
            vector = true;
        else if (part == "thumbstick/x" || part == "trackpad/x" || part == "joystick/x")
            x = true;
        else if (part == "thumbstick/y" || part == "trackpad/y" || part == "joystick/y")
            y = true;
        else
            other_left = true;
    }

    MovementAxis axis(bool left_subaction, bool unspecified, bool scalar) const {
        if ((!left_subaction && !unspecified) || other_left || (unspecified && (right || other)))
            return MovementAxis::None;

        if (!scalar)
            return (vector || (x && y)) ? MovementAxis::Vector : MovementAxis::None;

        if (vector || x == y)
            return MovementAxis::None;

        return x ? MovementAxis::X : MovementAxis::Y;
    }
};

} // namespace kat
