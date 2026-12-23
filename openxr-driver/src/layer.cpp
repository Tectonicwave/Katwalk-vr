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

// Diagnostics
std::mutex g_logmtx;

kat::safety::UniqueFile openLogFile(const char* path) {
    kat::safety::UniqueFd fd(
        ::open(path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC | O_NOFOLLOW, 0644));
    if (!fd)
        return {};
    FILE* file = ::fdopen(fd.get(), "a");
    if (!file)
        return {};
    (void)fd.release();

    return kat::safety::UniqueFile(file);
}

void layer_log(const std::string& msg) {
    static kat::safety::UniqueFile f;
    static bool tried = false;
    std::lock_guard<std::mutex> lk(g_logmtx);
    if (!tried) {
        tried = true;
        // Prefer the host-shared directory; the sandbox runtime directory may be private.
        (void)kat::safety::ensure_owned_directory("/tmp/katwalk");
        char p_xdg[256] = {0}, p_run[64] = {0};
        const char* xdg = std::getenv("XDG_RUNTIME_DIR");
        if (xdg && *xdg)
            std::snprintf(p_xdg, sizeof(p_xdg), "%s/katwalk/xr-layer.log", xdg);
        std::snprintf(p_run, sizeof(p_run), "/run/user/%u/katwalk/xr-layer.log",
                      (unsigned)getuid());
        const char* cands[] = {"/tmp/katwalk/xr-layer.log", p_xdg[0] ? p_xdg : nullptr, p_run};
        for (const char* c : cands) {
            if (c && !f)
                f = openLogFile(c);
        }
    }

    if (f) {
        std::fprintf(f.get(), "%s\n", msg.c_str());
        std::fflush(f.get());
    }
}

// Locomotion input
kat::WalkInput& walkInput() {
    static kat::WalkInput reader(kat::vr_input_paths());

    return reader;
}

// Returns true and fills x,y in [-1,1] when the treadmill says we're moving.
bool readWalk(float& x, float& y) {
    return walkInput().read(x, y);
}

// Dispatch to the next layer or runtime. This implementation keeps one instance.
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
    // HUD (composition-layer quad) path:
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
    // hand anchor (own action set):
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

// HUD rendering
// Borrow the application's Vulkan handles to submit a wrist quad in xrEndFrame.
// Non-Vulkan sessions keep locomotion support without the HUD.

namespace hud {

constexpr int left_hand = 0;
constexpr int right_hand = 1;
constexpr int hand_count = 2;
constexpr XrSpaceLocationFlags required_pose_flags =
    XR_SPACE_LOCATION_POSITION_VALID_BIT | XR_SPACE_LOCATION_ORIENTATION_VALID_BIT;
constexpr uint32_t config_poll_frames = 90;
constexpr uint32_t diagnostic_interval_frames = 90;
constexpr uint64_t submission_report_frames = 600;
constexpr float ray_parallel_epsilon = 1e-5f;
constexpr float min_laser_distance_m = 0.02f;
constexpr float max_laser_distance_m = 3.0f;
constexpr float min_facing_distance_m = 1e-4f;

struct VkFns {
    PFN_vkGetInstanceProcAddr GetInstanceProcAddr = nullptr;
    PFN_vkGetDeviceProcAddr GetDeviceProcAddr = nullptr;
    PFN_vkGetPhysicalDeviceMemoryProperties GetPhysMemProps = nullptr;
    PFN_vkGetDeviceQueue GetDeviceQueue = nullptr;
    PFN_vkCreateCommandPool CreateCommandPool = nullptr;
    PFN_vkDestroyCommandPool DestroyCommandPool = nullptr;
    PFN_vkAllocateCommandBuffers AllocateCommandBuffers = nullptr;
    PFN_vkCreateBuffer CreateBuffer = nullptr;
    PFN_vkDestroyBuffer DestroyBuffer = nullptr;
    PFN_vkGetBufferMemoryRequirements GetBufferMemReq = nullptr;
    PFN_vkAllocateMemory AllocateMemory = nullptr;
    PFN_vkFreeMemory FreeMemory = nullptr;
    PFN_vkBindBufferMemory BindBufferMemory = nullptr;
    PFN_vkMapMemory MapMemory = nullptr;
    PFN_vkUnmapMemory UnmapMemory = nullptr;
    PFN_vkFlushMappedMemoryRanges FlushMappedRanges = nullptr;
    PFN_vkBeginCommandBuffer BeginCommandBuffer = nullptr;
    PFN_vkEndCommandBuffer EndCommandBuffer = nullptr;
    PFN_vkResetCommandBuffer ResetCommandBuffer = nullptr;
    PFN_vkCmdPipelineBarrier CmdPipelineBarrier = nullptr;
    PFN_vkCmdCopyBufferToImage CmdCopyBufferToImage = nullptr;
    PFN_vkCmdCopyImageToBuffer CmdCopyImageToBuffer = nullptr; // debug readback
    PFN_vkQueueSubmit QueueSubmit = nullptr;
    PFN_vkQueueWaitIdle QueueWaitIdle = nullptr;
};

struct State {
    bool parsed = false; // graphics binding inspected (once per session)
    bool vkOk = false;   // a usable Vulkan binding was captured
    bool inited = false; // swapchain + Vulkan objects built (lazy, in endFrame)
    bool failed = false; // init failed once; stop retrying every frame
    XrSession session = XR_NULL_HANDLE;
    void* vkLib = nullptr;
    VkInstance vkInstance = VK_NULL_HANDLE;
    VkPhysicalDevice vkPhys = VK_NULL_HANDLE;
    VkDevice vkDevice = VK_NULL_HANDLE;
    uint32_t queueFamily = 0;
    uint32_t queueIndex = 0;
    VkQueue queue = VK_NULL_HANDLE;
    VkCommandPool cmdPool = VK_NULL_HANDLE;
    VkCommandBuffer cmd = VK_NULL_HANDLE;
    VkBuffer staging = VK_NULL_HANDLE;
    VkDeviceMemory stagingMem = VK_NULL_HANDLE;
    uint8_t* stagingMap = nullptr;      // persistently mapped for live-frame uploads
    VkBuffer readback = VK_NULL_HANDLE; // debug: GPU->CPU copy of the composited image
    VkDeviceMemory readbackMem = VK_NULL_HANDLE;
    bool dumped = false;   // one-shot readback dump done
    bool uploaded = false; // at least one frame uploaded to the swapchain
    bool pending_upload = false;
    bool swapchainImageAcquired = false;
    bool swapchainImageWaited = false;
    uint32_t acquiredImageIndex = 0;
    XrSpace viewSpace = XR_NULL_HANDLE; // head space, used for the facing-gate math
    // Submit in local space so runtime reprojection follows the world-space pose.
    XrSpace localSpace = XR_NULL_HANDLE;
    XrSwapchain swapchain = XR_NULL_HANDLE;
    bool bgra = false;
    std::vector<VkImage> images;
    VkFns vk;
};

State g_h;
std::mutex g_hmtx;

struct PreparedFrame {
    bool has_quad = false;
    XrCompositionLayerQuad quad{};
};

void openPosesShm();
bool ensurePoseSpaces(XrSession session);
void destroySessionState(bool failed) noexcept;

// Hand poses and laser input use a separate action set.
struct HandState {
    XrActionSet actionSet = XR_NULL_HANDLE;
    XrAction gripPose = XR_NULL_HANDLE;                      // panel anchor
    XrAction aimPose = XR_NULL_HANDLE;                       // laser ray (pointing hand)
    XrAction trigBool = XR_NULL_HANDLE;                      // laser click (taps)
    XrAction sqzBool = XR_NULL_HANDLE;                       // laser secondary (reserved)
    XrPath hands[hand_count] = {XR_NULL_PATH, XR_NULL_PATH}; // /user/hand/left, /user/hand/right
    XrSpace gripSpace[hand_count] = {XR_NULL_HANDLE, XR_NULL_HANDLE};
    XrSpace aimSpace[hand_count] = {XR_NULL_HANDLE, XR_NULL_HANDLE};
    bool created = false;  // action set + actions exist
    bool attached = false; // rode along on the app's xrAttachSessionActionSets
    bool visible = false;  // facing-gate state (with hysteresis)
    int holdCnt = 0;       // frames the flipped gate decision has persisted
    bool lastTrig = false; // previous button states (edge detection)
    bool lastSqz = false;
    bool dragging = false; // panel is riding the pointing hand (grip held)
    XrPosef dragOff{};     // panel pose relative to the pointing hand's aim pose
};

HandState g_hand;
std::atomic<uint32_t> g_syncCalls{0}; // xrSyncActions passing through us (staleness diagnosis)

// Wrist placement settings; reloaded when the configuration file changes.
struct HudCfg {
    int hand = left_hand;                // 0=left 1=right
    float off[3] = {0.0f, 0.02f, 0.10f}; // panel origin in grip space (m)
    float rotdeg[3] = {-90.f, 0.f, 0.f}; // panel rotation in grip space (deg, XYZ order)
    float width = 0.13f;                 // panel width (m)
    float faceShow = 0.50f;              // show when normal·toHead exceeds this...
    float faceHide = 0.30f;              // ...hide when it falls below this (hysteresis)
    float maxDist = 0.65f;               // hand farther than this from the face -> hidden
    int hold = 6;                        // frames a gate flip must persist (kills flicker)
    int always = 0;                      // 1 = ignore the gate (placement tuning aid)
    int locked = 0;                      // 1 = refuse drag-to-move (SETUP lock button)
};

HudCfg g_cfg;

// Preserve the configuration's existing zero/nonzero hand selection.
int anchor_hand_index() {
    return g_cfg.hand ? right_hand : left_hand;
}

int pointing_hand_index() {
    return g_cfg.hand ? left_hand : right_hand;
}

time_t g_cfgMtime = 0;
uint32_t g_cfgPoll = 0;

// Resolve the persistent configuration path shared by the layer and host HUD.
const char* confPath() {
    static std::string p = [] {
        std::string base;
        if (const char* x = std::getenv("XDG_CONFIG_HOME"); x && *x)
            base = x;
        else if (const char* h = std::getenv("HOME"); h && *h)
            base = std::string(h) + "/.config";
        else if (const passwd* pw = getpwuid(getuid()))
            base = std::string(pw->pw_dir) + "/.config";
        std::string dir = base + "/katwalk";
        ::mkdir(dir.c_str(), 0755);
        std::string full = dir + "/hud.conf";
        layer_log("HUD: conf path = " + full);

        return full;
    }();

    return p.c_str();
}

void loadCfg() {
    struct stat st{};
    if (::stat(confPath(), &st) != 0 || st.st_mtime == g_cfgMtime)
        return;

    g_cfgMtime = st.st_mtime;
    std::ifstream file(confPath());
    if (!file)
        return;

    HudCfg c = g_cfg;
    std::string line;
    while (std::getline(file, line)) {
        char key[32];
        float a = 0;
        float b = 0;
        float d = 0;
        if (std::sscanf(line.c_str(), "%31[a-z_] = %f , %f , %f", key, &a, &b, &d) >= 2) {
            if (!std::strcmp(key, "hand"))
                c.hand = (int)a;
            else if (!std::strcmp(key, "offset")) {
                c.off[0] = a;
                c.off[1] = b;
                c.off[2] = d;
            } else if (!std::strcmp(key, "rot")) {
                c.rotdeg[0] = a;
                c.rotdeg[1] = b;
                c.rotdeg[2] = d;
            } else if (!std::strcmp(key, "width"))
                c.width = a;
            else if (!std::strcmp(key, "face_show"))
                c.faceShow = a;
            else if (!std::strcmp(key, "face_hide"))
                c.faceHide = a;
            else if (!std::strcmp(key, "max_dist"))
                c.maxDist = a;
            else if (!std::strcmp(key, "hold"))
                c.hold = (int)a;
            else if (!std::strcmp(key, "always"))
                c.always = (int)a;
            else if (!std::strcmp(key, "locked"))
                c.locked = (int)a;
        }
    }

    if (file.bad()) {
        layer_log("HUD: configuration read failed; retaining previous settings");
        return;
    }

    g_cfg = c;
    char m[160];
    std::snprintf(m, sizeof m,
                  "HUD: conf reloaded  hand=%d off=%.3f,%.3f,%.3f rot=%.0f,%.0f,%.0f w=%.2f "
                  "face=%.2f/%.2f always=%d",
                  c.hand, c.off[0], c.off[1], c.off[2], c.rotdeg[0], c.rotdeg[1], c.rotdeg[2],
                  c.width, c.faceShow, c.faceHide, c.always);
    layer_log(m);
}

// Quaternion and pose math
XrQuaternionf qmul(const XrQuaternionf& a, const XrQuaternionf& b) {
    return {a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
            a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
            a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
            a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z};
}

XrVector3f qrot(const XrQuaternionf& q, const XrVector3f& v) {
    // v' = v + 2*qv x (qv x v + w*v)
    XrVector3f u{q.x, q.y, q.z};
    XrVector3f c1{u.y * v.z - u.z * v.y + q.w * v.x, u.z * v.x - u.x * v.z + q.w * v.y,
                  u.x * v.y - u.y * v.x + q.w * v.z};
    return {v.x + 2 * (u.y * c1.z - u.z * c1.y), v.y + 2 * (u.z * c1.x - u.x * c1.z),
            v.z + 2 * (u.x * c1.y - u.y * c1.x)};
}

XrQuaternionf qeulerXYZ(float xd, float yd, float zd) {
    auto ax = [](float deg, float x, float y, float z) {
        float r = deg * 3.14159265f / 180.f / 2.f;

        return XrQuaternionf{std::sin(r) * x, std::sin(r) * y, std::sin(r) * z, std::cos(r)};
    };

    return qmul(qmul(ax(xd, 1, 0, 0), ax(yd, 0, 1, 0)), ax(zd, 0, 0, 1));
}

XrQuaternionf qconj(const XrQuaternionf& q) {
    return {-q.x, -q.y, -q.z, q.w};
}

// Decompose a rotation into the XYZ euler order qeulerXYZ() composes (degrees).
void eulerXYZFromQuat(const XrQuaternionf& q, float& xd, float& yd, float& zd) {
    float x = q.x;
    float y = q.y;
    float z = q.z;
    float w = q.w;
    float R00 = 1 - 2 * (y * y + z * z);
    float R01 = 2 * (x * y - w * z);
    float R02 = 2 * (x * z + w * y);
    float R12 = 2 * (y * z - w * x);
    float R22 = 1 - 2 * (x * x + y * y);
    if (R02 > 1.f)
        R02 = 1.f;
    if (R02 < -1.f)
        R02 = -1.f;
    const float RAD = 180.f / 3.14159265f;
    yd = std::asin(R02) * RAD;
    xd = std::atan2(-R12, R22) * RAD;
    zd = std::atan2(-R01, R00) * RAD;
}

// Publish the rewritten configuration atomically, preserving the existing file mode.
bool saveHudConfiguration(const std::string& out) {
    const std::string destination(confPath());
    std::string temporary = destination + ".tmp.XXXXXX";
    std::vector<char> name(temporary.begin(), temporary.end());
    name.push_back('\0');
    kat::safety::UniqueFd fd(::mkstemp(name.data()));
    if (!fd) {
        layer_log("HUD: cannot create temporary configuration file");
        return false;
    }

    try {
        const int flags = ::fcntl(fd.get(), F_GETFD);
        if (flags < 0 || ::fcntl(fd.get(), F_SETFD, flags | FD_CLOEXEC) < 0)
            throw std::system_error(errno, std::generic_category(), "set HUD config close-on-exec");

        struct stat old{};
        if (::stat(destination.c_str(), &old) == 0) {
            if (::fchmod(fd.get(), old.st_mode & 0777) < 0)
                throw std::system_error(errno, std::generic_category(),
                                        "preserve HUD config permissions");
        } else if (errno != ENOENT) {
            throw std::system_error(errno, std::generic_category(),
                                    "inspect HUD config permissions");
        }

        kat::safety::write_all(fd.get(),
                               std::as_bytes(std::span<const char>(out.data(), out.size())));
        if (::fsync(fd.get()) < 0)
            throw std::system_error(errno, std::generic_category(), "sync HUD config");

        if (fd.close() < 0)
            throw std::system_error(errno, std::generic_category(), "close HUD config");

        if (::rename(name.data(), destination.c_str()) < 0)
            throw std::system_error(errno, std::generic_category(), "publish HUD config");
    } catch (const std::exception& error) {
        (void)fd.reset();
        (void)::unlink(name.data());
        layer_log(std::string("HUD: configuration save failed: ") + error.what());
        return false;
    }

    return true;
}

// Persist a dragged placement: rewrite ONLY the offset=/rot= lines of hud.conf (comments and
// the rest survive), and update the in-memory cfg immediately so the panel cannot snap back
// while waiting for the ~1 s conf reload.
void writeConfPose(const XrVector3f& off, float rx, float ry, float rz) {
    g_cfg.off[0] = off.x;
    g_cfg.off[1] = off.y;
    g_cfg.off[2] = off.z;
    g_cfg.rotdeg[0] = rx;
    g_cfg.rotdeg[1] = ry;
    g_cfg.rotdeg[2] = rz;
    std::ifstream file(confPath());
    std::string out;
    std::string line;
    bool haveOff = false;
    bool haveRot = false;
    if (file) {
        while (std::getline(file, line)) {
            if (!std::strncmp(line.c_str(), "offset", 6)) {
                char b[96];
                std::snprintf(b, sizeof b, "offset = %.3f, %.3f, %.3f\n", off.x, off.y, off.z);
                out += b;
                haveOff = true;
            } else if (!std::strncmp(line.c_str(), "rot", 3) && line[3] != 'a') {
                char b[96];
                std::snprintf(b, sizeof b, "rot = %.1f, %.1f, %.1f\n", rx, ry, rz);
                out += b;
                haveRot = true;
            } else {
                out += line;
                out.push_back('\n');
            }
        }

        if (file.bad()) {
            layer_log("HUD: configuration read failed; drag settings were not saved");
            return;
        }
    }

    if (!haveOff) {
        char b[96];
        std::snprintf(b, sizeof b, "offset = %.3f, %.3f, %.3f\n", off.x, off.y, off.z);
        out += b;
    }

    if (!haveRot) {
        char b[96];
        std::snprintf(b, sizeof b, "rot = %.1f, %.1f, %.1f\n", rx, ry, rz);
        out += b;
    }

    if (!saveHudConfiguration(out))
        return;

    struct stat st{}; // swallow our own rewrite so loadCfg doesn't re-log it
    if (::stat(confPath(), &st) == 0)
        g_cfgMtime = st.st_mtime;
    char m[128];
    std::snprintf(m, sizeof m, "HUD: drag saved  offset=%.3f,%.3f,%.3f rot=%.0f,%.0f,%.0f", off.x,
                  off.y, off.z, rx, ry, rz);
    layer_log(m);
}

static inline int iabs(int v) {
    return v < 0 ? -v : v;
}

// A fixed test pattern: cyan border, four distinct corner squares (to expose any flip/mirror),
// and an orange centre cross. RGBA8, top-left origin (OpenXR Vulkan is not V-flipped like GL).
void makeTestPattern(uint8_t* px, bool bgra) {
    constexpr int W = KATWALK_HUD_W;
    constexpr int H = KATWALK_HUD_H;
    constexpr int border_pixels = 4;
    constexpr int corner_pixels = 40;
    constexpr int cross_half_width = 2;
    for (int y = 0; y < H; ++y)
        for (int x = 0; x < W; ++x) {
            uint8_t r = 12, g = 16, b = 25; // panel bg
            if (x < border_pixels || y < border_pixels || x >= W - border_pixels ||
                y >= H - border_pixels) {
                r = 34;
                g = 211;
                b = 238;
            } // border

            if (x < corner_pixels && y < corner_pixels) {
                r = 248;
                g = 60;
                b = 60;
            } // TL red
            else if (x >= W - corner_pixels && y < corner_pixels) {
                r = 52;
                g = 211;
                b = 153;
            } // TR green
            else if (x < corner_pixels && y >= H - corner_pixels) {
                r = 60;
                g = 120;
                b = 248;
            } // BL blue
            else if (x >= W - corner_pixels && y >= H - corner_pixels) {
                r = 236;
                g = 244;
                b = 252;
            } // BR white

            if (iabs(x - W / 2) < cross_half_width || iabs(y - H / 2) < cross_half_width) {
                r = 251;
                g = 146;
                b = 60;
            } // centre cross

            uint8_t* p = px + (size_t)(y * W + x) * 4;
            if (bgra) {
                p[0] = b;
                p[1] = g;
                p[2] = r;
            } else {
                p[0] = r;
                p[1] = g;
                p[2] = b;
            }

            p[3] = 255;
        }
}

int findHostMemory(uint32_t typeBits, kat::HostMemoryPolicy policy) {
    VkPhysicalDeviceMemoryProperties mp{};
    g_h.vk.GetPhysMemProps(g_h.vkPhys, &mp);
    return kat::select_host_memory(mp, typeBits, policy);
}

// Create our action set + grip-pose action once (idempotent; needs only the instance).
void ensureActions() {
    if (g_hand.created || !g.nextCreateActionSet || !g.nextDestroyActionSet ||
        !g.nextCreateAction || !g.nextStringToPath)
        return;

    if (XR_FAILED(g.nextStringToPath(g.instance, "/user/hand/left",
                                     &g_hand.hands[left_hand])) ||
        XR_FAILED(g.nextStringToPath(g.instance, "/user/hand/right",
                                     &g_hand.hands[right_hand])) ||
        g_hand.hands[left_hand] == XR_NULL_PATH || g_hand.hands[right_hand] == XR_NULL_PATH) {
        g_hand.hands[left_hand] = XR_NULL_PATH;
        g_hand.hands[right_hand] = XR_NULL_PATH;
        layer_log("HUD: hand path conversion failed; no HUD actions");

        return;
    }
    XrActionSetCreateInfo asci{XR_TYPE_ACTION_SET_CREATE_INFO};
    std::strcpy(asci.actionSetName, "katwalk_hud");
    std::strcpy(asci.localizedActionSetName, "katwalk-linux HUD");
    asci.priority = 0;
    if (XR_FAILED(g.nextCreateActionSet(g.instance, &asci, &g_hand.actionSet))) {
        layer_log("HUD: xrCreateActionSet failed");
        return;
    }

    auto mk = [&](const char* name, const char* loc, XrActionType type, XrAction* out) {
        XrActionCreateInfo aci{XR_TYPE_ACTION_CREATE_INFO};
        std::strncpy(aci.actionName, name, sizeof(aci.actionName) - 1);
        std::strncpy(aci.localizedActionName, loc, sizeof(aci.localizedActionName) - 1);
        aci.actionType = type;
        aci.countSubactionPaths = hand_count;
        aci.subactionPaths = g_hand.hands;

        return XR_SUCCEEDED(g.nextCreateAction(g_hand.actionSet, &aci, out));
    };
    if (!mk("katwalk_grip", "katwalk HUD anchor", XR_ACTION_TYPE_POSE_INPUT, &g_hand.gripPose) ||
        !mk("katwalk_aim", "katwalk HUD laser", XR_ACTION_TYPE_POSE_INPUT, &g_hand.aimPose) ||
        !mk("katwalk_trigger", "katwalk HUD click", XR_ACTION_TYPE_BOOLEAN_INPUT,
            &g_hand.trigBool) ||
        !mk("katwalk_squeeze", "katwalk HUD grab", XR_ACTION_TYPE_BOOLEAN_INPUT, &g_hand.sqzBool)) {
        layer_log("HUD: xrCreateAction failed; releasing partial action set");
        if (g.nextDestroyActionSet)
            (void)g.nextDestroyActionSet(g_hand.actionSet);
        g_hand = HandState{};
        return;
    }

    g_hand.created = true;
    layer_log("HUD: action set created (grip+aim pose, trigger, squeeze; both hands)");
}

// Include HUD bindings in the application's suggested profiles. Select click
// and grab paths per profile; retry with poses only if buttons are rejected.
XrResult suggestWithOurs(XrInstance instance, const XrInteractionProfileSuggestedBinding* sb) {
    std::lock_guard<std::mutex> lk(g_hmtx);
    ensureActions();
    if (!g_hand.created || !g.nextStringToPath || !g.nextPathToString)
        return g.nextSuggest(instance, sb);

    char prof[XR_MAX_PATH_LENGTH] = {0};
    uint32_t plen = 0;
    g.nextPathToString(instance, sb->interactionProfile, sizeof(prof), &plen, prof);
    std::string p(prof);
    // per-profile click/grab input paths (suffix after /user/hand/X/input/)
    const char *click = "trigger/value", *grab = "squeeze/value"; // oculus/index/most
    if (p.find("khr/simple_controller") != std::string::npos) {
        click = "select/click";
        grab = nullptr;
    } else if (p.find("htc/vive_controller") != std::string::npos) {
        grab = "squeeze/click";
    } else if (p.find("microsoft/motion_controller") != std::string::npos) {
        grab = "squeeze/click";
    }

    auto path = [&](const char* hand, const char* suffix) -> std::optional<XrPath> {
        XrPath out = XR_NULL_PATH;
        std::string s = std::string("/user/hand/") + hand + "/input/" + suffix;
        if (XR_FAILED(g.nextStringToPath(instance, s.c_str(), &out)) || out == XR_NULL_PATH)
            return std::nullopt;

        return out;
    };
    std::vector<XrActionSuggestedBinding> poses;
    std::vector<XrActionSuggestedBinding> buttons;
    for (const char* h : {"left", "right"}) {
        if (auto p = path(h, "grip/pose")) {
            poses.push_back({g_hand.gripPose, *p});
        }
        if (auto p = path(h, "aim/pose")) {
            poses.push_back({g_hand.aimPose, *p});
        }
        if (auto p = path(h, click)) {
            buttons.push_back({g_hand.trigBool, *p});
        }
        if (grab)
            if (auto p = path(h, grab)) {
                buttons.push_back({g_hand.sqzBool, *p});
            }
    }
    if (poses.empty() && buttons.empty())
        return g.nextSuggest(instance, sb);

    std::vector<XrActionSuggestedBinding> v(sb->suggestedBindings,
                                            sb->suggestedBindings + sb->countSuggestedBindings);
    v.insert(v.end(), poses.begin(), poses.end());
    v.insert(v.end(), buttons.begin(), buttons.end());
    XrInteractionProfileSuggestedBinding nsb = *sb;
    nsb.countSuggestedBindings = (uint32_t)v.size();
    nsb.suggestedBindings = v.data();
    XrResult res = g.nextSuggest(instance, &nsb);
    if (XR_FAILED(res)) {
        char m[160];
        std::snprintf(m, sizeof m,
                      "HUD: suggest with buttons REJECTED for %s (res=%d) - retrying poses-only",
                      prof, (int)res);
        layer_log(m);
        // Retry without button bindings if the profile rejects them.
        v.assign(sb->suggestedBindings, sb->suggestedBindings + sb->countSuggestedBindings);
        v.insert(v.end(), poses.begin(), poses.end());
        nsb.countSuggestedBindings = (uint32_t)v.size();
        nsb.suggestedBindings = v.data();
        res = g.nextSuggest(instance, &nsb);
        // Preserve the original application bindings if our additions fail.
        if (XR_FAILED(res)) {
            layer_log("HUD: poses-only also rejected - no HUD input on this profile");
            res = g.nextSuggest(instance, sb);
        }
    } else {
        char m[128];
        std::snprintf(m, sizeof m, "HUD: bindings accepted for %s", prof);
        layer_log(m);
    }

    return res;
}

// Attach the HUD action set alongside the application's sets once per session.
XrResult attachWithOurs(XrSession session, const XrSessionActionSetsAttachInfo* ai) {
    std::lock_guard<std::mutex> lk(g_hmtx);
    if (!g_hand.created || g_hand.attached || !g.nextAttachActionSets)
        return g.nextAttachActionSets ? g.nextAttachActionSets(session, ai)
                                      : XR_ERROR_FUNCTION_UNSUPPORTED;
    std::vector<XrActionSet> sets(ai->actionSets, ai->actionSets + ai->countActionSets);
    sets.push_back(g_hand.actionSet);
    XrSessionActionSetsAttachInfo nai = *ai;
    nai.countActionSets = (uint32_t)sets.size();
    nai.actionSets = sets.data();
    XrResult res = g.nextAttachActionSets(session, &nai);
    if (XR_FAILED(res)) { // don't break the game if our set is rejected
        layer_log("HUD: attach with our set failed - passing through (no hand anchor)");
        return g.nextAttachActionSets(session, ai);
    }

    g_hand.attached = true;
    if (g.nextCreateActionSpace) {
        for (int h = 0; h < hand_count; ++h) {
            XrActionSpaceCreateInfo si{XR_TYPE_ACTION_SPACE_CREATE_INFO};
            si.subactionPath = g_hand.hands[h];
            si.poseInActionSpace.orientation.w = 1.0f;
            si.action = g_hand.gripPose;
            if (XR_FAILED(g.nextCreateActionSpace(session, &si, &g_hand.gripSpace[h])))
                g_hand.gripSpace[h] = XR_NULL_HANDLE;
            si.action = g_hand.aimPose;
            if (XR_FAILED(g.nextCreateActionSpace(session, &si, &g_hand.aimSpace[h])))
                g_hand.aimSpace[h] = XR_NULL_HANDLE;
        }
    }

    layer_log("HUD: action set attached, grip+aim spaces created");

    return res;
}

// Keep our set active on every sync so the runtime updates the grip pose.
XrResult syncWithOurs(XrSession session, const XrActionsSyncInfo* si) {
    std::lock_guard<std::mutex> lk(g_hmtx);
    g_syncCalls.fetch_add(1, std::memory_order_relaxed);
    if (!g_hand.attached || !g.nextSyncActions)
        return g.nextSyncActions ? g.nextSyncActions(session, si) : XR_ERROR_FUNCTION_UNSUPPORTED;

    std::vector<XrActiveActionSet> act(si->activeActionSets,
                                       si->activeActionSets + si->countActiveActionSets);
    act.push_back({g_hand.actionSet, XR_NULL_PATH});
    XrActionsSyncInfo nsi = *si;
    nsi.countActiveActionSets = (uint32_t)act.size();
    nsi.activeActionSets = act.data();
    XrResult res = g.nextSyncActions(session, &nsi);
    if (XR_FAILED(res))
        return g.nextSyncActions(session, si);

    return res;
}

// Inspect xrCreateSession's next chain for a Vulkan graphics binding; dlopen libvulkan and load
// the instance-level entry points. Device-level ones are loaded later in init().
void onSessionCreated(XrSession session, const XrSessionCreateInfo* ci) {
    std::lock_guard<std::mutex> lk(g_hmtx);
    if (g_h.session != XR_NULL_HANDLE || g_h.inited || g_h.vkLib)
        destroySessionState(false);
    g_h.session = session;
    g_h.parsed = true;
    g_h.failed = false;
    (void)ensurePoseSpaces(session);
    const XrBaseInStructure* b = ci ? (const XrBaseInStructure*)ci->next : nullptr;
    const XrGraphicsBindingVulkanKHR* vb = nullptr;
    for (; b; b = b->next)
        if (b->type == XR_TYPE_GRAPHICS_BINDING_VULKAN_KHR)
            vb = (const XrGraphicsBindingVulkanKHR*)b;
    if (!vb) {
        layer_log("HUD: non-Vulkan session (no XrGraphicsBindingVulkanKHR) - HUD disabled");
        return;
    }

    g_h.vkLib = dlopen("libvulkan.so.1", RTLD_NOW | RTLD_LOCAL);
    if (!g_h.vkLib)
        g_h.vkLib = dlopen("libvulkan.so", RTLD_NOW | RTLD_LOCAL);
    if (!g_h.vkLib) {
        layer_log("HUD: dlopen libvulkan failed - HUD disabled");
        return;
    }

    g_h.vk.GetInstanceProcAddr =
        (PFN_vkGetInstanceProcAddr)dlsym(g_h.vkLib, "vkGetInstanceProcAddr");
    if (!g_h.vk.GetInstanceProcAddr) {
        layer_log("HUD: no vkGetInstanceProcAddr - HUD disabled");
        return;
    }

    g_h.vkInstance = vb->instance;
    g_h.vkPhys = vb->physicalDevice;
    g_h.vkDevice = vb->device;
    g_h.queueFamily = vb->queueFamilyIndex;
    g_h.queueIndex = vb->queueIndex;

    auto gi = [&](const char* n) { return g_h.vk.GetInstanceProcAddr(g_h.vkInstance, n); };
    g_h.vk.GetDeviceProcAddr = (PFN_vkGetDeviceProcAddr)gi("vkGetDeviceProcAddr");
    g_h.vk.GetPhysMemProps =
        (PFN_vkGetPhysicalDeviceMemoryProperties)gi("vkGetPhysicalDeviceMemoryProperties");
    if (!g_h.vk.GetDeviceProcAddr || !g_h.vk.GetPhysMemProps) {
        layer_log("HUD: instance proc load failed - HUD disabled");
        return;
    }

    g_h.vkOk = true;
    layer_log("HUD: Vulkan binding captured");
}

bool loadDeviceFns() {
    auto gd = [&](const char* n) { return g_h.vk.GetDeviceProcAddr(g_h.vkDevice, n); };
    g_h.vk.GetDeviceQueue = (PFN_vkGetDeviceQueue)gd("vkGetDeviceQueue");
    g_h.vk.CreateCommandPool = (PFN_vkCreateCommandPool)gd("vkCreateCommandPool");
    g_h.vk.DestroyCommandPool = (PFN_vkDestroyCommandPool)gd("vkDestroyCommandPool");
    g_h.vk.AllocateCommandBuffers = (PFN_vkAllocateCommandBuffers)gd("vkAllocateCommandBuffers");
    g_h.vk.CreateBuffer = (PFN_vkCreateBuffer)gd("vkCreateBuffer");
    g_h.vk.DestroyBuffer = (PFN_vkDestroyBuffer)gd("vkDestroyBuffer");
    g_h.vk.GetBufferMemReq = (PFN_vkGetBufferMemoryRequirements)gd("vkGetBufferMemoryRequirements");
    g_h.vk.AllocateMemory = (PFN_vkAllocateMemory)gd("vkAllocateMemory");
    g_h.vk.FreeMemory = (PFN_vkFreeMemory)gd("vkFreeMemory");
    g_h.vk.BindBufferMemory = (PFN_vkBindBufferMemory)gd("vkBindBufferMemory");
    g_h.vk.MapMemory = (PFN_vkMapMemory)gd("vkMapMemory");
    g_h.vk.UnmapMemory = (PFN_vkUnmapMemory)gd("vkUnmapMemory");
    g_h.vk.FlushMappedRanges = (PFN_vkFlushMappedMemoryRanges)gd("vkFlushMappedMemoryRanges");
    g_h.vk.BeginCommandBuffer = (PFN_vkBeginCommandBuffer)gd("vkBeginCommandBuffer");
    g_h.vk.EndCommandBuffer = (PFN_vkEndCommandBuffer)gd("vkEndCommandBuffer");
    g_h.vk.ResetCommandBuffer = (PFN_vkResetCommandBuffer)gd("vkResetCommandBuffer");
    g_h.vk.CmdPipelineBarrier = (PFN_vkCmdPipelineBarrier)gd("vkCmdPipelineBarrier");
    g_h.vk.CmdCopyBufferToImage = (PFN_vkCmdCopyBufferToImage)gd("vkCmdCopyBufferToImage");
    g_h.vk.CmdCopyImageToBuffer = (PFN_vkCmdCopyImageToBuffer)gd("vkCmdCopyImageToBuffer");
    g_h.vk.QueueSubmit = (PFN_vkQueueSubmit)gd("vkQueueSubmit");
    g_h.vk.QueueWaitIdle = (PFN_vkQueueWaitIdle)gd("vkQueueWaitIdle");

    return g_h.vk.GetDeviceQueue && g_h.vk.CreateCommandPool && g_h.vk.DestroyCommandPool &&
           g_h.vk.AllocateCommandBuffers && g_h.vk.CreateBuffer && g_h.vk.DestroyBuffer &&
           g_h.vk.GetBufferMemReq && g_h.vk.AllocateMemory && g_h.vk.FreeMemory &&
           g_h.vk.BindBufferMemory && g_h.vk.MapMemory && g_h.vk.UnmapMemory &&
           g_h.vk.FlushMappedRanges && g_h.vk.BeginCommandBuffer && g_h.vk.EndCommandBuffer &&
           g_h.vk.ResetCommandBuffer && g_h.vk.CmdPipelineBarrier && g_h.vk.CmdCopyBufferToImage &&
           g_h.vk.CmdCopyImageToBuffer && g_h.vk.QueueSubmit && g_h.vk.QueueWaitIdle;
}

// All Vulkan objects below are owned by this layer; the VkDevice, queue,
// physical device and XrSession are borrowed from the application/runtime.
// Call only while g_hmtx is held and after the queue is idle. This also handles
// partially completed init(): every non-null handle is independently released.
void releaseVulkanObjects() noexcept {
    if (g_h.stagingMap && g_h.stagingMem && g_h.vk.UnmapMemory)
        g_h.vk.UnmapMemory(g_h.vkDevice, g_h.stagingMem);
    g_h.stagingMap = nullptr;

    if (g_h.staging && g_h.vk.DestroyBuffer)
        g_h.vk.DestroyBuffer(g_h.vkDevice, g_h.staging, nullptr);
    g_h.staging = VK_NULL_HANDLE;
    if (g_h.readback && g_h.vk.DestroyBuffer)
        g_h.vk.DestroyBuffer(g_h.vkDevice, g_h.readback, nullptr);
    g_h.readback = VK_NULL_HANDLE;

    if (g_h.stagingMem && g_h.vk.FreeMemory)
        g_h.vk.FreeMemory(g_h.vkDevice, g_h.stagingMem, nullptr);
    g_h.stagingMem = VK_NULL_HANDLE;
    if (g_h.readbackMem && g_h.vk.FreeMemory)
        g_h.vk.FreeMemory(g_h.vkDevice, g_h.readbackMem, nullptr);
    g_h.readbackMem = VK_NULL_HANDLE;

    if (g_h.cmdPool && g_h.vk.DestroyCommandPool)
        g_h.vk.DestroyCommandPool(g_h.vkDevice, g_h.cmdPool, nullptr);
    g_h.cmdPool = VK_NULL_HANDLE;
    g_h.cmd = VK_NULL_HANDLE; // command buffer is implicitly freed with its pool
}

bool releaseAcquiredSwapchainImage() noexcept {
    if (!g_h.swapchainImageAcquired)
        return true;

    if (!g_h.swapchain || !g.nextReleaseImage) {
        layer_log("HUD: cannot release acquired swapchain image; retaining session resources");
        return false;
    }

    if (!g_h.swapchainImageWaited) {
        if (!g.nextWaitImage) {
            layer_log("HUD: cannot wait for acquired swapchain image; retaining session resources");
            return false;
        }

        XrSwapchainImageWaitInfo waitInfo{XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO};
        waitInfo.timeout = XR_INFINITE_DURATION;
        const XrResult waited = g.nextWaitImage(g_h.swapchain, &waitInfo);
        if (XR_FAILED(waited)) {
            char message[128];
            std::snprintf(message, sizeof(message),
                          "HUD: retry wait for acquired swapchain image failed (%d)",
                          static_cast<int>(waited));
            layer_log(message);
            return false;
        }

        g_h.swapchainImageWaited = true;
    }

    XrSwapchainImageReleaseInfo releaseInfo{XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO};
    const XrResult released = g.nextReleaseImage(g_h.swapchain, &releaseInfo);
    if (XR_FAILED(released)) {
        char message[128];
        std::snprintf(message, sizeof(message),
                      "HUD: release of acquired swapchain image failed (%d)",
                      static_cast<int>(released));
        layer_log(message);
        return false;
    }

    g_h.swapchainImageAcquired = false;
    g_h.swapchainImageWaited = false;
    g_h.acquiredImageIndex = 0;

    return true;
}

void destroySessionState(bool failed) noexcept {
    bool vk_safe = true;
    if (g_h.queue) {
        if (!g_h.vk.QueueWaitIdle) {
            vk_safe = false;
            layer_log(
                "HUD: no vkQueueWaitIdle entry point during cleanup; leaking Vulkan resources");
        } else {
            const VkResult result = g_h.vk.QueueWaitIdle(g_h.queue);
            // Vulkan specifies VK_ERROR_DEVICE_LOST as equivalent to VK_SUCCESS
            // when determining whether submitted work is still pending/in use.
            if (result != VK_SUCCESS && result != VK_ERROR_DEVICE_LOST) {
                vk_safe = false;
                char message[144];
                std::snprintf(message, sizeof(message),
                              "HUD: vkQueueWaitIdle failed during cleanup (%d); leaking owned "
                              "resources",
                              static_cast<int>(result));
                layer_log(message);
            }
        }
    }

    (void)releaseAcquiredSwapchainImage();

    if (g_h.swapchain) {
        if (g.nextDestroySwapchain) {
            const XrResult result = g.nextDestroySwapchain(g_h.swapchain);
            if (XR_FAILED(result)) {
                char message[128];
                std::snprintf(message, sizeof(message), "HUD: xrDestroySwapchain failed (%d)",
                              static_cast<int>(result));
                layer_log(message);
            }
        } else
            layer_log("HUD: xrDestroySwapchain entry point unavailable");
        g_h.swapchain = XR_NULL_HANDLE;
    }

    for (XrSpace* space : {&g_h.viewSpace, &g_h.localSpace}) {
        if (!*space)
            continue;
        if (g.nextDestroySpace) {
            const XrResult result = g.nextDestroySpace(*space);
            if (XR_FAILED(result)) {
                char message[128];
                std::snprintf(message, sizeof(message), "HUD: xrDestroySpace failed (%d)",
                              static_cast<int>(result));
                layer_log(message);
            }
        } else
            layer_log("HUD: xrDestroySpace entry point unavailable");
        *space = XR_NULL_HANDLE;
    }

    if (vk_safe)
        releaseVulkanObjects();
    if (g_h.vkLib) {
        (void)::dlclose(g_h.vkLib);
        g_h.vkLib = nullptr;
    }

    g_h = State{};
    g_h.failed = failed;
}

int64_t chooseFormat(XrSession s) {
    if (!g.nextEnumFormats)
        return VK_FORMAT_UNDEFINED;

    std::vector<int64_t> formats;
    const auto enumerate = [&](uint32_t capacity, uint32_t* count, int64_t* values) {
        return XR_SUCCEEDED(g.nextEnumFormats(s, capacity, count, values));
    };
    if (kat::enumerate_swapchain_values(enumerate, int64_t{0}, formats) !=
        kat::SwapchainEnumeration::complete)
        return VK_FORMAT_UNDEFINED;

    return kat::select_hud_format(formats);
}

void openLaserShm(); // defined with the shm bridge below
void publishPoses(XrTime displayTime);

bool createHudBuffer(VkBufferUsageFlags usage, VkBuffer& buffer) {
    VkBufferCreateInfo info{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
    info.size = KATWALK_HUD_BYTES;
    info.usage = usage;
    info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    return g_h.vk.CreateBuffer(g_h.vkDevice, &info, nullptr, &buffer) == VK_SUCCESS;
}

enum class HostBufferMemoryResult { complete, no_memory, allocation_failed, binding_failed };

HostBufferMemoryResult allocateHudBufferMemory(VkBuffer buffer, VkDeviceMemory& memory,
                                               kat::HostMemoryPolicy policy) {
    VkMemoryRequirements requirements{};
    g_h.vk.GetBufferMemReq(g_h.vkDevice, buffer, &requirements);
    const int memory_type = findHostMemory(requirements.memoryTypeBits, policy);
    if (memory_type < 0 || requirements.size < KATWALK_HUD_BYTES)
        return HostBufferMemoryResult::no_memory;

    VkMemoryAllocateInfo info{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    info.allocationSize = requirements.size;
    info.memoryTypeIndex = static_cast<uint32_t>(memory_type);
    if (g_h.vk.AllocateMemory(g_h.vkDevice, &info, nullptr, &memory) != VK_SUCCESS)
        return HostBufferMemoryResult::allocation_failed;

    if (g_h.vk.BindBufferMemory(g_h.vkDevice, buffer, memory, 0) != VK_SUCCESS)
        return HostBufferMemoryResult::binding_failed;

    return HostBufferMemoryResult::complete;
}

void initDebugReadback() {
    // Debug readback buffer (host-visible, TRANSFER_DST): one-shot GPU->CPU copy of the
    // composited image so the actual on-GPU result can be dumped to disk and inspected.
    if (createHudBuffer(VK_BUFFER_USAGE_TRANSFER_DST_BIT, g_h.readback)) {
        if (allocateHudBufferMemory(g_h.readback, g_h.readbackMem,
                                    kat::HostMemoryPolicy::coherent_readback) !=
            HostBufferMemoryResult::complete) {
            if (g_h.readback && g_h.vk.DestroyBuffer)
                g_h.vk.DestroyBuffer(g_h.vkDevice, g_h.readback, nullptr);
            g_h.readback = VK_NULL_HANDLE;
            if (g_h.readbackMem && g_h.vk.FreeMemory)
                g_h.vk.FreeMemory(g_h.vkDevice, g_h.readbackMem, nullptr);
            g_h.readbackMem = VK_NULL_HANDLE; // optional debug readback; HUD still works
            layer_log("HUD: coherent debug readback allocation unavailable; dump disabled");
        }
    } else {
        layer_log("HUD: debug readback buffer creation failed; dump disabled");
    }
}

bool ensurePoseSpaces(XrSession s) {
    if (!g.nextCreateRefSpace)
        return false;
    if (g_h.viewSpace == XR_NULL_HANDLE) {
        XrReferenceSpaceCreateInfo si{XR_TYPE_REFERENCE_SPACE_CREATE_INFO};
        si.referenceSpaceType = XR_REFERENCE_SPACE_TYPE_VIEW;
        si.poseInReferenceSpace.orientation.w = 1.0f;
        if (XR_FAILED(g.nextCreateRefSpace(s, &si, &g_h.viewSpace))) {
            layer_log("HUD: view space failed");
            return false;
        }
    }
    if (g_h.localSpace == XR_NULL_HANDLE) {
        XrReferenceSpaceCreateInfo si{XR_TYPE_REFERENCE_SPACE_CREATE_INFO};
        si.referenceSpaceType = XR_REFERENCE_SPACE_TYPE_LOCAL;
        si.poseInReferenceSpace.orientation.w = 1.0f;
        if (XR_FAILED(g.nextCreateRefSpace(s, &si, &g_h.localSpace))) {
            layer_log("HUD: local space failed");
            return false;
        }
    }
    openPosesShm();

    return true;
}

bool createHudSwapchain(XrSession s, bool& debug_readback) {
    int64_t fmt = chooseFormat(s);
    if (!fmt) {
        layer_log("HUD: no supported RGBA8/BGRA8 swapchain format; HUD disabled");
        return false;
    }

    g_h.bgra = (fmt == VK_FORMAT_B8G8R8A8_SRGB || fmt == VK_FORMAT_B8G8R8A8_UNORM);
    {
        char m[160];
        std::snprintf(m, sizeof m, "HUD: chosen swapchain format=%lld bgra=%d requested %dx%d",
                      (long long)fmt, (int)g_h.bgra, KATWALK_HUD_W, KATWALK_HUD_H);
        layer_log(m);
    }

    XrSwapchainCreateInfo sci{XR_TYPE_SWAPCHAIN_CREATE_INFO};
    sci.usageFlags = XR_SWAPCHAIN_USAGE_TRANSFER_DST_BIT | XR_SWAPCHAIN_USAGE_SAMPLED_BIT |
                     XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT;
    debug_readback = std::getenv("KATWALK_HUD_DUMP") != nullptr;
    if (debug_readback)
        sci.usageFlags |= XR_SWAPCHAIN_USAGE_TRANSFER_SRC_BIT;
    sci.format = fmt;
    sci.sampleCount = 1;
    sci.width = KATWALK_HUD_W;
    sci.height = KATWALK_HUD_H;
    sci.faceCount = 1;
    sci.arraySize = 1;
    sci.mipCount = 1;
    XrResult swapchain_result = g.nextCreateSwapchain(s, &sci, &g_h.swapchain);
    if (debug_readback && !g_h.swapchain &&
        (swapchain_result == XR_ERROR_FEATURE_UNSUPPORTED ||
         swapchain_result == XR_ERROR_SWAPCHAIN_FORMAT_UNSUPPORTED)) {
        layer_log("HUD: debug transfer-source swapchain unsupported; retrying without dump");
        debug_readback = false;
        sci.usageFlags &= ~XR_SWAPCHAIN_USAGE_TRANSFER_SRC_BIT;
        swapchain_result = g.nextCreateSwapchain(s, &sci, &g_h.swapchain);
    }

    if (XR_FAILED(swapchain_result) || !g_h.swapchain) {
        layer_log("HUD: create swapchain failed");
        return false;
    }

    std::vector<XrSwapchainImageVulkanKHR> images;
    const auto enumerate = [&](uint32_t capacity, uint32_t* count,
                               XrSwapchainImageVulkanKHR* values) {
        return g.nextEnumSwImages && XR_SUCCEEDED(g.nextEnumSwImages(
                                         g_h.swapchain, capacity, count,
                                         reinterpret_cast<XrSwapchainImageBaseHeader*>(values)));
    };
    const auto result = kat::enumerate_swapchain_values(
        enumerate, XrSwapchainImageVulkanKHR{XR_TYPE_SWAPCHAIN_IMAGE_VULKAN_KHR}, images);
    if (result == kat::SwapchainEnumeration::count_failed) {
        layer_log("HUD: enum images failed");
        return false;
    }

    if (result != kat::SwapchainEnumeration::complete) {
        layer_log("HUD: get images failed or returned an invalid count");
        return false;
    }

    g_h.images.resize(images.size());
    for (size_t i = 0; i < images.size(); ++i)
        g_h.images[i] = images[i].image;
    {
        char m[96];
        std::snprintf(m, sizeof m, "HUD: swapchain image count=%zu", images.size());
        layer_log(m);
    }

    return true;
}

bool createHudCommandResources() {
    VkCommandPoolCreateInfo pci{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    pci.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
    pci.queueFamilyIndex = g_h.queueFamily;
    if (g_h.vk.CreateCommandPool(g_h.vkDevice, &pci, nullptr, &g_h.cmdPool) != VK_SUCCESS)
        return false;

    VkCommandBufferAllocateInfo cbi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    cbi.commandPool = g_h.cmdPool;
    cbi.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cbi.commandBufferCount = 1;
    if (g_h.vk.AllocateCommandBuffers(g_h.vkDevice, &cbi, &g_h.cmd) != VK_SUCCESS)
        return false;

    return true;
}

bool flushHudStaging() {
    VkMappedMemoryRange range{VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE};
    range.memory = g_h.stagingMem;
    range.offset = 0;
    range.size = VK_WHOLE_SIZE;
    return g_h.vk.FlushMappedRanges(g_h.vkDevice, 1, &range) == VK_SUCCESS;
}

bool createHudStaging() {
    if (!createHudBuffer(VK_BUFFER_USAGE_TRANSFER_SRC_BIT, g_h.staging))
        return false;

    const auto memory =
        allocateHudBufferMemory(g_h.staging, g_h.stagingMem, kat::HostMemoryPolicy::upload);
    if (memory == HostBufferMemoryResult::no_memory)
        layer_log("HUD: no host-visible memory");
    if (memory != HostBufferMemoryResult::complete)
        return false;

    // Map the entire allocation, including any padding, for whole-size flushes.
    void* map = nullptr;
    if (g_h.vk.MapMemory(g_h.vkDevice, g_h.stagingMem, 0, VK_WHOLE_SIZE, 0, &map) != VK_SUCCESS)
        return false;

    if (!map) {
        g_h.vk.UnmapMemory(g_h.vkDevice, g_h.stagingMem);
        return false;
    }

    g_h.stagingMap = (uint8_t*)map;
    makeTestPattern(g_h.stagingMap, g_h.bgra);
    if (!flushHudStaging()) {
        layer_log("HUD: flush of initial staging pattern failed");
        return false;
    }

    return true;
}

bool init(XrSession s) {
    if (!loadDeviceFns()) {
        layer_log("HUD: device proc load failed");
        return false;
    }

    g_h.vk.GetDeviceQueue(g_h.vkDevice, g_h.queueFamily, g_h.queueIndex, &g_h.queue);
    if (!g_h.queue) {
        layer_log("HUD: vkGetDeviceQueue returned a null queue");
        return false;
    }

    if (!ensurePoseSpaces(s))
        return false;

    bool debug_readback = false;
    if (!createHudSwapchain(s, debug_readback))
        return false;

    if (!createHudCommandResources())
        return false;

    if (!createHudStaging())
        return false;

    openLaserShm(); // interaction channel out (we own it)

    if (debug_readback)
        initDebugReadback();

    g_h.inited = true;
    layer_log("HUD: initialized (swapchain + Vulkan staging ready)");

    return true;
}

enum class QueueOperationResult { complete, safe_failure, pending_failure };

bool beginHudCommands() {
    if (g_h.vk.ResetCommandBuffer(g_h.cmd, 0) != VK_SUCCESS)
        return false;

    VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    bi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    if (g_h.vk.BeginCommandBuffer(g_h.cmd, &bi) != VK_SUCCESS)
        return false;

    return true;
}

bool submitHudCommands() {
    if (g_h.vk.EndCommandBuffer(g_h.cmd) != VK_SUCCESS)
        return false;

    VkSubmitInfo su{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    su.commandBufferCount = 1;
    su.pCommandBuffers = &g_h.cmd;
    if (g_h.vk.QueueSubmit(g_h.queue, 1, &su, VK_NULL_HANDLE) != VK_SUCCESS)
        return false;

    return true;
}

// Copy the staging buffer into one swapchain image, transitioning its layout around the copy.
QueueOperationResult uploadTo(VkImage img) {
    if (!beginHudCommands())
        return QueueOperationResult::safe_failure;

    const auto toDst =
        kat::hud_image_barrier(img, 0, VK_ACCESS_TRANSFER_WRITE_BIT, VK_IMAGE_LAYOUT_UNDEFINED,
                               VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
    g_h.vk.CmdPipelineBarrier(g_h.cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                              VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, nullptr, 0, nullptr, 1, &toDst);

    const auto region = kat::hud_copy_region(KATWALK_HUD_W, KATWALK_HUD_H);
    g_h.vk.CmdCopyBufferToImage(g_h.cmd, g_h.staging, img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1,
                                &region);

    const auto toRead = kat::hud_image_barrier(
        img, VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    g_h.vk.CmdPipelineBarrier(g_h.cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
                              VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0, 0, nullptr, 0,
                              nullptr, 1, &toRead);

    if (!submitHudCommands())
        return QueueOperationResult::safe_failure;

    const VkResult idle = g_h.vk.QueueWaitIdle(g_h.queue);
    if (idle == VK_SUCCESS)
        return QueueOperationResult::complete;

    if (idle == VK_ERROR_DEVICE_LOST)
        return QueueOperationResult::safe_failure;

    char message[128];
    std::snprintf(message, sizeof(message),
                  "HUD: upload queue did not reach idle (%d); staging use is not yet safe",
                  static_cast<int>(idle));
    layer_log(message);

    return QueueOperationResult::pending_failure;
}

// Host-shared runtime directory
std::string hudDir() {
    (void)kat::safety::ensure_owned_directory("/tmp/katwalk");

    return "/tmp/katwalk";
}

// HUD frame input and laser event output
kat::HudFrameReader g_hudReader{"/tmp/katwalk/hud"};
kat::FrameOutput<KatLaser> g_laser_output{"/tmp/katwalk", "laser"};
uint32_t g_laserSeq = 0;

void openLaserShm() {
    if (g_laser_output.open())
        layer_log("HUD: laser output ready (katwalk/laser)");
}

bool g_laser_write_failed = false;

void laserEvent(uint32_t event, uint32_t button, float px, float py, uint32_t onPanel) {
    if (++g_laserSeq == 0)
        ++g_laserSeq;

    const KatLaser frame{g_laserSeq, event, button, px, py, onPanel};
    const bool written = g_laser_output.publish(frame);

    if (!written && !g_laser_write_failed)
        layer_log("HUD: laser output unavailable");
    else if (written && g_laser_write_failed)
        layer_log("HUD: laser output recovered");

    g_laser_write_failed = !written;
}

// Publish OpenXR head pose and yaw for the locomotion daemon.
kat::FrameOutput<KatPoses> g_poses_output{"/tmp/katwalk", "poses"};
KatPoses g_pose_frame{};
uint32_t g_posesSeq = 0;
bool g_pose_write_failed = false;

void openPosesShm() {
    if (g_poses_output.open())
        layer_log("HUD: poses output ready (katwalk/poses)");
}

void writeRow34(float* dst, const XrPosef& p) { // 3x4 [R|t], row-major
    float x = p.orientation.x;
    float y = p.orientation.y;
    float z = p.orientation.z;
    float w = p.orientation.w;
    dst[0] = 1 - 2 * (y * y + z * z);
    dst[1] = 2 * (x * y - w * z);
    dst[2] = 2 * (x * z + w * y);
    dst[3] = p.position.x;
    dst[4] = 2 * (x * y + w * z);
    dst[5] = 1 - 2 * (x * x + z * z);
    dst[6] = 2 * (y * z - w * x);
    dst[7] = p.position.y;
    dst[8] = 2 * (x * z - w * y);
    dst[9] = 2 * (y * z + w * x);
    dst[10] = 1 - 2 * (x * x + y * y);
    dst[11] = p.position.z;
}

void publishPoses(XrTime displayTime) {
    if (!g.nextLocateSpace || g_h.viewSpace == XR_NULL_HANDLE)
        return;

    XrSpaceLocation lv{XR_TYPE_SPACE_LOCATION};
    if (XR_FAILED(g.nextLocateSpace(g_h.viewSpace, g_h.localSpace, displayTime, &lv)))
        return;

    bool ok = (lv.locationFlags & required_pose_flags) == required_pose_flags;
    g_pose_frame.hmd_valid = ok ? 1u : 0u;
    if (ok) {
        writeRow34(g_pose_frame.hmd, lv.pose);
        // yaw with the same convention the OpenVR reader used: atan2(R02, R22)
        float x = lv.pose.orientation.x;
        float y = lv.pose.orientation.y;
        float z = lv.pose.orientation.z;
        float w = lv.pose.orientation.w;
        g_pose_frame.hmd_yaw_deg =
            std::atan2(2 * (x * z + w * y), 1 - 2 * (x * x + y * y)) * 180.f / 3.14159265f;
    }

    g_pose_frame.lctrl_valid = 0; // controller slots reserved; the daemon only needs yaw today
    g_pose_frame.rctrl_valid = 0;
    g_pose_frame.recenter_seq = g_recenterSeq.load(std::memory_order_relaxed);
    if (++g_posesSeq == 0)
        ++g_posesSeq;

    g_pose_frame.seq = g_posesSeq;
    const bool written = g_poses_output.publish(g_pose_frame);

    if (!written && !g_pose_write_failed)
        layer_log("HUD: pose output unavailable");
    else if (written && g_pose_write_failed)
        layer_log("HUD: pose output recovered");

    g_pose_write_failed = !written;
}

// Write an RGBA buffer to a binary PPM (P6, RGB) so it can be inspected off-headset.
bool writePPM(const std::string& path, const uint8_t* rgba, int w, int h, bool bgra) {
    kat::safety::UniqueFile f(std::fopen(path.c_str(), "wb"));
    if (!f || !rgba || w <= 0 || h <= 0)
        return false;

    const auto pixels =
        kat::safety::checked_mul(static_cast<std::size_t>(w), static_cast<std::size_t>(h));
    const auto bytes = kat::safety::checked_mul(pixels, std::size_t{4});
    (void)bytes;
    if (std::fprintf(f.get(), "P6\n%d %d\n255\n", w, h) < 0)
        return false;

    for (std::size_t i = 0; i < pixels; ++i) {
        const uint8_t* p = rgba + i * 4;
        uint8_t rgb[3];
        if (bgra) {
            rgb[0] = p[2];
            rgb[1] = p[1];
            rgb[2] = p[0];
        } else {
            rgb[0] = p[0];
            rgb[1] = p[1];
            rgb[2] = p[2];
        }

        if (std::fwrite(rgb, 1, 3, f.get()) != 3)
            return false;
    }

    if (std::fflush(f.get()) != 0)
        return false;

    return f.close() == 0;
}

QueueOperationResult saveReadbackPixels() {
    void* map = nullptr;
    if (g_h.vk.MapMemory(g_h.vkDevice, g_h.readbackMem, 0, KATWALK_HUD_BYTES, 0, &map) !=
        VK_SUCCESS)
        return QueueOperationResult::safe_failure;

    if (!map) {
        g_h.vk.UnmapMemory(g_h.vkDevice, g_h.readbackMem);
        return QueueOperationResult::safe_failure;
    }

    bool written = false;
    try {
        written = writePPM(hudDir() + "/hud-gpu.ppm", static_cast<const uint8_t*>(map),
                           KATWALK_HUD_W, KATWALK_HUD_H, g_h.bgra);
    } catch (...) {
        g_h.vk.UnmapMemory(g_h.vkDevice, g_h.readbackMem);
        return QueueOperationResult::safe_failure;
    }

    g_h.vk.UnmapMemory(g_h.vkDevice, g_h.readbackMem);
    if (written) {
        g_h.dumped = true;
        layer_log("HUD: wrote GPU readback dump hud-gpu.ppm");
    } else {
        layer_log("HUD: GPU readback dump could not be written");
    }

    return QueueOperationResult::complete;
}

// One-shot: copy the just-composited image back to the readback buffer and dump it to
// <katwalk>/hud-gpu.ppm, so the ACTUAL on-GPU result (not just our source pattern) can be
// inspected. img is in COLOR_ATTACHMENT_OPTIMAL on entry; we restore that layout for release.
QueueOperationResult readbackDump(VkImage img) {
    if (g_h.dumped || !g_h.readback || !g_h.vk.CmdCopyImageToBuffer) {
        g_h.dumped = true;
        return QueueOperationResult::complete;
    }

    if (!beginHudCommands())
        return QueueOperationResult::safe_failure;

    const auto toSrc = kat::hud_image_barrier(
        img, VK_ACCESS_TRANSFER_WRITE_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        VK_ACCESS_TRANSFER_READ_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    g_h.vk.CmdPipelineBarrier(
        g_h.cmd, VK_PIPELINE_STAGE_TRANSFER_BIT | VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, nullptr, 0, nullptr, 1, &toSrc);

    const auto region = kat::hud_copy_region(KATWALK_HUD_W, KATWALK_HUD_H);
    g_h.vk.CmdCopyImageToBuffer(g_h.cmd, img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, g_h.readback, 1,
                                &region);

    // Coherent memory needs no invalidate, but GPU writes must be visible to host reads.
    VkBufferMemoryBarrier hostRead{VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER};
    hostRead.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
    hostRead.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
    hostRead.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    hostRead.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    hostRead.buffer = g_h.readback;
    hostRead.offset = 0;
    hostRead.size = VK_WHOLE_SIZE;
    g_h.vk.CmdPipelineBarrier(g_h.cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                              0, 0, nullptr, 1, &hostRead, 0, nullptr);

    const auto back = kat::hud_image_barrier(
        img, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    g_h.vk.CmdPipelineBarrier(g_h.cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
                              VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0, 0, nullptr, 0,
                              nullptr, 1, &back);

    if (!submitHudCommands())
        return QueueOperationResult::safe_failure;

    const VkResult idle = g_h.vk.QueueWaitIdle(g_h.queue);
    if (idle == VK_ERROR_DEVICE_LOST)
        return QueueOperationResult::safe_failure;

    if (idle != VK_SUCCESS) {
        char message[128];
        std::snprintf(message, sizeof(message),
                      "HUD: readback queue did not reach idle (%d); retaining acquired image",
                      static_cast<int>(idle));
        layer_log(message);
        return QueueOperationResult::pending_failure;
    }

    return saveReadbackPixels();
}

// Called with g_hmtx held; preserve acquired/waited flags for cleanup on failure.
bool acquireHudImage(uint32_t& image_index) {
    if (!g.nextAcquireImage || !g.nextWaitImage || !g.nextReleaseImage) {
        g_h.failed = true;
        layer_log("HUD: swapchain image dispatch is incomplete; disabling HUD");
        return false;
    }

    XrSwapchainImageAcquireInfo acquire_info{XR_TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO};
    if (XR_FAILED(g.nextAcquireImage(g_h.swapchain, &acquire_info, &image_index))) {
        layer_log("HUD: acquireImage FAILED");
        return false;
    }

    g_h.swapchainImageAcquired = true;
    g_h.swapchainImageWaited = false;
    g_h.acquiredImageIndex = image_index;
    if (image_index >= g_h.images.size()) {
        g_h.failed = true;
        layer_log("HUD: runtime returned an out-of-range swapchain image index");
        return false;
    }

    XrSwapchainImageWaitInfo wait_info{XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO};
    wait_info.timeout = XR_INFINITE_DURATION;
    if (XR_FAILED(g.nextWaitImage(g_h.swapchain, &wait_info))) {
        g_h.failed = true;
        layer_log("HUD: waitImage FAILED - HUD disabled");
        return false;
    }

    g_h.swapchainImageWaited = true;

    return true;
}

bool refreshHudStaging(bool& needs_upload) {
    // Upload only when the content changes. The HUD is a regular-file ABI; use
    // positioned reads plus the seq_start/seq_end consistency check rather than
    // mmap so an overlay restart or file truncation cannot SIGBUS the render thread.
    // The reader keeps its descriptor and checks path identity periodically.
    needs_upload = !g_h.uploaded || g_h.pending_upload;
    if (g_h.stagingMap) {
        std::uint32_t sequence = 0;
        const std::span<std::byte> staging(reinterpret_cast<std::byte*>(g_h.stagingMap),
                                           KATWALK_HUD_BYTES);
        if (g_hudReader.read_new_frame(staging, sequence)) {
            if (g_h.bgra)
                for (size_t i = 0; i < KATWALK_HUD_BYTES; i += 4)
                    std::swap(g_h.stagingMap[i], g_h.stagingMap[i + 2]);
            if (!flushHudStaging()) {
                g_h.failed = true;
                layer_log("HUD: staging flush failed; disabling HUD uploads");
                return false;
            }

            g_h.pending_upload = true;
            needs_upload = true;
        }
    }

    return true;
}

// Called with g_hmtx held. A false result skips the HUD for this frame.
bool updateHudImage() {
    bool needs_upload = false;
    if (!refreshHudStaging(needs_upload))
        return false;

    if (!needs_upload)
        return true;

    uint32_t image_index = 0;
    if (!acquireHudImage(image_index))
        return false;

    const QueueOperationResult upload = uploadTo(g_h.images[image_index]);
    if (upload == QueueOperationResult::pending_failure) {
        g_h.failed = true;
        layer_log("HUD: upload completion is unconfirmed; retaining image and disabling HUD");
        return false;
    }

    if (upload == QueueOperationResult::safe_failure) {
        g_h.failed = true;
        layer_log("HUD: upload failed; disabling HUD");
        (void)releaseAcquiredSwapchainImage();
        return false;
    }

    if (std::getenv("KATWALK_HUD_DUMP")) {
        const QueueOperationResult dump = readbackDump(g_h.images[image_index]);
        if (dump == QueueOperationResult::pending_failure) {
            g_h.failed = true;
            layer_log("HUD: readback completion is unconfirmed; retaining image and disabling HUD");
            return false;
        }
        if (dump == QueueOperationResult::safe_failure) {
            g_h.dumped = true;
            layer_log("HUD: debug readback failed; dump disabled");
        }
    }

    if (!releaseAcquiredSwapchainImage()) {
        g_h.failed = true;
        layer_log("HUD: image release failed; disabling HUD and retaining cleanup state");
        return false;
    }

    g_h.uploaded = true;
    g_h.pending_upload = false;

    return true;
}

struct LaserHit {
    float x = -1.f;
    float y = -1.f;
    uint32_t on_panel = 0;
};

LaserHit intersectHudPanel(const XrPosef& panelW, const XrSpaceLocation& la) {
    // panel basis in world space
    XrVector3f ax = qrot(panelW.orientation, {1, 0, 0});
    XrVector3f ay = qrot(panelW.orientation, {0, 1, 0});
    XrVector3f an = qrot(panelW.orientation, {0, 0, 1});
    XrVector3f ro = la.pose.position;
    XrVector3f rd = qrot(la.pose.orientation, {0, 0, -1}); // aim ray = -Z
    XrVector3f rel{panelW.position.x - ro.x, panelW.position.y - ro.y, panelW.position.z - ro.z};
    float denom = rd.x * an.x + rd.y * an.y + rd.z * an.z;
    LaserHit hit_result;
    if (std::fabs(denom) > ray_parallel_epsilon) {
        float t = (rel.x * an.x + rel.y * an.y + rel.z * an.z) / denom;
        // In front of the hand, within reach.
        if (t > min_laser_distance_m && t < max_laser_distance_m) {
            XrVector3f hit{ro.x + rd.x * t - panelW.position.x, ro.y + rd.y * t - panelW.position.y,
                           ro.z + rd.z * t - panelW.position.z};
            float hw = g_cfg.width * 0.5f;
            float hh = hw * (float)KATWALK_HUD_H / (float)KATWALK_HUD_W;
            float u = hit.x * ax.x + hit.y * ax.y + hit.z * ax.z; // meters along panel X
            float v = hit.x * ay.x + hit.y * ay.y + hit.z * ay.z; // meters along panel Y (up)
            if (u >= -hw && u <= hw && v >= -hh && v <= hh) {
                hit_result.on_panel = 1;
                hit_result.x = (u / hw * 0.5f + 0.5f) * KATWALK_HUD_W;
                hit_result.y = (0.5f - v / hh * 0.5f) * KATWALK_HUD_H; // image y grows downward
            }
        }
    }

    return hit_result;
}

void updateHudDrag(bool sqz, uint32_t onPanel, const XrPosef& panelW, const XrSpaceLocation& la,
                   bool anchorOk, const XrSpaceLocation& locW) {
    // Hold grip to move the panel, then release to save its placement.
    if (sqz && !g_hand.lastSqz && onPanel && !g_hand.dragging && !g_cfg.locked) {
        // capture the panel pose relative to the pointing hand: panel = aim o dragOff
        XrQuaternionf qi = qconj(la.pose.orientation);
        XrVector3f d{panelW.position.x - la.pose.position.x, panelW.position.y - la.pose.position.y,
                     panelW.position.z - la.pose.position.z};
        g_hand.dragOff.orientation = qmul(qi, panelW.orientation);
        g_hand.dragOff.position = qrot(qi, d);
        g_hand.dragging = true;
        layer_log("HUD: drag start");
    } else if (!sqz && g_hand.lastSqz && g_hand.dragging) {
        g_hand.dragging = false;
        if (anchorOk) { // re-anchor: panel pose relative to the wrist, persisted to conf
            XrQuaternionf qi = qconj(locW.pose.orientation);
            XrVector3f d{panelW.position.x - locW.pose.position.x,
                         panelW.position.y - locW.pose.position.y,
                         panelW.position.z - locW.pose.position.z};
            XrVector3f off = qrot(qi, d);
            float rx;
            float ry;
            float rz;
            eulerXYZFromQuat(qmul(qi, panelW.orientation), rx, ry, rz);
            writeConfPose(off, rx, ry, rz);
        } else
            layer_log("HUD: drag end but wrist not tracked - placement NOT saved");
    }
}

// Called with g_hmtx held, after the panel's local-space pose is resolved.
void updateLaser(XrSession s, XrTime displayTime, const XrPosef& panelW, bool anchorOk,
                 const XrSpaceLocation& locW) {
    // Intersect the pointing hand's aim ray with the panel in local space.
    XrSpace aim = g_hand.aimSpace[pointing_hand_index()]; // opposite of the anchor hand
    if (aim == XR_NULL_HANDLE || !g.nextGetBool)
        return;

    XrSpaceLocation la{XR_TYPE_SPACE_LOCATION};
    if (XR_FAILED(g.nextLocateSpace(aim, g_h.localSpace, displayTime, &la)) ||
        (la.locationFlags & required_pose_flags) != required_pose_flags)
        return;
    const LaserHit hit = intersectHudPanel(panelW, la);
    const float px = hit.x;
    const float py = hit.y;
    const uint32_t onPanel = hit.on_panel;
    // buttons of the pointing hand (reading our own set consumes nothing from the game)
    auto getb = [&](XrAction a) {
        XrActionStateGetInfo gi{XR_TYPE_ACTION_STATE_GET_INFO};
        gi.action = a;
        gi.subactionPath = g_hand.hands[pointing_hand_index()];
        XrActionStateBoolean st{XR_TYPE_ACTION_STATE_BOOLEAN};

        return XR_SUCCEEDED(g.nextGetBool(s, &gi, &st)) && st.isActive && st.currentState;
    };
    bool trig = getb(g_hand.trigBool);
    bool sqz = getb(g_hand.sqzBool);
    if (trig != g_hand.lastTrig)
        laserEvent(trig ? KATWALK_LASER_DOWN : KATWALK_LASER_UP, KATWALK_BTN_TRIGGER, px, py,
                   onPanel);
    else if (sqz != g_hand.lastSqz)
        laserEvent(sqz ? KATWALK_LASER_DOWN : KATWALK_LASER_UP, KATWALK_BTN_GRIP, px, py, onPanel);
    else if (onPanel)
        laserEvent(KATWALK_LASER_MOVE, KATWALK_BTN_TRIGGER, px, py, onPanel);

    updateHudDrag(sqz, onPanel, panelW, la, anchorOk, locW);

    g_hand.lastTrig = trig;
    g_hand.lastSqz = sqz;
    static uint32_t ldbg = 0; // 1/s: is the ray/button pipeline alive at all?
    if ((ldbg++ % diagnostic_interval_frames) == 0) {
        char m[128];
        std::snprintf(m, sizeof m,
                      "HUD: laser aim_ok=1 on_panel=%u px=%.0f,%.0f trig=%d sqz=%d seq=%u", onPanel,
                      px, py, (int)trig, (int)sqz, g_laserSeq);
        layer_log(m);
    }
}

// Visibility is evaluated under g_hmtx, before resolving the local-space panel.
bool updateHudVisibility(XrSpace grip, XrTime displayTime) {
    XrSpaceLocation loc{XR_TYPE_SPACE_LOCATION};
    if (XR_FAILED(g.nextLocateSpace(grip, g_h.viewSpace, displayTime, &loc)))
        return false;

    bool tracked = (loc.locationFlags & required_pose_flags) == required_pose_flags;

    bool target = g_hand.visible;
    XrPosef panel{};
    if (tracked) {
        // panel pose = grip pose composed with the configured forearm offset (in VIEW space)
        XrQuaternionf qoff = qeulerXYZ(g_cfg.rotdeg[0], g_cfg.rotdeg[1], g_cfg.rotdeg[2]);
        panel.orientation = qmul(loc.pose.orientation, qoff);
        XrVector3f o = qrot(loc.pose.orientation, {g_cfg.off[0], g_cfg.off[1], g_cfg.off[2]});
        panel.position = {loc.pose.position.x + o.x, loc.pose.position.y + o.y,
                          loc.pose.position.z + o.z};

        // facing gate: show when the panel's front (+Z) points at the face (VIEW-space origin)
        float dist =
            std::sqrt(panel.position.x * panel.position.x + panel.position.y * panel.position.y +
                      panel.position.z * panel.position.z);
        XrVector3f n = qrot(panel.orientation, {0, 0, 1});
        float facing = 0.f;
        if (dist > min_facing_distance_m)
            facing =
                -(n.x * panel.position.x + n.y * panel.position.y + n.z * panel.position.z) / dist;
        if (facing > g_cfg.faceShow && dist < g_cfg.maxDist)
            target = true;
        else if (facing < g_cfg.faceHide || dist > g_cfg.maxDist + 0.10f)
            target = false;
        // between the thresholds: keep the current decision (hysteresis)
    }
    // a lost pose keeps the last decision; gate flips only after `hold` consistent frames
    if (target != g_hand.visible) {
        if (++g_hand.holdCnt >= g_cfg.hold) {
            g_hand.visible = target;
            g_hand.holdCnt = 0;
        }
    } else
        g_hand.holdCnt = 0;
    if (g_hand.dragging) {
        g_hand.visible = true;
        g_hand.holdCnt = 0;
    } // never hide mid-drag

    // Periodic visibility diagnostics.
    static uint32_t dbgN = 0;
    if ((dbgN++ % diagnostic_interval_frames) == 0) {
        char m[192];
        std::snprintf(
            m, sizeof m,
            "HUD: gate flags=0x%llx tracked=%d visible=%d always=%d pos=%.2f,%.2f,%.2f syncs/s=%u",
            (unsigned long long)loc.locationFlags, (int)tracked, (int)g_hand.visible, g_cfg.always,
            panel.position.x, panel.position.y, panel.position.z,
            g_syncCalls.exchange(0, std::memory_order_relaxed));
        layer_log(m);
    }

    if (!(g_hand.visible || g_cfg.always || g_hand.dragging) || (!tracked && !g_hand.dragging))
        return false;

    return true;
}

bool locateHudPanel(XrSpace grip, XrTime displayTime, XrSpaceLocation& locW, bool& anchorOk,
                    XrPosef& panelW) {
    // Submit the panel in local space so runtime reprojection uses its world pose.
    anchorOk = XR_SUCCEEDED(g.nextLocateSpace(grip, g_h.localSpace, displayTime, &locW)) &&
               (locW.locationFlags & required_pose_flags) == required_pose_flags;
    if (!anchorOk && !g_hand.dragging)
        return false;

    XrQuaternionf qoffW = qeulerXYZ(g_cfg.rotdeg[0], g_cfg.rotdeg[1], g_cfg.rotdeg[2]);
    if (anchorOk) {
        panelW.orientation = qmul(locW.pose.orientation, qoffW);
        XrVector3f oW = qrot(locW.pose.orientation, {g_cfg.off[0], g_cfg.off[1], g_cfg.off[2]});
        panelW.position = {locW.pose.position.x + oW.x, locW.pose.position.y + oW.y,
                           locW.pose.position.z + oW.z};
    }

    if (g_hand.dragging) { // panel rides the pointing hand while grip is held
        XrSpace aimD = g_hand.aimSpace[pointing_hand_index()];
        XrSpaceLocation lad{XR_TYPE_SPACE_LOCATION};
        if (aimD != XR_NULL_HANDLE &&
            XR_SUCCEEDED(g.nextLocateSpace(aimD, g_h.localSpace, displayTime, &lad)) &&
            (lad.locationFlags & required_pose_flags) == required_pose_flags) {
            panelW.orientation = qmul(lad.pose.orientation, g_hand.dragOff.orientation);
            XrVector3f dp = qrot(lad.pose.orientation, g_hand.dragOff.position);
            panelW.position = {lad.pose.position.x + dp.x, lad.pose.position.y + dp.y,
                               lad.pose.position.z + dp.z};
        } else if (!anchorOk)
            return false; // neither hand located this frame
    }

    return true;
}

void makeHudQuad(const XrPosef& panelW, PreparedFrame& out) {
    out.has_quad = true;
    XrCompositionLayerQuad& quad = out.quad;
    quad = XrCompositionLayerQuad{XR_TYPE_COMPOSITION_LAYER_QUAD};
    quad.layerFlags = XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT;
    quad.space = g_h.localSpace; // world space (see localSpace comment)
    quad.eyeVisibility = XR_EYE_VISIBILITY_BOTH;
    quad.subImage.swapchain = g_h.swapchain;
    quad.subImage.imageRect.offset = {0, 0};
    quad.subImage.imageRect.extent = {KATWALK_HUD_W, KATWALK_HUD_H};
    quad.subImage.imageArrayIndex = 0;
    quad.pose = panelW; // world-space panel pose riding the grip
    quad.size = {g_cfg.width, g_cfg.width * (float)KATWALK_HUD_H / (float)KATWALK_HUD_W};

    static uint64_t submitted = 0;
    if (submitted == 0) {
        char m[160];
        std::snprintf(m, sizeof m,
                      "HUD: FIRST quad returned (space=LOCAL pos %.2f %.2f %.2f size %.2fx%.2f m)",
                      quad.pose.position.x, quad.pose.position.y, quad.pose.position.z,
                      quad.size.width, quad.size.height);
        layer_log(m);
    }

    if ((++submitted % submission_report_frames) ==
        0) { // ~ every 5-10 s: confirms it keeps submitting
        char m[64];
        std::snprintf(m, sizeof m, "HUD: %llu quads submitted so far",
                      (unsigned long long)submitted);
        layer_log(m);
    }
}

void destroyLocked() {
    destroySessionState(false);
    for (int hand = 0; hand < hand_count; ++hand) {
        if (g_hand.gripSpace[hand] && g.nextDestroySpace)
            (void)g.nextDestroySpace(g_hand.gripSpace[hand]);
        if (g_hand.aimSpace[hand] && g.nextDestroySpace)
            (void)g.nextDestroySpace(g_hand.aimSpace[hand]);
        g_hand.gripSpace[hand] = XR_NULL_HANDLE;
        g_hand.aimSpace[hand] = XR_NULL_HANDLE;
    }
    g_hand.attached = false;
    g_hand.visible = false;
    g_hand.holdCnt = 0;
    g_hand.lastTrig = false;
    g_hand.lastSqz = false;
    g_hand.dragging = false;
    g_hand.dragOff = {};
}

void destroy() {
    std::lock_guard<std::mutex> lk(g_hmtx);
    destroyLocked();
}

void destroyInstance() {
    std::lock_guard<std::mutex> lk(g_hmtx);
    destroyLocked();
    if (g_hand.actionSet && g.nextDestroyActionSet)
        (void)g.nextDestroyActionSet(g_hand.actionSet);
    g_hand = HandState{};
    g_hudReader.close();
    g_laser_output.close();
    g_poses_output.close();
    g_pose_frame = {};
    g_laser_write_failed = false;
    g_pose_write_failed = false;
}

// Called from xrEndFrame: fills out with a quad layer to append this frame.
void prepareFrame(XrSession s, XrTime displayTime, PreparedFrame& out) {
    std::lock_guard<std::mutex> lk(g_hmtx);
    if (s != g_h.session)
        return;

    (void)ensurePoseSpaces(s);
    publishPoses(displayTime); // HMD pose/yaw for the daemon - even while the panel is hidden

    if (!g_h.vkOk || g_h.failed)
        return;

    if (!g_h.inited && !init(s)) {
        layer_log("HUD: partial initialization failed; releasing all acquired resources");
        destroySessionState(true);
        return;
    }

    if ((g_cfgPoll++ % config_poll_frames) == 0)
        loadCfg(); // live placement tuning (~1 Hz check)

    // Determine wrist visibility from the hand pose relative to the head.
    XrSpace grip = g_hand.gripSpace[anchor_hand_index()];
    if (!g_hand.attached || grip == XR_NULL_HANDLE || !g.nextLocateSpace)
        return;

    if (!updateHudVisibility(grip, displayTime))
        return;

    XrSpaceLocation locW{XR_TYPE_SPACE_LOCATION};
    bool anchorOk = false;
    XrPosef panelW{};
    if (!locateHudPanel(grip, displayTime, locW, anchorOk, panelW))
        return;

    if (!updateHudImage())
        return;

    updateLaser(s, displayTime, panelW, anchorOk, locW);

    makeHudQuad(panelW, out);
}

} // namespace hud

// OpenXR entry points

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
            char m[128];
            std::snprintf(m, sizeof m, "HUD: endFrame app_layers=%u type0=%d + quad -> res=%d",
                          frameEndInfo->layerCount,
                          frameEndInfo->layerCount ? (int)frameEndInfo->layers[0]->type : -1,
                          (int)res);
            layer_log(m);
        }

        return res;
    }

    if (dbg && frameEndInfo) {
        char m[128];
        std::snprintf(m, sizeof m, "HUD: endFrame app_layers=%u NO quad appended",
                      frameEndInfo->layerCount);
        layer_log(m);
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

    // create the instance further down the chain
    XrApiLayerCreateInfo nextLayerInfo = *layerInfo;
    nextLayerInfo.nextInfo = nextInfo->next;
    XrResult r = nextInfo->nextCreateApiLayerInstance(info, &nextLayerInfo, instance);
    if (XR_FAILED(r))
        return r;

    // build our dispatch from the next layer/runtime's resolver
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
    // HUD composition-layer path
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
    // hand anchor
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
