#pragma once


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
    layer_logf(160, "HUD: conf reloaded  hand=%d off=%.3f,%.3f,%.3f rot=%.0f,%.0f,%.0f w=%.2f "
                  "face=%.2f/%.2f always=%d",
                  c.hand, c.off[0], c.off[1], c.off[2], c.rotdeg[0], c.rotdeg[1], c.rotdeg[2],
                  c.width, c.faceShow, c.faceHide, c.always);
}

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
    layer_logf(128, "HUD: drag saved  offset=%.3f,%.3f,%.3f rot=%.0f,%.0f,%.0f", off.x,
                  off.y, off.z, rx, ry, rz);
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
        layer_logf(160, "HUD: suggest with buttons REJECTED for %s (res=%d) - retrying poses-only",
                      prof, (int)res);
            v.assign(sb->suggestedBindings, sb->suggestedBindings + sb->countSuggestedBindings);
        v.insert(v.end(), poses.begin(), poses.end());
        nsb.countSuggestedBindings = (uint32_t)v.size();
        nsb.suggestedBindings = v.data();
        res = g.nextSuggest(instance, &nsb);
            if (XR_FAILED(res)) {
            layer_log("HUD: poses-only also rejected - no HUD input on this profile");
            res = g.nextSuggest(instance, sb);
        }
    } else {
        layer_logf(128, "HUD: bindings accepted for %s", prof);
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

