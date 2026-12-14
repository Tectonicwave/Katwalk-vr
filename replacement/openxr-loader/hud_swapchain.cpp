#include "hud_swapchain.hpp"
#include <algorithm>
#include <utility>

namespace hud {
Swapchain::Swapchain(XrSession session, SwapchainApi api, std::unique_ptr<Upload> upload)
    : session_(session), api_(api), upload_(std::move(upload)) {}

bool Swapchain::initialize() {
    if (!upload_ || !api_.formats || !api_.create || !api_.destroy || !api_.images ||
        !api_.acquire || !api_.wait || !api_.release)
        return false;
    uint32_t count = 0;
    if (api_.formats(session_, 0, &count, nullptr) != XR_SUCCESS || !count)
        return false;
    std::vector<int64_t> formats(count);
    if (api_.formats(session_, count, &count, formats.data()) != XR_SUCCESS ||
        count > formats.size())
        return false;
    if (std::find(formats.begin(), formats.begin() + count, upload_->format()) ==
        formats.begin() + count)
        return false;

    XrSwapchainCreateInfo info{};
    info.type = XR_TYPE_SWAPCHAIN_CREATE_INFO;
    info.usageFlags = XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT | XR_SWAPCHAIN_USAGE_TRANSFER_DST_BIT;
    info.format = upload_->format();
    info.sampleCount = info.faceCount = info.arraySize = info.mipCount = 1;
    info.width = width_pixels;
    info.height = height_pixels;
    XrSwapchain created = XR_NULL_HANDLE;
    const auto result = api_.create(session_, &info, &created);
    if (XR_FAILED(result) || created == XR_NULL_HANDLE)
        return false;
    handle_ = created;
    if (result != XR_SUCCESS)
        return false;
    return upload_->initialize(handle_, api_.images);
}

std::optional<XrCompositionLayerQuad> Swapchain::prepare(XrSpace view,
                                                         const std::optional<Record>& record) {
    if (disabled_ || view == XR_NULL_HANDLE)
        return {};
    if (handle_ == XR_NULL_HANDLE) {
        if (!record)
            return {};
        bool initialized = false;
        try {
            initialized = initialize();
        } catch (const std::bad_alloc&) {
            // Cleanup any swapchain or graphics allocations already acquired.
        }
        if (!initialized) {
            shutdown();
            return {};
        }
    }
    if (!upload_->ready())
        return {};
    if (!acquired_) {
        if (!record)
            return {};
        XrSwapchainImageAcquireInfo acquire{};
        acquire.type = XR_TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO;
        const auto result = api_.acquire(handle_, &acquire, &index_);
        if (XR_FAILED(result)) {
            disabled_ = true;
            return {};
        }
        acquired_ = true;
        if (result != XR_SUCCESS) {
            disabled_ = true;
            return {};
        }
    }

    XrSwapchainImageWaitInfo wait{};
    wait.type = XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO;
    wait.timeout = 0; // An optional overlay must not block the game frame.
    const auto waited = api_.wait(handle_, &wait);
    if (waited == XR_TIMEOUT_EXPIRED)
        return {}; // Keep the same acquired image; wait again on the next frame.
    if (XR_FAILED(waited)) {
        disabled_ = true;
        return {};
    }

    const bool uploaded = waited == XR_SUCCESS && record && upload_->copy(index_, record->pixels);
    XrSwapchainImageReleaseInfo release{};
    release.type = XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO;
    const auto released = api_.release(handle_, &release);
    if (XR_FAILED(released)) {
        disabled_ = true;
        return {};
    }
    acquired_ = false;
    if (released != XR_SUCCESS || waited != XR_SUCCESS) {
        disabled_ = true;
        return {};
    }
    if (!uploaded) {
        if (record)
            disabled_ = true;
        return {};
    }

    XrCompositionLayerQuad quad{};
    quad.type = XR_TYPE_COMPOSITION_LAYER_QUAD;
    quad.layerFlags = XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT |
                      XR_COMPOSITION_LAYER_UNPREMULTIPLIED_ALPHA_BIT;
    quad.space = view;
    quad.eyeVisibility = XR_EYE_VISIBILITY_BOTH;
    quad.subImage.swapchain = handle_;
    quad.subImage.imageRect.extent = {int32_t(width_pixels), int32_t(height_pixels)};
    quad.pose = record->pose;
    quad.size = record->size;
    return quad;
}

void Swapchain::shutdown() noexcept {
    disabled_ = true;
    if (upload_ && !upload_->finish())
        return;
    if (handle_ != XR_NULL_HANDLE && api_.destroy && XR_SUCCEEDED(api_.destroy(handle_))) {
        handle_ = XR_NULL_HANDLE;
        acquired_ = false;
    }
}
} // namespace hud
