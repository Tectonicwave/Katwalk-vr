#pragma once

#define XR_NO_PROTOTYPES
#include "openxr.h"

#include <array>
#include <optional>

namespace tracking {
using Matrix = std::array<float, 12>;

// Convert a finite unit quaternion and translation to a row-major affine transform.
std::optional<Matrix> matrix(const XrSpaceLocation& location) noexcept;

class Spaces {
  public:
    // The session owns all spaces. No calls are made after session destruction.
    bool initialize(XrSession session, PFN_xrCreateReferenceSpace create,
                    PFN_xrDestroySpace destroy, XrReferenceSpaceType base_type);
    std::optional<Matrix> locate(XrTime time, PFN_xrLocateSpace locate) const;

    XrSpace view() const noexcept {
        return view_;
    }

    XrSpace base() const noexcept {
        return base_;
    }

  private:
    XrSpace view_ = XR_NULL_HANDLE;
    XrSpace base_ = XR_NULL_HANDLE;
};
} // namespace tracking
