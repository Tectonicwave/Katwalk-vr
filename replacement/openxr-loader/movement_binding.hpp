#pragma once

#define XR_NO_PROTOTYPES
#include "openxr.h"

namespace movement {
enum class Axis { none, vector, x, y };

Axis resolve_binding(XrInstance instance, XrSession session, const XrActionStateGetInfo& info,
                     PFN_xrEnumerateBoundSourcesForAction enumerate, PFN_xrPathToString stringify);

float stronger(float controller, float treadmill) noexcept;
} // namespace movement
