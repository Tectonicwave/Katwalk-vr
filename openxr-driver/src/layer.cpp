// OpenXR API layer for treadmill input and the wrist HUD.
// OpenXR has no treadmill device role. This layer merges fresh walk input into
// the game's resolved left-hand movement actions and leaves other inputs alone.
// The Vulkan HUD submits a separate composition quad without drawing into the
// game's render target. DISABLE_KATWALK_XR_LAYER=1 disables the entire layer.

#define XR_USE_GRAPHICS_API_VULKAN
#include <vulkan/vulkan.h>

#include <openxr.h>
#include <openxr_platform.h>
#include <openxr_loader_negotiation.h>

#include "katwalk_shm.h"
#include "hud_frame_reader.hpp"
#include "layer_log.hpp"
#include "frame_output.hpp"
#include "walk_input.hpp"
#include "vr_input_paths.hpp"
#include "walk_merge.hpp"
#include "movement_binding.hpp"
#include "output_status.hpp"
#include "vulkan_hud_policy.hpp"
#include "swapchain_enumeration.hpp"
#include "safety.hpp"

#ifndef KATWALK_VERSION
#define KATWALK_VERSION "0.0.0-dev" // normally injected by the Makefile from VERSION
#endif

// All native producers and consumers must agree on the file ABI.
static_assert(sizeof(KatInput) == 16, "KatInput layout drifted");
static_assert(sizeof(KatHud) == 76, "KatHud layout drifted");
static_assert(sizeof(KatLaser) == 24, "KatLaser layout drifted");
static_assert(sizeof(KatPoses) == 168, "KatPoses layout drifted");

#include <atomic>
#include <cmath>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <cstdlib>
#include <fstream>
#include <mutex>
#include <optional>
#include <set>
#include <map>
#include <string>
#include <vector>

#include <dlfcn.h>
#include <fcntl.h>
#include <pwd.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#if defined(__GNUC__)
#define KAT_EXPORT extern "C" __attribute__((visibility("default")))
#else
#define KAT_EXPORT extern "C"
#endif

namespace {

#include "layer_input.hpp"

// Borrow the application's Vulkan handles to submit a wrist quad in xrEndFrame.
// Non-Vulkan sessions keep locomotion support without the HUD.

namespace hud {
#include "layer_hud_state.hpp"

#include "layer_hud_vulkan.hpp"

#include "layer_hud_bridge.hpp"

#include "layer_hud_interaction.hpp"

} // namespace hud


#include "layer_hooks.hpp"

} // namespace

KAT_EXPORT XRAPI_ATTR XrResult XRAPI_CALL xrNegotiateLoaderApiLayerInterface(
    const XrNegotiateLoaderInfo* loaderInfo, const char* /*layerName*/,
    XrNegotiateApiLayerRequest* apiLayerRequest) {
    if (!loaderInfo || !apiLayerRequest)
        return XR_ERROR_INITIALIZATION_FAILED;

    constexpr uint32_t loader_interface_version = 1;
    if (loaderInfo->structType != XR_LOADER_INTERFACE_STRUCT_LOADER_INFO ||
        apiLayerRequest->structType != XR_LOADER_INTERFACE_STRUCT_API_LAYER_REQUEST ||
        loaderInfo->structVersion != loader_interface_version ||
        apiLayerRequest->structVersion != loader_interface_version ||
        loaderInfo->structSize < sizeof(XrNegotiateLoaderInfo) ||
        apiLayerRequest->structSize < sizeof(XrNegotiateApiLayerRequest))
        return XR_ERROR_INITIALIZATION_FAILED;

    if (loaderInfo->minInterfaceVersion > XR_CURRENT_LOADER_API_LAYER_VERSION ||
        loaderInfo->maxInterfaceVersion < XR_CURRENT_LOADER_API_LAYER_VERSION ||
        loaderInfo->minApiVersion > XR_CURRENT_API_VERSION)
        return XR_ERROR_INITIALIZATION_FAILED;

    // Advertise an API version inside the loader's supported range. Proton ships an
    // older loader (e.g. 1.1.36) than our headers (1.1.60); declaring a version above
    // loaderInfo->maxApiVersion makes the loader silently drop the layer.
    XrVersion api = XR_CURRENT_API_VERSION;
    if (api > loaderInfo->maxApiVersion)
        api = loaderInfo->maxApiVersion;

    apiLayerRequest->layerInterfaceVersion = XR_CURRENT_LOADER_API_LAYER_VERSION;
    apiLayerRequest->layerApiVersion = api;
    apiLayerRequest->getInstanceProcAddr = katwalk_xrGetInstanceProcAddr;
    apiLayerRequest->createApiLayerInstance = katwalk_xrCreateApiLayerInstance;

    return XR_SUCCESS;
}
