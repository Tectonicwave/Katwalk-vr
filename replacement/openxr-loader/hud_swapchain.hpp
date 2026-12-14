#pragma once
#include "hud_record.hpp"
#include <memory>

namespace hud {
class Upload {
  public:
    virtual ~Upload() = default;
    virtual int64_t format() const noexcept = 0;
    virtual bool initialize(XrSwapchain, PFN_xrEnumerateSwapchainImages) = 0;
    virtual bool ready() noexcept = 0;
    virtual bool copy(uint32_t index, const std::vector<unsigned char>& pixels) noexcept = 0;
    // Return false if GPU work could not safely be retired.
    virtual bool finish() noexcept = 0;
};

struct SwapchainApi {
    PFN_xrEnumerateSwapchainFormats formats = nullptr;
    PFN_xrCreateSwapchain create = nullptr;
    PFN_xrDestroySwapchain destroy = nullptr;
    PFN_xrEnumerateSwapchainImages images = nullptr;
    PFN_xrAcquireSwapchainImage acquire = nullptr;
    PFN_xrWaitSwapchainImage wait = nullptr;
    PFN_xrReleaseSwapchainImage release = nullptr;
};

class Swapchain {
  public:
    Swapchain(XrSession session, SwapchainApi api, std::unique_ptr<Upload> upload);
    std::optional<XrCompositionLayerQuad> prepare(XrSpace view,
                                                  const std::optional<Record>& record);
    void shutdown() noexcept;

  private:
    bool initialize();
    XrSession session_;
    SwapchainApi api_;
    std::unique_ptr<Upload> upload_;
    XrSwapchain handle_ = XR_NULL_HANDLE;
    bool disabled_ = false;
    bool acquired_ = false;
    uint32_t index_ = 0;
};

// Returns a Vulkan implementation only if built with SDK headers and the
// session supplies a supported graphics binding. No runtime/driver work here.
std::unique_ptr<Upload> vulkan_upload(const XrSessionCreateInfo* info);
} // namespace hud
