#pragma once

using namespace katwalk_log;

kat::WalkInput& walkInput() {
    static kat::WalkInput reader(kat::vr_input_paths());

    return reader;
}

bool readWalk(float& x, float& y) {
    return walkInput().read(x, y);
}

struct Dispatch {
    PFN_xrGetInstanceProcAddr nextGIPA = nullptr;
    PFN_xrGetActionStateVector2f nextGetV2f = nullptr;
    PFN_xrGetActionStateFloat nextGetFloat = nullptr;
    PFN_xrEnumerateBoundSourcesForAction nextBoundSources = nullptr;
    PFN_xrDestroyAction nextDestroyAction = nullptr;
    PFN_xrSuggestInteractionProfileBindings nextSuggest = nullptr;
    PFN_xrPathToString nextPathToString = nullptr;
    PFN_xrStringToPath nextStringToPath = nullptr;
    PFN_xrDestroyInstance nextDestroyInstance = nullptr;
    PFN_xrPollEvent nextPollEvent = nullptr;
    PFN_xrCreateSession nextCreateSession = nullptr;
    PFN_xrDestroySession nextDestroySession = nullptr;
    PFN_xrEndFrame nextEndFrame = nullptr;
    PFN_xrCreateReferenceSpace nextCreateRefSpace = nullptr;
    PFN_xrDestroySpace nextDestroySpace = nullptr;
    PFN_xrEnumerateSwapchainFormats nextEnumFormats = nullptr;
    PFN_xrCreateSwapchain nextCreateSwapchain = nullptr;
    PFN_xrDestroySwapchain nextDestroySwapchain = nullptr;
    PFN_xrEnumerateSwapchainImages nextEnumSwImages = nullptr;
    PFN_xrAcquireSwapchainImage nextAcquireImage = nullptr;
    PFN_xrWaitSwapchainImage nextWaitImage = nullptr;
    PFN_xrReleaseSwapchainImage nextReleaseImage = nullptr;
    PFN_xrCreateActionSet nextCreateActionSet = nullptr;
    PFN_xrDestroyActionSet nextDestroyActionSet = nullptr;
    PFN_xrCreateAction nextCreateAction = nullptr;
    PFN_xrAttachSessionActionSets nextAttachActionSets = nullptr;
    PFN_xrSyncActions nextSyncActions = nullptr;
    PFN_xrCreateActionSpace nextCreateActionSpace = nullptr;
    PFN_xrLocateSpace nextLocateSpace = nullptr;
    PFN_xrGetActionStateBoolean nextGetBool = nullptr;
    XrInstance instance = XR_NULL_HANDLE;
    XrPath rightHand = XR_NULL_PATH;
    XrPath leftHand = XR_NULL_PATH;
};

Dispatch g;
std::mutex g_mtx;
// The presence of KATWALK_NO_HUD disables HUD rendering; read at instance creation.
bool g_hudEnabled = false;
std::map<XrAction, kat::MovementBinding> g_boundMovement;
std::map<XrAction, kat::MovementBinding> g_suggestedMovement;
struct InjectedValue {
    bool active = false;
    float x = 0;
    float y = 0;
};
std::map<std::pair<XrAction, XrPath>, InjectedValue> g_injected;
kat::OutputStatusWriter g_xrOutput("openxr");

void invalidateMovementBindings() {
    std::lock_guard<std::mutex> lk(g_mtx);
    g_boundMovement.clear();
}

// A failed enumeration is distinct from an unsupported one: only the latter
// permits using accepted binding suggestions as a compatibility fallback.
enum class BindingResolution { resolved, unsupported, failed };

BindingResolution resolveBoundMovement(XrSession session, XrAction action,
                                       kat::MovementBinding& binding) {
    if (!g.nextBoundSources || !g.nextPathToString)
        return BindingResolution::unsupported;

    XrBoundSourcesForActionEnumerateInfo info{XR_TYPE_BOUND_SOURCES_FOR_ACTION_ENUMERATE_INFO};
    info.action = action;
    uint32_t count = 0;
    const auto result = g.nextBoundSources(session, &info, 0, &count, nullptr);
    if (result == XR_ERROR_FUNCTION_UNSUPPORTED)
        return BindingResolution::unsupported;

    if (result != XR_SUCCESS)
        return BindingResolution::failed;

    if (count == 0)
        return BindingResolution::failed;

    std::vector<XrPath> paths(count);

    if (g.nextBoundSources(session, &info, count, &count, paths.data()) != XR_SUCCESS ||
        count > paths.size())
        return BindingResolution::failed;

    paths.resize(count);
    for (auto path : paths) {
        char path_text[XR_MAX_PATH_LENGTH]{};
        uint32_t length = 0;
        if (g.nextPathToString(g.instance, path, sizeof(path_text), &length, path_text) ==
            XR_SUCCESS)
            binding.add(path_text);
        else
            binding.other_left = true;
    }

    return BindingResolution::resolved;
}

kat::MovementAxis movementAxis(XrSession session, const XrActionStateGetInfo& gi, bool scalar) {
    if (g.leftHand == XR_NULL_PATH ||
        (gi.subactionPath != XR_NULL_PATH && gi.subactionPath != g.leftHand))
        return kat::MovementAxis::None;

    std::lock_guard<std::mutex> lock(g_mtx);
    auto found = g_boundMovement.find(gi.action);
    if (found == g_boundMovement.end()) {
        kat::MovementBinding binding;
        const auto resolution = resolveBoundMovement(session, gi.action, binding);
        if (resolution == BindingResolution::failed)
            return kat::MovementAxis::None;

        if (resolution == BindingResolution::unsupported) {
            const auto accepted = g_suggestedMovement.find(gi.action);
            if (accepted != g_suggestedMovement.end())
                binding = accepted->second;
        }

        found = g_boundMovement.emplace(gi.action, binding).first;
    }

    return found->second.axis(gi.subactionPath != XR_NULL_PATH && gi.subactionPath == g.leftHand,
                              gi.subactionPath == XR_NULL_PATH, scalar);
}

void reportInjectedMovement(const XrActionStateGetInfo& action_info, XrBool32& changed,
                            bool injected, float x, float y) {
    {
        std::lock_guard<std::mutex> lk(g_mtx);
        auto& previous = g_injected[{action_info.action, action_info.subactionPath}];
        const bool was_injected = previous.active;
        const bool differs = kat::injected_state_changed(was_injected, previous.x, previous.y,
                                                         injected, x, y);
        previous = {injected, injected ? x : 0.f, injected ? y : 0.f};
        if (injected || was_injected)
            changed = differs ? XR_TRUE : XR_FALSE;
    }
    g_xrOutput.report(kat::OutputReady, x, y);
}

// Forward runtime reference-space changes to the daemon to realign locomotion.
std::atomic<uint32_t> g_recenterSeq{0}; // bumped on runtime recenter; published via katwalk/poses

void requestRecenter() {
    if (!kat::safety::ensure_owned_directory("/tmp/katwalk")) {
        layer_log("recenter request: shared runtime directory is not owned by this user");
        return;
    }
    kat::safety::UniqueFd fd(::open("/tmp/katwalk/recenter",
                                    O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC | O_NOFOLLOW, 0644));
    if (!fd) {
        layer_log("recenter request failed to open command file");
        return;
    }

    ssize_t written;
    do {
        written = ::write(fd.get(), "1", 1);
    } while (written < 0 && errno == EINTR);
    if (written != 1) {
        layer_log("recenter request failed to write command file");
        return;
    }

    g_recenterSeq.fetch_add(1, std::memory_order_relaxed);
    layer_log("recenter requested (OpenXR reference space changed)");
}

