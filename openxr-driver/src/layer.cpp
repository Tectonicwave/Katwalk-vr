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


XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrCreateSession(XrInstance instance,
                                                       const XrSessionCreateInfo* ci,
                                                       XrSession* session) {
    XrResult r = g.nextCreateSession ? g.nextCreateSession(instance, ci, session)
                                     : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (XR_SUCCEEDED(r) && session)
        hud::onSessionCreated(*session, ci);
    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrEndFrame(XrSession session,
                                                  const XrFrameEndInfo* frameEndInfo) {
    hud::PreparedFrame prepared{};
    if (frameEndInfo)
        hud::prepareFrame(session, frameEndInfo->displayTime, prepared);
    const XrCompositionLayerBaseHeader* quad =
        prepared.has_quad ? (const XrCompositionLayerBaseHeader*)&prepared.quad : nullptr;
    static uint32_t dbgN = 0;
    bool dbg = (dbgN++ % hud::diagnostic_interval_frames) ==
               0; // 1/s: what the app submits + whether we appended
    if (quad && frameEndInfo && g.nextEndFrame) {
        std::vector<const XrCompositionLayerBaseHeader*> layers(
            frameEndInfo->layers, frameEndInfo->layers + frameEndInfo->layerCount);
        layers.push_back(quad);
        XrFrameEndInfo ni = *frameEndInfo;
        ni.layerCount = (uint32_t)layers.size();
        ni.layers = layers.data();
        XrResult res = g.nextEndFrame(session, &ni);
        if (dbg) {
            layer_logf(128, "HUD: endFrame app_layers=%u type0=%d + quad -> res=%d",
                          frameEndInfo->layerCount,
                          frameEndInfo->layerCount ? (int)frameEndInfo->layers[0]->type : -1,
                          (int)res);
        }

        return res;
    }

    if (dbg && frameEndInfo) {
        layer_logf(128, "HUD: endFrame app_layers=%u NO quad appended",
                      frameEndInfo->layerCount);
    }

    return g.nextEndFrame ? g.nextEndFrame(session, frameEndInfo) : XR_ERROR_FUNCTION_UNSUPPORTED;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrDestroySession(XrSession session) {
    hud::destroy();
    invalidateMovementBindings();
    g_xrOutput.close();

    return g.nextDestroySession ? g.nextDestroySession(session) : XR_SUCCESS;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrSuggestInteractionProfileBindings(
    XrInstance instance, const XrInteractionProfileSuggestedBinding* sb) {
    if (!g.nextSuggest)
        return XR_ERROR_FUNCTION_UNSUPPORTED;

    const XrResult r =
        (g_hudEnabled && sb) ? hud::suggestWithOurs(instance, sb) : g.nextSuggest(instance, sb);
    if (r == XR_SUCCESS && sb && g.nextPathToString) {
        std::lock_guard<std::mutex> lk(g_mtx);
        g_boundMovement.clear();
        for (uint32_t i = 0; i < sb->countSuggestedBindings; ++i) {
            const auto& entry = sb->suggestedBindings[i];
            char buf[XR_MAX_PATH_LENGTH]{};
            uint32_t len = 0;
            if (g.nextPathToString(instance, entry.binding, sizeof(buf), &len, buf) == XR_SUCCESS)
                g_suggestedMovement[entry.action].add(buf);
            else
                g_suggestedMovement[entry.action].other_left = true;
        }
    }

    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL
katwalk_xrAttachSessionActionSets(XrSession session, const XrSessionActionSetsAttachInfo* ai) {
    const XrResult r = (g_hudEnabled && ai)
                           ? hud::attachWithOurs(session, ai)
                           : (g.nextAttachActionSets ? g.nextAttachActionSets(session, ai)
                                                     : XR_ERROR_FUNCTION_UNSUPPORTED);
    if (r == XR_SUCCESS)
        invalidateMovementBindings();
    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrSyncActions(XrSession session,
                                                     const XrActionsSyncInfo* si) {
    if (g_hudEnabled && si)
        return hud::syncWithOurs(session, si);

    return g.nextSyncActions ? g.nextSyncActions(session, si) : XR_ERROR_FUNCTION_UNSUPPORTED;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrGetActionStateVector2f(
    XrSession session, const XrActionStateGetInfo* action_info, XrActionStateVector2f* state) {
    const XrResult result =
        g.nextGetV2f ? g.nextGetV2f(session, action_info, state) : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (result != XR_SUCCESS || !action_info || !state)
        return result;

    if (!state->isActive || movementAxis(session, *action_info, false) != kat::MovementAxis::Vector)
        return result;

    float walk_x = 0;
    float walk_y = 0;
    bool injected = false;
    if (readWalk(walk_x, walk_y)) {
        if (kat::merge_walk_axis(walk_x, state->currentState.x)) {
            injected = true;
        } else
            walk_x = 0;
        if (kat::merge_walk_axis(walk_y, state->currentState.y)) {
            injected = true;
        } else
            walk_y = 0;
    }

    reportInjectedMovement(*action_info, state->changedSinceLastSync, injected,
                           injected ? walk_x : 0, injected ? walk_y : 0);

    return result;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrGetActionStateFloat(
    XrSession session, const XrActionStateGetInfo* action_info, XrActionStateFloat* state) {
    const XrResult result = g.nextGetFloat ? g.nextGetFloat(session, action_info, state)
                                           : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (result != XR_SUCCESS || !action_info || !state || !state->isActive)
        return result;

    const auto axis = movementAxis(session, *action_info, true);
    if (axis != kat::MovementAxis::X && axis != kat::MovementAxis::Y)
        return result;

    float walk_x = 0;
    float walk_y = 0;
    bool injected = false;
    if (readWalk(walk_x, walk_y)) {
        const float value = axis == kat::MovementAxis::X ? walk_x : walk_y;
        injected = kat::merge_walk_axis(value, state->currentState);
    }

    reportInjectedMovement(*action_info, state->changedSinceLastSync, injected,
                           injected && axis == kat::MovementAxis::X ? walk_x : 0,
                           injected && axis == kat::MovementAxis::Y ? walk_y : 0);
    return result;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrDestroyAction(XrAction action) {
    const XrResult r =
        g.nextDestroyAction ? g.nextDestroyAction(action) : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (r == XR_SUCCESS) {
        std::lock_guard<std::mutex> lk(g_mtx);
        g_boundMovement.erase(action);
        g_suggestedMovement.erase(action);
        std::erase_if(g_injected, [&](const auto& entry) { return entry.first.first == action; });
    }

    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrDestroyInstance(XrInstance instance) {
    PFN_xrDestroyInstance n = g.nextDestroyInstance;
    hud::destroyInstance();
    {
        std::lock_guard<std::mutex> lk(g_mtx);
        g_boundMovement.clear();
        g_suggestedMovement.clear();
        g_injected.clear();
    }
    walkInput().close();
    g_xrOutput.close();

    return n ? n(instance) : XR_SUCCESS;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrPollEvent(XrInstance instance, XrEventDataBuffer* ev) {
    XrResult r = g.nextPollEvent ? g.nextPollEvent(instance, ev) : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (r == XR_SUCCESS && ev && ev->type == XR_TYPE_EVENT_DATA_REFERENCE_SPACE_CHANGE_PENDING) {
        requestRecenter();
    }

    if (r == XR_SUCCESS && ev && ev->type == XR_TYPE_EVENT_DATA_INTERACTION_PROFILE_CHANGED)
        invalidateMovementBindings();
    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrGetInstanceProcAddr(XrInstance instance, const char* name,
                                                             PFN_xrVoidFunction* function) {
    if (name && function) {
        enum class HookGate { always, float_supported, destroy_action_supported, hud_enabled };

        struct Hook {
            const char* name;
            PFN_xrVoidFunction function;
            HookGate gate;
        };

        static const Hook hooks[] = {
            {"xrGetActionStateVector2f",
             reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrGetActionStateVector2f),
             HookGate::always},
            {"xrGetActionStateFloat",
             reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrGetActionStateFloat),
             HookGate::float_supported},
            {"xrDestroyAction", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrDestroyAction),
             HookGate::destroy_action_supported},
            {"xrSuggestInteractionProfileBindings",
             reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrSuggestInteractionProfileBindings),
             HookGate::always},
            {"xrDestroyInstance", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrDestroyInstance),
             HookGate::always},
            {"xrPollEvent", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrPollEvent),
             HookGate::always},
            {"xrAttachSessionActionSets",
             reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrAttachSessionActionSets),
             HookGate::always},
            {"xrDestroySession", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrDestroySession),
             HookGate::always},
            {"xrCreateSession", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrCreateSession),
             HookGate::hud_enabled},
            {"xrEndFrame", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrEndFrame),
             HookGate::hud_enabled},
            {"xrSyncActions", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrSyncActions),
             HookGate::hud_enabled},
        };

        for (const auto& hook : hooks) {
            if (std::strcmp(name, hook.name) != 0)
                continue;

            switch (hook.gate) {
            case HookGate::always:
                break;
            case HookGate::float_supported:
                if (!g.nextGetFloat)
                    continue;
                break;
            case HookGate::destroy_action_supported:
                if (!g.nextDestroyAction)
                    continue;
                break;
            case HookGate::hud_enabled:
                if (!g_hudEnabled)
                    continue;
                break;
            }

            *function = hook.function;
            return XR_SUCCESS;
        }
    }

    return g.nextGIPA ? g.nextGIPA(instance, name, function) : XR_ERROR_FUNCTION_UNSUPPORTED;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrCreateApiLayerInstance(
    const XrInstanceCreateInfo* info, const XrApiLayerCreateInfo* layerInfo, XrInstance* instance) {
    XrApiLayerNextInfo* nextInfo = layerInfo->nextInfo;
    if (!nextInfo)
        return XR_ERROR_INITIALIZATION_FAILED;

    XrApiLayerCreateInfo nextLayerInfo = *layerInfo;
    nextLayerInfo.nextInfo = nextInfo->next;
    XrResult r = nextInfo->nextCreateApiLayerInstance(info, &nextLayerInfo, instance);
    if (XR_FAILED(r))
        return r;

    g.nextGIPA = nextInfo->nextGetInstanceProcAddr;
    auto load = [&](const char* name, auto& fn) {
        g.nextGIPA(*instance, name, reinterpret_cast<PFN_xrVoidFunction*>(&fn));
    };
    load("xrGetActionStateVector2f", g.nextGetV2f);
    load("xrGetActionStateFloat", g.nextGetFloat);
    load("xrEnumerateBoundSourcesForAction", g.nextBoundSources);
    load("xrDestroyAction", g.nextDestroyAction);
    load("xrSuggestInteractionProfileBindings", g.nextSuggest);
    load("xrPathToString", g.nextPathToString);
    load("xrStringToPath", g.nextStringToPath);
    load("xrDestroyInstance", g.nextDestroyInstance);
    load("xrPollEvent", g.nextPollEvent);
    load("xrCreateSession", g.nextCreateSession);
    load("xrDestroySession", g.nextDestroySession);
    load("xrEndFrame", g.nextEndFrame);
    load("xrCreateReferenceSpace", g.nextCreateRefSpace);
    load("xrDestroySpace", g.nextDestroySpace);
    load("xrEnumerateSwapchainFormats", g.nextEnumFormats);
    load("xrCreateSwapchain", g.nextCreateSwapchain);
    load("xrDestroySwapchain", g.nextDestroySwapchain);
    load("xrEnumerateSwapchainImages", g.nextEnumSwImages);
    load("xrAcquireSwapchainImage", g.nextAcquireImage);
    load("xrWaitSwapchainImage", g.nextWaitImage);
    load("xrReleaseSwapchainImage", g.nextReleaseImage);
    load("xrCreateActionSet", g.nextCreateActionSet);
    load("xrDestroyActionSet", g.nextDestroyActionSet);
    load("xrCreateAction", g.nextCreateAction);
    load("xrAttachSessionActionSets", g.nextAttachActionSets);
    load("xrSyncActions", g.nextSyncActions);
    load("xrCreateActionSpace", g.nextCreateActionSpace);
    load("xrLocateSpace", g.nextLocateSpace);
    load("xrGetActionStateBoolean", g.nextGetBool);

    g.rightHand = XR_NULL_PATH;
    g.leftHand = XR_NULL_PATH;
    if (g.nextStringToPath) {
        if (XR_FAILED(g.nextStringToPath(*instance, "/user/hand/right", &g.rightHand)))
            g.rightHand = XR_NULL_PATH;
        if (XR_FAILED(g.nextStringToPath(*instance, "/user/hand/left", &g.leftHand)))
            g.leftHand = XR_NULL_PATH;
    }

    g.instance = *instance;
    g_hudEnabled = (std::getenv("KATWALK_NO_HUD") == nullptr);
    layer_log(std::string("layer attached v") + KATWALK_VERSION +
              (g_hudEnabled ? " (locomotion + wrist HUD)"
                            : " (locomotion only, HUD off via KATWALK_NO_HUD)"));
    return XR_SUCCESS;
}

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
