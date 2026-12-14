#include "movement_binding.hpp"

#include <array>
#include <cmath>
#include <string_view>

namespace movement {
namespace {
constexpr std::string_view left = "/user/hand/left";

std::string_view path_name(XrInstance instance, XrPath path, PFN_xrPathToString stringify,
                           std::array<char, XR_MAX_PATH_LENGTH>& buffer) {
    uint32_t size = 0;
    if (stringify(instance, path, static_cast<uint32_t>(buffer.size()), &size, buffer.data()) !=
            XR_SUCCESS ||
        size < 2 || size > buffer.size() || buffer[size - 1] != '\0')
        return {};
    const std::string_view name(buffer.data(), size - 1);
    return name.find('\0') == std::string_view::npos ? name : std::string_view{};
}

Axis classify(std::string_view path) {
    constexpr std::string_view prefix = "/user/hand/left/input/";
    if (path.substr(0, prefix.size()) != prefix)
        return Axis::none;
    path.remove_prefix(prefix.size());
    const auto slash = path.find('/');
    const auto component = path.substr(0, slash);
    if (component != "joystick" && component != "thumbstick" && component != "trackpad")
        return Axis::none;
    if (slash == std::string_view::npos)
        return Axis::vector;
    const auto suffix = path.substr(slash);
    if (suffix == "/x")
        return Axis::x;
    if (suffix == "/y")
        return Axis::y;
    return Axis::none;
}
} // namespace

Axis resolve_binding(XrInstance instance, XrSession session, const XrActionStateGetInfo& info,
                     PFN_xrEnumerateBoundSourcesForAction enumerate, PFN_xrPathToString stringify) {
    if (!enumerate || !stringify)
        return Axis::none;
    std::array<char, XR_MAX_PATH_LENGTH> path{};
    if (info.subactionPath != XR_NULL_PATH &&
        path_name(instance, info.subactionPath, stringify, path) != left)
        return Axis::none;

    XrBoundSourcesForActionEnumerateInfo query{};
    query.type = XR_TYPE_BOUND_SOURCES_FOR_ACTION_ENUMERATE_INFO;
    query.action = info.action;
    uint32_t count = 0;
    if (enumerate(session, &query, 0, &count, nullptr) != XR_SUCCESS || count != 1)
        return Axis::none;
    XrPath source = XR_NULL_PATH;
    if (enumerate(session, &query, 1, &count, &source) != XR_SUCCESS || count != 1 ||
        source == XR_NULL_PATH)
        return Axis::none;
    return classify(path_name(instance, source, stringify, path));
}

float stronger(float controller, float treadmill) noexcept {
    return std::isfinite(controller) && std::abs(treadmill) > std::abs(controller) ? treadmill
                                                                                   : controller;
}
} // namespace movement
