#define XR_NO_PROTOTYPES
#include "openxr_loader_negotiation.h"
#include "movement_input.hpp"
#include "movement_binding.hpp"
#include "pose_record.hpp"
#include "pose_tracking.hpp"
#include "hud_swapchain.hpp"

#include <algorithm>
#include <cstring>
#include <cstdlib>
#include <list>
#include <memory>
#include <mutex>
#include <new>

namespace {
constexpr char layer_name[] = "XR_APILAYER_KATWALK_loader_candidate";
constexpr XrVersion minimum_api = XR_MAKE_VERSION(1, 0, 0);

struct InstanceDispatch {
    XrInstance instance = XR_NULL_HANDLE;
    PFN_xrGetInstanceProcAddr next_lookup = nullptr;
    bool destroying = false;
};

std::mutex dispatch_mutex;
std::list<InstanceDispatch> instances;

struct SessionDispatch {
    XrSession handle = XR_NULL_HANDLE;
    XrInstance instance = XR_NULL_HANDLE;
    PFN_xrGetInstanceProcAddr lookup = nullptr;
    std::mutex input_mutex;
    movement::InputReader input;
    std::optional<movement::Axes> snapshot;
    std::mutex frame_mutex;
    tracking::Spaces spaces;
    uint32_t pending_recenter = 0;
    std::vector<XrTime> recenter_times;
    bool pose_allowed = true;

    struct FrameTicket {
        XrTime time;
        bool render;
    };

    std::optional<FrameTicket> waited_frame;
    std::optional<FrameTicket> begun_frame;
    XrSystemId system = XR_NULL_SYSTEM_ID;
    std::unique_ptr<hud::Swapchain> hud;
    bool destroying = false; // protected by dispatch_mutex
};

std::list<std::shared_ptr<SessionDispatch>> sessions;

std::mutex pose_mutex;
XrSession pose_owner = XR_NULL_HANDLE;
XrInstance pose_owner_instance = XR_NULL_HANDLE;

tracking::Publisher& publisher() {
#ifdef KATWALK_TEST_IO
    const char* directory = std::getenv("KATWALK_CANDIDATE_TEST_DIRECTORY");
    static tracking::Publisher output(directory ? directory : "");
#else
    static tracking::Publisher output("/tmp/katwalk");
#endif
    return output;
}

std::string hud_path() {
#ifdef KATWALK_TEST_IO
    const char* directory = std::getenv("KATWALK_CANDIDATE_TEST_DIRECTORY");
    return directory ? std::string(directory) + "/hud" : "";
#else
    return "/tmp/katwalk/hud";
#endif
}

void publish_pose(SessionDispatch& session, const std::optional<tracking::Matrix>& head,
                  bool frame_succeeded) {
    std::lock_guard lock(pose_mutex);
    if (pose_owner == XR_NULL_HANDLE && frame_succeeded) {
        pose_owner = session.handle;
        pose_owner_instance = session.instance;
    }
    if (pose_owner != session.handle)
        return;
    try {
        auto& output = publisher();
        while (session.pending_recenter) {
            output.recentered();
            --session.pending_recenter;
        }
        (void)output.publish(head);
    } catch (const std::bad_alloc&) {
        // Pose publication is optional; the game must continue.
    }
}

void retire_pose(XrSession session, XrInstance instance) {
    std::lock_guard lock(pose_mutex);
    if (pose_owner == XR_NULL_HANDLE ||
        (session != XR_NULL_HANDLE ? pose_owner != session : pose_owner_instance != instance))
        return;
    try {
        (void)publisher().publish(std::nullopt);
    } catch (const std::bad_alloc&) {
        // The optional IPC sink may not be available.
    }
    pose_owner = XR_NULL_HANDLE;
    pose_owner_instance = XR_NULL_HANDLE;
}

auto find_session(XrSession handle) {
    return std::find_if(sessions.begin(), sessions.end(),
                        [handle](const auto& entry) { return entry->handle == handle; });
}

std::shared_ptr<SessionDispatch> session_route(XrSession handle) {
    std::lock_guard lock(dispatch_mutex);
    const auto entry = find_session(handle);
    return entry == sessions.end() || (*entry)->destroying ? nullptr : *entry;
}

template <class Function>
XrResult resolve(XrInstance instance, PFN_xrGetInstanceProcAddr lookup, const char* name,
                 Function& function) {
    PFN_xrVoidFunction address = nullptr;
    const auto result = lookup(instance, name, &address);
    if (XR_FAILED(result))
        return result;
    if (!address)
        return XR_ERROR_RUNTIME_FAILURE;
    function = reinterpret_cast<Function>(address);
    return XR_SUCCESS;
}

template <class Function>
XrResult resolve(const SessionDispatch& session, const char* name, Function& function) {
    return resolve(session.instance, session.lookup, name, function);
}

void initialize_hud(SessionDispatch& session, const XrSessionCreateInfo* info) {
    if (!info || info->type != XR_TYPE_SESSION_CREATE_INFO)
        return;
    session.system = info->systemId;
    auto upload = hud::vulkan_upload(info);
    if (!upload)
        return;
    hud::SwapchainApi api{};
    if (XR_FAILED(resolve(session, "xrEnumerateSwapchainFormats", api.formats)) ||
        XR_FAILED(resolve(session, "xrCreateSwapchain", api.create)) ||
        XR_FAILED(resolve(session, "xrDestroySwapchain", api.destroy)) ||
        XR_FAILED(resolve(session, "xrEnumerateSwapchainImages", api.images)) ||
        XR_FAILED(resolve(session, "xrAcquireSwapchainImage", api.acquire)) ||
        XR_FAILED(resolve(session, "xrWaitSwapchainImage", api.wait)) ||
        XR_FAILED(resolve(session, "xrReleaseSwapchainImage", api.release)))
        return;
    session.hud = std::make_unique<hud::Swapchain>(session.handle, api, std::move(upload));
}

template <class T>
bool valid_header(const T* info, XrLoaderInterfaceStructs type, uint32_t version) {
    return info && info->structType == type && info->structVersion == version &&
           info->structSize == sizeof(T);
}

// Callers hold dispatch_mutex when accessing the registry.
auto find_instance(XrInstance instance) {
    return std::find_if(
        instances.begin(), instances.end(),
        [instance](const InstanceDispatch& entry) { return entry.instance == instance; });
}

XrResult XRAPI_CALL lookup(XrInstance, const char*, PFN_xrVoidFunction*);
XrResult XRAPI_CALL destroy(XrInstance);

XrResult XRAPI_CALL create_session(XrInstance instance, const XrSessionCreateInfo* info,
                                   XrSession* handle) {
    PFN_xrGetInstanceProcAddr downstream;
    {
        std::lock_guard lock(dispatch_mutex);
        const auto entry = find_instance(instance);
        if (entry == instances.end() || entry->destroying)
            return XR_ERROR_HANDLE_INVALID;
        downstream = entry->next_lookup;
    }
    PFN_xrCreateSession next = nullptr;
    const auto resolved = resolve(instance, downstream, "xrCreateSession", next);
    if (XR_FAILED(resolved))
        return resolved;
    if (next == create_session)
        return XR_ERROR_RUNTIME_FAILURE;
    std::list<std::shared_ptr<SessionDispatch>> pending;
    try {
        pending.push_back(std::make_shared<SessionDispatch>());
    } catch (const std::bad_alloc&) {
        return XR_ERROR_OUT_OF_MEMORY;
    }
    const auto result = next(instance, info, handle);
    if (XR_FAILED(result))
        return result;
    if (!handle || *handle == XR_NULL_HANDLE)
        return XR_ERROR_RUNTIME_FAILURE;
    auto& state = *pending.front();
    state.instance = instance;
    state.lookup = downstream;
    state.handle = *handle;
    try {
        initialize_hud(state, info);
    } catch (const std::bad_alloc&) {
        // Session creation must succeed even if optional HUD allocation fails.
    }
    std::lock_guard lock(dispatch_mutex);
    if (find_session(*handle) != sessions.end())
        return XR_ERROR_RUNTIME_FAILURE;
    sessions.splice(sessions.end(), pending);
    return result;
}

XrResult XRAPI_CALL destroy_session(XrSession handle) {
    std::shared_ptr<SessionDispatch> state;
    {
        std::lock_guard lock(dispatch_mutex);
        const auto entry = find_session(handle);
        if (entry == sessions.end() || (*entry)->destroying)
            return XR_ERROR_HANDLE_INVALID;
        state = *entry;
        state->destroying = true;
    }
    PFN_xrDestroySession next = nullptr;
    auto result = resolve(*state, "xrDestroySession", next);
    if (XR_SUCCEEDED(result) && next != destroy_session) {
        if (state->hud)
            state->hud->shutdown();
        result = next(handle);
    } else if (XR_SUCCEEDED(result)) {
        result = XR_ERROR_RUNTIME_FAILURE;
    }
    if (XR_SUCCEEDED(result))
        retire_pose(handle, XR_NULL_HANDLE);
    {
        std::lock_guard lock(dispatch_mutex);
        const auto entry = find_session(handle);
        if (entry != sessions.end() && *entry == state) {
            if (XR_SUCCEEDED(result))
                sessions.erase(entry);
            else
                state->destroying = false;
        }
    }
    return result;
}

XrResult XRAPI_CALL wait_frame(XrSession handle, const XrFrameWaitInfo* info, XrFrameState* frame) {
    const auto state = session_route(handle);
    if (!state)
        return XR_ERROR_HANDLE_INVALID;
    PFN_xrWaitFrame next = nullptr;
    const auto resolved = resolve(*state, "xrWaitFrame", next);
    const auto result = XR_FAILED(resolved)  ? resolved
                        : next == wait_frame ? XR_ERROR_RUNTIME_FAILURE
                                             : next(handle, info, frame);
    std::lock_guard lock(state->frame_mutex);
    state->waited_frame.reset();
    std::optional<tracking::Matrix> head;
    if (result == XR_SUCCESS && frame && frame->type == XR_TYPE_FRAME_STATE &&
        state->pose_allowed) {
        state->waited_frame = SessionDispatch::FrameTicket{frame->predictedDisplayTime,
                                                           frame->shouldRender == XR_TRUE};
        const auto past = std::remove_if(state->recenter_times.begin(), state->recenter_times.end(),
                                         [&](XrTime time) {
                                             if (time > frame->predictedDisplayTime)
                                                 return false;
                                             ++state->pending_recenter;
                                             return true;
                                         });
        state->recenter_times.erase(past, state->recenter_times.end());
        PFN_xrCreateReferenceSpace create_space = nullptr;
        PFN_xrDestroySpace destroy_space = nullptr;
        PFN_xrLocateSpace locate_space = nullptr;
        if (XR_SUCCEEDED(resolve(*state, "xrCreateReferenceSpace", create_space)) &&
            XR_SUCCEEDED(resolve(*state, "xrDestroySpace", destroy_space)) &&
            XR_SUCCEEDED(resolve(*state, "xrLocateSpace", locate_space)) &&
            state->spaces.initialize(handle, create_space, destroy_space,
                                     XR_REFERENCE_SPACE_TYPE_LOCAL))
            head = state->spaces.locate(frame->predictedDisplayTime, locate_space);
    }
    publish_pose(*state, head, result == XR_SUCCESS && state->pose_allowed);
    return result;
}

XrResult XRAPI_CALL begin_frame(XrSession handle, const XrFrameBeginInfo* info) {
    const auto state = session_route(handle);
    if (!state)
        return XR_ERROR_HANDLE_INVALID;
    PFN_xrBeginFrame next = nullptr;
    const auto resolved = resolve(*state, "xrBeginFrame", next);
    if (XR_FAILED(resolved))
        return resolved;
    if (next == begin_frame)
        return XR_ERROR_RUNTIME_FAILURE;
    // The next xrWaitFrame may finish concurrently; preserve the ticket that
    // belongs to this begin rather than the next frame's prediction.
    std::lock_guard lock(state->frame_mutex);
    const auto result = next(handle, info);
    if (result == XR_SUCCESS || result == XR_FRAME_DISCARDED) {
        state->begun_frame = state->waited_frame;
        state->waited_frame.reset();
    }
    return result;
}

XrResult XRAPI_CALL end_frame(XrSession handle, const XrFrameEndInfo* info) {
    const auto state = session_route(handle);
    if (!state)
        return XR_ERROR_HANDLE_INVALID;
    PFN_xrEndFrame next = nullptr;
    const auto resolved = resolve(*state, "xrEndFrame", next);
    if (XR_FAILED(resolved))
        return resolved;
    if (next == end_frame)
        return XR_ERROR_RUNTIME_FAILURE;

    std::optional<SessionDispatch::FrameTicket> ticket;
    XrSpace view = XR_NULL_HANDLE;
    {
        std::lock_guard lock(state->frame_mutex);
        ticket = state->begun_frame;
        state->begun_frame.reset();
        view = state->spaces.view();
    }
    if (!state->hud || !ticket || !ticket->render || !info ||
        info->type != XR_TYPE_FRAME_END_INFO || ticket->time != info->displayTime ||
        !info->layerCount || !info->layers || view == XR_NULL_HANDLE)
        return next(handle, info);
    PFN_xrGetSystemProperties get_properties = nullptr;
    XrSystemProperties properties{};
    properties.type = XR_TYPE_SYSTEM_PROPERTIES;
    if (XR_FAILED(resolve(*state, "xrGetSystemProperties", get_properties)) ||
        get_properties(state->instance, state->system, &properties) != XR_SUCCESS ||
        info->layerCount >= properties.graphicsProperties.maxLayerCount)
        return next(handle, info);

    std::vector<const XrCompositionLayerBaseHeader*> layers;
    std::optional<XrCompositionLayerQuad> quad;
    try {
        // Allocate the layer list before any acquire/upload side effects.
        layers.reserve(size_t(info->layerCount) + 1);
        layers.insert(layers.end(), info->layers, info->layers + info->layerCount);
        quad = state->hud->prepare(view, hud::read_record(hud_path()));
    } catch (const std::bad_alloc&) {
        // Optional HUD resources must not prevent forwarding the game frame.
    }
    if (quad) {
        layers.push_back(reinterpret_cast<const XrCompositionLayerBaseHeader*>(&*quad));
        auto forwarded = *info;
        forwarded.layerCount = static_cast<uint32_t>(layers.size());
        forwarded.layers = layers.data();
        return next(handle, &forwarded);
    }
    return next(handle, info);
}

XrResult XRAPI_CALL poll_event(XrInstance instance, XrEventDataBuffer* event) {
    PFN_xrGetInstanceProcAddr downstream;
    {
        std::lock_guard lock(dispatch_mutex);
        const auto entry = find_instance(instance);
        if (entry == instances.end() || entry->destroying)
            return XR_ERROR_HANDLE_INVALID;
        downstream = entry->next_lookup;
    }
    PFN_xrPollEvent next = nullptr;
    const auto resolved = resolve(instance, downstream, "xrPollEvent", next);
    if (XR_FAILED(resolved))
        return resolved;
    if (next == poll_event)
        return XR_ERROR_RUNTIME_FAILURE;
    const auto result = next(instance, event);
    if (result != XR_SUCCESS || !event)
        return result;
    if (event->type == XR_TYPE_EVENT_DATA_REFERENCE_SPACE_CHANGE_PENDING) {
        const auto* change = reinterpret_cast<const XrEventDataReferenceSpaceChangePending*>(event);
        if (change->referenceSpaceType == XR_REFERENCE_SPACE_TYPE_LOCAL) {
            const auto state = session_route(change->session);
            if (state && state->instance == instance) {
                std::lock_guard lock(state->frame_mutex);
                try {
                    state->recenter_times.push_back(change->changeTime);
                } catch (const std::bad_alloc&) {
                    // Preserve the event for the application even if local
                    // recenter bookkeeping could not be allocated.
                }
            }
        }
    } else if (event->type == XR_TYPE_EVENT_DATA_SESSION_STATE_CHANGED) {
        const auto* change = reinterpret_cast<const XrEventDataSessionStateChanged*>(event);
        const auto state = session_route(change->session);
        if (state && state->instance == instance) {
            std::lock_guard lock(state->frame_mutex);
            if (change->state == XR_SESSION_STATE_STOPPING ||
                change->state == XR_SESSION_STATE_IDLE ||
                change->state == XR_SESSION_STATE_EXITING ||
                change->state == XR_SESSION_STATE_LOSS_PENDING) {
                state->pose_allowed = false;
                state->waited_frame.reset();
                state->begun_frame.reset();
                retire_pose(change->session, XR_NULL_HANDLE);
            } else if (change->state == XR_SESSION_STATE_READY ||
                       change->state == XR_SESSION_STATE_SYNCHRONIZED ||
                       change->state == XR_SESSION_STATE_VISIBLE ||
                       change->state == XR_SESSION_STATE_FOCUSED) {
                state->pose_allowed = true;
            }
        }
    } else if (event->type == XR_TYPE_EVENT_DATA_INSTANCE_LOSS_PENDING) {
        retire_pose(XR_NULL_HANDLE, instance);
    }
    return result;
}

XrResult XRAPI_CALL sync_actions(XrSession handle, const XrActionsSyncInfo* info) {
    const auto state = session_route(handle);
    if (!state)
        return XR_ERROR_HANDLE_INVALID;
    PFN_xrSyncActions next = nullptr;
    const auto resolved = resolve(*state, "xrSyncActions", next);
    const auto result = XR_FAILED(resolved)    ? resolved
                        : next == sync_actions ? XR_ERROR_RUNTIME_FAILURE
                                               : next(handle, info);
    std::lock_guard lock(state->input_mutex);
    state->snapshot.reset();
    if (result == XR_SUCCESS) {
        try {
            state->snapshot = state->input.sample(movement::input_paths(), movement::Clock::now());
        } catch (const std::bad_alloc&) {
            state->input.reset();
        }
    } else {
        state->input.reset();
    }
    return result;
}

std::optional<movement::Axes> current_input(SessionDispatch& session) {
    std::lock_guard lock(session.input_mutex);
    // Stop injecting even if the application fails to sync again.
    return session.input.fresh(movement::Clock::now()) ? session.snapshot : std::nullopt;
}

movement::Axis binding(const SessionDispatch& session, const XrActionStateGetInfo& info) {
    PFN_xrEnumerateBoundSourcesForAction enumerate = nullptr;
    PFN_xrPathToString stringify = nullptr;
    if (XR_FAILED(resolve(session, "xrEnumerateBoundSourcesForAction", enumerate)) ||
        XR_FAILED(resolve(session, "xrPathToString", stringify)))
        return movement::Axis::none;
    return movement::resolve_binding(session.instance, session.handle, info, enumerate, stringify);
}

XrResult XRAPI_CALL state_vector(XrSession handle, const XrActionStateGetInfo* info,
                                 XrActionStateVector2f* state) {
    const auto session = session_route(handle);
    if (!session)
        return XR_ERROR_HANDLE_INVALID;
    PFN_xrGetActionStateVector2f next = nullptr;
    const auto resolved = resolve(*session, "xrGetActionStateVector2f", next);
    if (XR_FAILED(resolved))
        return resolved;
    if (next == state_vector)
        return XR_ERROR_RUNTIME_FAILURE;
    const auto result = next(handle, info, state);
    if (result == XR_SUCCESS && info && info->type == XR_TYPE_ACTION_STATE_GET_INFO && state &&
        state->type == XR_TYPE_ACTION_STATE_VECTOR2F && state->isActive == XR_TRUE) {
        const auto input = current_input(*session);
        if (input && binding(*session, *info) == movement::Axis::vector) {
            state->currentState.x = movement::stronger(state->currentState.x, input->x);
            state->currentState.y = movement::stronger(state->currentState.y, input->y);
        }
    }
    return result;
}

XrResult XRAPI_CALL state_float(XrSession handle, const XrActionStateGetInfo* info,
                                XrActionStateFloat* state) {
    const auto session = session_route(handle);
    if (!session)
        return XR_ERROR_HANDLE_INVALID;
    PFN_xrGetActionStateFloat next = nullptr;
    const auto resolved = resolve(*session, "xrGetActionStateFloat", next);
    if (XR_FAILED(resolved))
        return resolved;
    if (next == state_float)
        return XR_ERROR_RUNTIME_FAILURE;
    const auto result = next(handle, info, state);
    if (result == XR_SUCCESS && info && info->type == XR_TYPE_ACTION_STATE_GET_INFO && state &&
        state->type == XR_TYPE_ACTION_STATE_FLOAT && state->isActive == XR_TRUE) {
        const auto input = current_input(*session);
        if (input) {
            const auto axis = binding(*session, *info);
            if (axis == movement::Axis::x)
                state->currentState = movement::stronger(state->currentState, input->x);
            else if (axis == movement::Axis::y)
                state->currentState = movement::stronger(state->currentState, input->y);
        }
    }
    return result;
}

XrResult XRAPI_CALL create(const XrInstanceCreateInfo* info, const XrApiLayerCreateInfo* layer_info,
                           XrInstance* instance) {
    if (!info || !instance || info->type != XR_TYPE_INSTANCE_CREATE_INFO)
        return XR_ERROR_VALIDATION_FAILURE;

    if (!valid_header(layer_info, XR_LOADER_INTERFACE_STRUCT_API_LAYER_CREATE_INFO,
                      XR_API_LAYER_CREATE_INFO_STRUCT_VERSION))
        return XR_ERROR_INITIALIZATION_FAILED;

    const auto* link = layer_info->nextInfo;
    if (!valid_header(link, XR_LOADER_INTERFACE_STRUCT_API_LAYER_NEXT_INFO,
                      XR_API_LAYER_NEXT_INFO_STRUCT_VERSION) ||
        std::strncmp(link->layerName, layer_name, sizeof(link->layerName)) != 0 ||
        !link->nextGetInstanceProcAddr || !link->nextCreateApiLayerInstance ||
        link->nextGetInstanceProcAddr == lookup || link->nextCreateApiLayerInstance == create ||
        link->next == link)
        return XR_ERROR_INITIALIZATION_FAILED;

    // Allocate registry storage before creating the downstream object.
    std::list<InstanceDispatch> pending;
    try {
        pending.push_back({XR_NULL_HANDLE, link->nextGetInstanceProcAddr, false});
    } catch (const std::bad_alloc&) {
        return XR_ERROR_OUT_OF_MEMORY;
    }

    auto forwarded = *layer_info;
    forwarded.nextInfo = link->next;
    const auto result = link->nextCreateApiLayerInstance(info, &forwarded, instance);
    if (XR_FAILED(result))
        return result;

    if (*instance == XR_NULL_HANDLE)
        return XR_ERROR_RUNTIME_FAILURE;

    pending.front().instance = *instance;
    {
        std::lock_guard lock(dispatch_mutex);
        if (find_instance(*instance) != instances.end())
            return XR_ERROR_RUNTIME_FAILURE; // A broken downstream returned a live handle twice.
        instances.splice(instances.end(), pending);
    }
    return result;
}

XrResult XRAPI_CALL lookup(XrInstance instance, const char* name, PFN_xrVoidFunction* function) {
    if (!function)
        return XR_ERROR_VALIDATION_FAILURE;
    *function = nullptr;
    if (!name || !*name)
        return XR_ERROR_VALIDATION_FAILURE;

    PFN_xrGetInstanceProcAddr downstream;
    {
        std::lock_guard lock(dispatch_mutex);
        const auto entry = find_instance(instance);
        if (entry == instances.end() || entry->destroying)
            return XR_ERROR_HANDLE_INVALID;
        downstream = entry->next_lookup;
    }

    if (std::strcmp(name, "xrGetInstanceProcAddr") == 0) {
        *function = reinterpret_cast<PFN_xrVoidFunction>(lookup);
        return XR_SUCCESS;
    }
    if (std::strcmp(name, "xrDestroyInstance") == 0) {
        *function = reinterpret_cast<PFN_xrVoidFunction>(destroy);
        return XR_SUCCESS;
    }

    const auto result = downstream(instance, name, function);
    if (XR_FAILED(result))
        *function = nullptr;
    else if (!*function)
        return XR_ERROR_RUNTIME_FAILURE;
    else if (std::strcmp(name, "xrCreateSession") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(create_session);
    else if (std::strcmp(name, "xrDestroySession") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(destroy_session);
    else if (std::strcmp(name, "xrSyncActions") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(sync_actions);
    else if (std::strcmp(name, "xrGetActionStateVector2f") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(state_vector);
    else if (std::strcmp(name, "xrGetActionStateFloat") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(state_float);
    else if (std::strcmp(name, "xrWaitFrame") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(wait_frame);
    else if (std::strcmp(name, "xrBeginFrame") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(begin_frame);
    else if (std::strcmp(name, "xrEndFrame") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(end_frame);
    else if (std::strcmp(name, "xrPollEvent") == 0)
        *function = reinterpret_cast<PFN_xrVoidFunction>(poll_event);
    return result;
}

XrResult XRAPI_CALL destroy(XrInstance instance) {
    PFN_xrGetInstanceProcAddr downstream;
    {
        std::lock_guard lock(dispatch_mutex);
        const auto entry = find_instance(instance);
        if (entry == instances.end() || entry->destroying)
            return XR_ERROR_HANDLE_INVALID;
        entry->destroying = true;
        downstream = entry->next_lookup;
    }

    PFN_xrVoidFunction function = nullptr;
    auto result = downstream(instance, "xrDestroyInstance", &function);
    if (XR_SUCCEEDED(result)) {
        const auto next_destroy = reinterpret_cast<PFN_xrDestroyInstance>(function);
        if (next_destroy && next_destroy != destroy) {
            // Instance destruction implicitly destroys session children.
            // Retire our GPU resources before calling down; do not hold the
            // registry mutex across any downstream or graphics calls.
            while (true) {
                std::unique_ptr<hud::Swapchain> overlay;
                {
                    std::lock_guard lock(dispatch_mutex);
                    for (const auto& session : sessions) {
                        if (session->instance == instance && session->hud) {
                            overlay = std::move(session->hud);
                            break;
                        }
                    }
                }
                if (!overlay)
                    break;
                overlay->shutdown();
            }
            result = next_destroy(instance);
        } else {
            result = XR_ERROR_RUNTIME_FAILURE;
        }
    }
    if (XR_SUCCEEDED(result))
        retire_pose(XR_NULL_HANDLE, instance);

    // Never hold the registry lock across a downstream callback.
    {
        std::lock_guard lock(dispatch_mutex);
        const auto entry = find_instance(instance);
        if (XR_SUCCEEDED(result)) {
            sessions.remove_if(
                [instance](const auto& session) { return session->instance == instance; });
            instances.erase(entry);
        } else
            entry->destroying = false;
    }
    return result;
}
} // namespace

extern "C" __attribute__((visibility("default"))) XRAPI_ATTR XrResult XRAPI_CALL
xrNegotiateLoaderApiLayerInterface(const XrNegotiateLoaderInfo* loader, const char* name,
                                   XrNegotiateApiLayerRequest* request) {
    if (!name || std::strcmp(name, layer_name) != 0 ||
        !valid_header(loader, XR_LOADER_INTERFACE_STRUCT_LOADER_INFO,
                      XR_LOADER_INFO_STRUCT_VERSION) ||
        !valid_header(request, XR_LOADER_INTERFACE_STRUCT_API_LAYER_REQUEST,
                      XR_API_LAYER_INFO_STRUCT_VERSION))
        return XR_ERROR_INITIALIZATION_FAILED;

    constexpr auto interface = XR_CURRENT_LOADER_API_LAYER_VERSION;
    const auto api = std::min(loader->maxApiVersion, XrVersion{XR_CURRENT_API_VERSION});
    if (loader->minInterfaceVersion > interface || loader->maxInterfaceVersion < interface ||
        api < minimum_api || api < loader->minApiVersion)
        return XR_ERROR_INITIALIZATION_FAILED;

    request->layerInterfaceVersion = interface;
    request->layerApiVersion = api;
    request->getInstanceProcAddr = lookup;
    request->createApiLayerInstance = create;
    return XR_SUCCESS;
}
