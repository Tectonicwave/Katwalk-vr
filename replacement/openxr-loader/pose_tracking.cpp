#include "pose_tracking.hpp"

#include <cmath>

namespace tracking {
std::optional<Matrix> matrix(const XrSpaceLocation& location) noexcept {
    constexpr auto required =
        XR_SPACE_LOCATION_ORIENTATION_VALID_BIT | XR_SPACE_LOCATION_POSITION_VALID_BIT;
    if ((location.locationFlags & required) != required)
        return {};
    const auto& q = location.pose.orientation;
    const auto& p = location.pose.position;
    if (!std::isfinite(p.x) || !std::isfinite(p.y) || !std::isfinite(p.z))
        return {};
    const double length =
        std::hypot(std::hypot(double(q.x), double(q.y)), std::hypot(double(q.z), double(q.w)));
    if (!std::isfinite(length) || std::abs(length - 1.0) > 0.01)
        return {};
    const double x = q.x / length, y = q.y / length;
    const double z = q.z / length, w = q.w / length;
    return Matrix{float(1 - 2 * (y * y + z * z)), float(2 * (x * y - z * w)),
                  float(2 * (x * z + y * w)),     p.x,
                  float(2 * (x * y + z * w)),     float(1 - 2 * (x * x + z * z)),
                  float(2 * (y * z - x * w)),     p.y,
                  float(2 * (x * z - y * w)),     float(2 * (y * z + x * w)),
                  float(1 - 2 * (x * x + y * y)), p.z};
}

bool Spaces::initialize(XrSession session, PFN_xrCreateReferenceSpace create,
                        PFN_xrDestroySpace destroy, XrReferenceSpaceType base_type) {
    if (view_ != XR_NULL_HANDLE && base_ != XR_NULL_HANDLE)
        return true;
    if (!create || !destroy)
        return false;

    XrReferenceSpaceCreateInfo info{};
    info.type = XR_TYPE_REFERENCE_SPACE_CREATE_INFO;
    info.poseInReferenceSpace.orientation.w = 1;
    info.referenceSpaceType = base_type;
    if (base_ == XR_NULL_HANDLE) {
        XrSpace handle = XR_NULL_HANDLE;
        if (XR_FAILED(create(session, &info, &handle)) || handle == XR_NULL_HANDLE)
            return false;
        base_ = handle;
    }
    info.referenceSpaceType = XR_REFERENCE_SPACE_TYPE_VIEW;
    XrSpace handle = XR_NULL_HANDLE;
    if (XR_FAILED(create(session, &info, &handle)) || handle == XR_NULL_HANDLE) {
        if (XR_SUCCEEDED(destroy(base_)))
            base_ = XR_NULL_HANDLE;
        return false;
    }
    if (handle == base_)
        return false;
    view_ = handle;
    return true;
}

std::optional<Matrix> Spaces::locate(XrTime time, PFN_xrLocateSpace locate) const {
    if (!locate || time <= 0 || view_ == XR_NULL_HANDLE || base_ == XR_NULL_HANDLE)
        return {};
    XrSpaceLocation location{};
    location.type = XR_TYPE_SPACE_LOCATION;
    if (locate(view_, base_, time, &location) != XR_SUCCESS)
        return {};
    return matrix(location);
}
} // namespace tracking
