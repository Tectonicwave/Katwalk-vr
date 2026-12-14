#define XR_NO_PROTOTYPES
#include "openxr_loader_negotiation.h"
#include "movement_input.hpp"

#include <array>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <limits>
#include <thread>
#include <dlfcn.h>

namespace {
#define CHECK(condition)                                                                           \
    do {                                                                                           \
        if (!(condition)) {                                                                        \
            std::cerr << __LINE__ << ": " << #condition << '\n';                                   \
            std::exit(1);                                                                          \
        }                                                                                          \
    } while (false)

using movement::Clock;
using namespace std::chrono_literals;
namespace fs = std::filesystem;

struct Fixture {
    fs::path directory;
    movement::SearchPaths paths;

    Fixture() {
        auto pattern = fs::absolute("build/input-test-XXXXXX").string();
        CHECK(mkdtemp(pattern.data()));
        directory = pattern;
        fs::create_directory(directory / "katwalk");
        paths = {(directory / "katwalk/input").string(), (directory / "second").string(),
                 (directory / "third").string()};
        CHECK(setenv("XDG_RUNTIME_DIR", directory.c_str(), 1) == 0);
    }

    ~Fixture() {
        fs::remove_all(directory);
    }
};

void packet(const std::string& path, float x, float y, uint32_t flags, uint32_t seq,
            bool extra = false) {
    std::array<uint32_t, 4> words{};
    std::memcpy(&words[0], &x, 4);
    std::memcpy(&words[1], &y, 4);
    words[2] = flags;
    words[3] = seq;
    std::ofstream file(path, std::ios::binary | std::ios::trunc);
    for (auto word : words)
        for (unsigned i = 0; i < 4; ++i)
            file.put(static_cast<char>((word >> (8 * i)) & 0xff));
    if (extra)
        file.put('x');
    file.close();
    CHECK(file.good());
}

void reader_tests(Fixture& fixture) {
    movement::InputReader reader;
    const auto& paths = fixture.paths;
    const auto t = Clock::now();
    packet(paths[2], .8f, -.9f, 0, 1);
    CHECK(!reader.sample(paths, t));
    packet(paths[2], .8f, -.9f, 0, 2);
    auto result = reader.sample(paths, t + 1ms);
    CHECK(result && result->x == .8f && result->y == -.9f);
    packet(paths[1], -.6f, .2f, 0, 5);
    CHECK(!reader.sample(paths, t + 2ms));
    packet(paths[1], -.6f, .2f, 0, 6);
    CHECK(reader.sample(paths, t + 3ms)->x == -.6f);
    packet(paths[0], .4f, .1f, 0, 0xffffffffu);
    CHECK(!reader.sample(paths, t + 4ms));
    packet(paths[0], .4f, .1f, 0, 0);
    CHECK(reader.sample(paths, t + 5ms)->x == .4f);
    CHECK(reader.sample(paths, t + 105ms));
    CHECK(!reader.sample(paths, t + 106ms));
    packet(paths[0], .7f, .1f, 0, 1);
    CHECK(!reader.sample(paths, t + 300ms)); // no observed liveness during gap
    packet(paths[0], .7f, .1f, 0, 2);
    CHECK(reader.sample(paths, t + 301ms));
    packet(paths[0], .1f, .1f, 0, 2);
    CHECK(!reader.sample(paths, t + 302ms));
    packet(paths[0], .1f, .1f, 0, 1);
    CHECK(!reader.sample(paths, t + 303ms));
    packet(paths[0], .1f, .1f, 0, 2);
    CHECK(reader.sample(paths, t + 304ms));
    packet(paths[0], .8f, .8f, 0x80000000u, 3);
    CHECK(!reader.sample(paths, t + 305ms));
    packet(paths[0], std::numeric_limits<float>::infinity(), .2f, 0, 4);
    CHECK(!reader.sample(paths, t + 306ms));
    packet(paths[0], .2f, std::numeric_limits<float>::quiet_NaN(), 0, 5);
    CHECK(!reader.sample(paths, t + 307ms));
    packet(paths[0], 1.1f, .2f, 0, 6);
    CHECK(!reader.sample(paths, t + 308ms));
    packet(paths[0], .2f, .2f, 0, 7, true);
    CHECK(!reader.sample(paths, t + 309ms));
    std::ofstream(paths[0], std::ios::trunc).put('x');
    CHECK(!reader.sample(paths, t + 310ms));
    fs::remove(paths[0]);
    fs::create_symlink(paths[1], paths[0]);
    CHECK(!reader.sample(paths, t + 311ms));
    fs::remove(paths[0]);
    CHECK(!reader.sample(paths, t + 312ms));
    packet(paths[1], .3f, .4f, 0, 7);
    CHECK(reader.sample(paths, t + 313ms));
    fs::remove(paths[1]);
    fs::remove(paths[2]);
}

int tokens[6];
const auto instance = reinterpret_cast<XrInstance>(&tokens[0]);
const auto session = reinterpret_cast<XrSession>(&tokens[1]);
const auto action = reinterpret_cast<XrAction>(&tokens[2]);
XrVector2f controller{.25f, -.9f};
float scalar = .25f;
XrBool32 active = XR_TRUE;
XrResult action_result = XR_SUCCESS;
XrResult sync_result = XR_SUCCESS;
XrResult destroy_result = XR_SUCCESS;
uint32_t source_count = 1;
bool count_changed = false;
XrPath source = 10;
int enumerate_calls = 0;
const char* source_text = "/user/hand/left/input/thumbstick";

XrResult XRAPI_CALL create_session(XrInstance handle, const XrSessionCreateInfo*, XrSession* out) {
    CHECK(handle == instance);
    *out = session;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL destroy_session(XrSession handle) {
    CHECK(handle == session);
    return destroy_result;
}

XrResult XRAPI_CALL destroy_instance(XrInstance handle) {
    CHECK(handle == instance);
    return XR_SUCCESS;
}

XrResult XRAPI_CALL sync(XrSession handle, const XrActionsSyncInfo*) {
    CHECK(handle == session);
    return sync_result;
}

XrResult XRAPI_CALL vector_state(XrSession handle, const XrActionStateGetInfo* info,
                                 XrActionStateVector2f* state) {
    CHECK(handle == session && info->action == action);
    state->currentState = controller;
    state->isActive = active;
    state->changedSinceLastSync = XR_FALSE;
    state->lastChangeTime = 123;
    return action_result;
}

XrResult XRAPI_CALL float_state(XrSession handle, const XrActionStateGetInfo* info,
                                XrActionStateFloat* state) {
    CHECK(handle == session && info->action == action);
    state->currentState = scalar;
    state->isActive = active;
    state->changedSinceLastSync = XR_TRUE;
    state->lastChangeTime = 456;
    return action_result;
}

XrResult XRAPI_CALL enumerate(XrSession handle, const XrBoundSourcesForActionEnumerateInfo* info,
                              uint32_t capacity, uint32_t* count, XrPath* paths) {
    CHECK(handle == session && info->action == action);
    ++enumerate_calls;
    *count = capacity && count_changed ? 2 : source_count;
    if (!capacity)
        return XR_SUCCESS;
    if (*count > capacity)
        return XR_ERROR_SIZE_INSUFFICIENT;
    if (*count)
        *paths = source;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL stringify(XrInstance handle, XrPath path, uint32_t capacity, uint32_t* count,
                              char* buffer) {
    CHECK(handle == instance);
    const char* name = path == 1    ? "/user/hand/left"
                       : path == 2  ? "/user/hand/right"
                       : path == 10 ? source_text
                                    : nullptr;
    if (!name)
        return XR_ERROR_PATH_INVALID;
    *count = static_cast<uint32_t>(std::strlen(name) + 1);
    if (*count > capacity)
        return XR_ERROR_SIZE_INSUFFICIENT;
    std::memcpy(buffer, name, *count);
    return XR_SUCCESS;
}

XrResult XRAPI_CALL downstream(XrInstance handle, const char* name, PFN_xrVoidFunction* out) {
    CHECK(handle == instance);
#define MAP(command, fn)                                                                           \
    if (std::strcmp(name, command) == 0) {                                                         \
        *out = reinterpret_cast<PFN_xrVoidFunction>(fn);                                           \
        return XR_SUCCESS;                                                                         \
    }
    MAP("xrCreateSession", create_session)
    MAP("xrDestroySession", destroy_session)
    MAP("xrDestroyInstance", destroy_instance)
    MAP("xrSyncActions", sync)
    MAP("xrGetActionStateVector2f", vector_state)
    MAP("xrGetActionStateFloat", float_state)
    MAP("xrEnumerateBoundSourcesForAction", enumerate)
    MAP("xrPathToString", stringify)
#undef MAP
    *out = nullptr;
    return XR_ERROR_FUNCTION_UNSUPPORTED;
}

XrResult XRAPI_CALL create_instance(const XrInstanceCreateInfo*, const XrApiLayerCreateInfo* info,
                                    XrInstance* out) {
    CHECK(info->nextInfo == nullptr);
    *out = instance;
    return XR_SUCCESS;
}

template <class T> T get(const XrNegotiateApiLayerRequest& layer, const char* name) {
    PFN_xrVoidFunction fn = nullptr;
    CHECK(layer.getInstanceProcAddr(instance, name, &fn) == XR_SUCCESS && fn);
    return reinterpret_cast<T>(fn);
}

void integration(Fixture& fixture, const char* library) {
    void* so = dlopen(library, RTLD_NOW | RTLD_LOCAL);
    CHECK(so);
    auto negotiate = reinterpret_cast<PFN_xrNegotiateLoaderApiLayerInterface>(
        dlsym(so, "xrNegotiateLoaderApiLayerInterface"));
    CHECK(negotiate);
    constexpr char name[] = "XR_APILAYER_KATWALK_loader_candidate";
    XrNegotiateLoaderInfo loader{XR_LOADER_INTERFACE_STRUCT_LOADER_INFO,
                                 XR_LOADER_INFO_STRUCT_VERSION,
                                 sizeof(loader),
                                 1,
                                 1,
                                 XR_MAKE_VERSION(1, 0, 0),
                                 XR_CURRENT_API_VERSION};
    XrNegotiateApiLayerRequest layer{};
    layer.structType = XR_LOADER_INTERFACE_STRUCT_API_LAYER_REQUEST;
    layer.structVersion = XR_API_LAYER_INFO_STRUCT_VERSION;
    layer.structSize = sizeof(layer);
    CHECK(negotiate(&loader, name, &layer) == XR_SUCCESS);

    XrApiLayerNextInfo link{};
    link.structType = XR_LOADER_INTERFACE_STRUCT_API_LAYER_NEXT_INFO;
    link.structVersion = XR_API_LAYER_NEXT_INFO_STRUCT_VERSION;
    link.structSize = sizeof(link);
    std::strcpy(link.layerName, name);
    link.nextGetInstanceProcAddr = downstream;
    link.nextCreateApiLayerInstance = create_instance;
    XrApiLayerCreateInfo chain{};
    chain.structType = XR_LOADER_INTERFACE_STRUCT_API_LAYER_CREATE_INFO;
    chain.structVersion = XR_API_LAYER_CREATE_INFO_STRUCT_VERSION;
    chain.structSize = sizeof(chain);
    chain.nextInfo = &link;
    XrInstanceCreateInfo ci{};
    ci.type = XR_TYPE_INSTANCE_CREATE_INFO;
    XrInstance out = XR_NULL_HANDLE;
    CHECK(layer.createApiLayerInstance(&ci, &chain, &out) == XR_SUCCESS && out == instance);

    auto create = get<PFN_xrCreateSession>(layer, "xrCreateSession");
    auto destroy = get<PFN_xrDestroySession>(layer, "xrDestroySession");
    auto synchronize = get<PFN_xrSyncActions>(layer, "xrSyncActions");
    auto vector = get<PFN_xrGetActionStateVector2f>(layer, "xrGetActionStateVector2f");
    auto floating = get<PFN_xrGetActionStateFloat>(layer, "xrGetActionStateFloat");
    auto destroy_owner = get<PFN_xrDestroyInstance>(layer, "xrDestroyInstance");
    CHECK(get<PFN_xrEnumerateBoundSourcesForAction>(layer, "xrEnumerateBoundSourcesForAction") ==
          enumerate);
    XrSessionCreateInfo si{};
    si.type = XR_TYPE_SESSION_CREATE_INFO;
    XrSession created = XR_NULL_HANDLE;
    CHECK(create(instance, &si, &created) == XR_SUCCESS && created == session);
    XrActionsSyncInfo sync_info{};
    sync_info.type = XR_TYPE_ACTIONS_SYNC_INFO;
    XrActionStateGetInfo info{};
    info.type = XR_TYPE_ACTION_STATE_GET_INFO;
    info.action = action;
    XrActionStateVector2f v{};
    v.type = XR_TYPE_ACTION_STATE_VECTOR2F;
    XrActionStateFloat f{};
    f.type = XR_TYPE_ACTION_STATE_FLOAT;
    const auto& path = fixture.paths[0];
    const auto query = [&] {
        CHECK(vector(session, &info, &v) == action_result);
        CHECK(v.changedSinceLastSync == XR_FALSE && v.lastChangeTime == 123);
        return v.currentState.x;
    };
    const auto refresh = [&] { CHECK(synchronize(session, &sync_info) == sync_result); };
    packet(path, -.8f, .9f, 0, 10);
    refresh();
    CHECK(query() == .25f);
    packet(path, -.8f, .9f, 0, 11);
    refresh();
    CHECK(query() == -.8f && v.currentState.y == -.9f); // tie retains controller
    CHECK(query() == -.8f);
    info.subactionPath = 1;
    CHECK(query() == -.8f);
    info.subactionPath = 2;
    CHECK(query() == .25f);
    info.subactionPath = XR_NULL_PATH;
    for (const char* invalid :
         {"/user/hand/right/input/thumbstick", "/user/hand/left/input/thumbstick/click",
          "/user/hand/left/input/trigger/value", "/user/hand/left/input/trackpad/x",
          "/user/hand/left/input/joystick_extra"}) {
        source_text = invalid;
        CHECK(query() == .25f);
    }
    for (const char* valid : {"/user/hand/left/input/joystick", "/user/hand/left/input/trackpad"}) {
        source_text = valid;
        CHECK(query() == -.8f);
    }
    source_count = 2;
    CHECK(query() == .25f);
    source_count = 0;
    CHECK(query() == .25f);
    source_count = 1;
    count_changed = true;
    CHECK(query() == .25f);
    count_changed = false;
    source = 999;
    CHECK(query() == .25f);
    source = 10;
    active = XR_FALSE;
    const int previous = enumerate_calls;
    CHECK(query() == .25f && v.isActive == XR_FALSE && enumerate_calls == previous);
    active = XR_TRUE;
    action_result = XR_ERROR_RUNTIME_FAILURE;
    CHECK(query() == .25f && enumerate_calls == previous);
    action_result = XR_SUCCESS;
    source_text = "/user/hand/left/input/thumbstick/x";
    CHECK(floating(session, &info, &f) == XR_SUCCESS && f.currentState == -.8f);
    source_text = "/user/hand/left/input/thumbstick/y";
    CHECK(floating(session, &info, &f) == XR_SUCCESS && f.currentState == .9f);
    CHECK(f.changedSinceLastSync == XR_TRUE && f.lastChangeTime == 456);
    scalar = -1;
    CHECK(floating(session, &info, &f) == XR_SUCCESS && f.currentState == -1);
    scalar = .25f;
    source_text = "/user/hand/left/input/thumbstick";
    CHECK(floating(session, &info, &f) == XR_SUCCESS && f.currentState == .25f);

    // The producer can change between sync calls; the snapshot stays consistent.
    packet(path, .7f, .2f, 0, 12);
    CHECK(query() == -.8f);
    refresh();
    CHECK(query() == .7f);
    packet(path, .9f, .9f, 0x80000000u, 13);
    refresh();
    CHECK(query() == .25f);
    packet(path, .7f, .2f, 0, 14);
    refresh();
    CHECK(query() == .25f);
    packet(path, .7f, .2f, 0, 15);
    refresh();
    CHECK(query() == .7f);
    sync_result = XR_SESSION_NOT_FOCUSED;
    refresh();
    CHECK(query() == .25f);
    sync_result = XR_SUCCESS;
    packet(path, .7f, .2f, 0, 16);
    refresh();
    packet(path, .7f, .2f, 0, 17);
    refresh();
    CHECK(query() == .7f);
    std::this_thread::sleep_for(110ms);
    CHECK(query() == .25f); // safety expiry without another sync

    destroy_result = XR_ERROR_RUNTIME_FAILURE;
    CHECK(destroy(session) == destroy_result);
    CHECK(query() == .25f);
    destroy_result = XR_SUCCESS;
    CHECK(destroy(session) == XR_SUCCESS);
    CHECK(vector(session, &info, &v) == XR_ERROR_HANDLE_INVALID);
    CHECK(create(instance, &si, &created) == XR_SUCCESS);
    CHECK(query() == .25f);
    CHECK(destroy_owner(instance) == XR_SUCCESS);
    CHECK(vector(session, &info, &v) == XR_ERROR_HANDLE_INVALID);
    CHECK(dlclose(so) == 0);
}
} // namespace

int main(int argc, char** argv) {
    CHECK(argc == 2);
    Fixture fixture;
    reader_tests(fixture);
    std::cout << "PASS packet format, priority, malformed inputs, sequence and freshness\n";
    integration(fixture, argv[1]);
    std::cout << "PASS movement interception, bindings, merge and session lifecycle\n";
}
