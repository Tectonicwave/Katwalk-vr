#define XR_NO_PROTOTYPES
#include "openxr_loader_negotiation.h"
#include "pose_record.hpp"
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <limits>
#include <dlfcn.h>

namespace {
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        if (!(x)) {                                                                                \
            std::cerr << __LINE__ << ": " << #x << '\n';                                           \
            std::exit(1);                                                                          \
        }                                                                                          \
    } while (false)
namespace fs = std::filesystem;

int tokens[4];
const auto instance = reinterpret_cast<XrInstance>(&tokens[0]);
const auto session = reinterpret_cast<XrSession>(&tokens[1]);
const auto local = reinterpret_cast<XrSpace>(&tokens[2]);
const auto view = reinterpret_cast<XrSpace>(&tokens[3]);
int create_calls = 0, destroy_space_calls = 0, wait_calls = 0, locate_calls = 0;
XrResult wait_result = XR_SUCCESS, session_result = XR_SUCCESS;
bool fail_view = false, valid = true, bad_quaternion = false, fail_locate = false;
XrStructureType event_type = XR_TYPE_UNKNOWN;
XrReferenceSpaceType event_space = XR_REFERENCE_SPACE_TYPE_LOCAL;
XrSessionState event_state = XR_SESSION_STATE_STOPPING;
XrTime event_time = 1000;

XrResult XRAPI_CALL create_space(XrSession s, const XrReferenceSpaceCreateInfo* info,
                                 XrSpace* out) {
    CHECK(s == session && info->type == XR_TYPE_REFERENCE_SPACE_CREATE_INFO);
    CHECK(info->poseInReferenceSpace.orientation.w == 1);
    CHECK(info->poseInReferenceSpace.position.x == 0);
    ++create_calls;
    if (info->referenceSpaceType == XR_REFERENCE_SPACE_TYPE_LOCAL)
        *out = local;
    else {
        CHECK(info->referenceSpaceType == XR_REFERENCE_SPACE_TYPE_VIEW);
        if (fail_view)
            return XR_ERROR_RUNTIME_FAILURE;
        *out = view;
    }
    return XR_SUCCESS;
}

XrResult XRAPI_CALL destroy_space(XrSpace s) {
    CHECK(s == local);
    ++destroy_space_calls;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL locate(XrSpace s, XrSpace base, XrTime t, XrSpaceLocation* out) {
    CHECK(s == view && base == local && t == 1001);
    ++locate_calls;
    if (fail_locate)
        return XR_ERROR_RUNTIME_FAILURE;
    out->locationFlags =
        valid ? XR_SPACE_LOCATION_POSITION_VALID_BIT | XR_SPACE_LOCATION_ORIENTATION_VALID_BIT : 0;
    out->pose.position = {1, 2, -3};
    const float half = std::sqrt(.5f);
    out->pose.orientation = {0, -half, 0, half};
    if (bad_quaternion)
        out->pose.orientation.w = std::numeric_limits<float>::quiet_NaN();
    return XR_SUCCESS;
}

XrResult XRAPI_CALL wait_frame(XrSession s, const XrFrameWaitInfo*, XrFrameState* out) {
    CHECK(s == session);
    ++wait_calls;
    out->predictedDisplayTime = 1001;
    out->predictedDisplayPeriod = 10;
    out->shouldRender = XR_FALSE;
    return wait_result;
}

XrResult XRAPI_CALL poll(XrInstance i, XrEventDataBuffer* out) {
    CHECK(i == instance);
    if (event_type == XR_TYPE_UNKNOWN)
        return XR_EVENT_UNAVAILABLE;
    if (event_type == XR_TYPE_EVENT_DATA_REFERENCE_SPACE_CHANGE_PENDING) {
        XrEventDataReferenceSpaceChangePending e{};
        e.type = event_type;
        e.session = session;
        e.referenceSpaceType = event_space;
        e.changeTime = event_time;
        std::memcpy(out, &e, sizeof(e));
    } else {
        XrEventDataSessionStateChanged e{};
        e.type = event_type;
        e.session = session;
        e.state = event_state;
        std::memcpy(out, &e, sizeof(e));
    }
    event_type = XR_TYPE_UNKNOWN;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL create_session(XrInstance i, const XrSessionCreateInfo*, XrSession* out) {
    CHECK(i == instance);
    *out = session;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL destroy_session(XrSession s) {
    CHECK(s == session);
    return session_result;
}

XrResult XRAPI_CALL destroy_instance(XrInstance i) {
    CHECK(i == instance);
    return XR_SUCCESS;
}

XrResult XRAPI_CALL downstream(XrInstance i, const char* name, PFN_xrVoidFunction* out) {
    CHECK(i == instance);
#define MAP(command, fn)                                                                           \
    if (std::strcmp(name, command) == 0) {                                                         \
        *out = reinterpret_cast<PFN_xrVoidFunction>(fn);                                           \
        return XR_SUCCESS;                                                                         \
    }
    MAP("xrCreateSession", create_session)
    MAP("xrDestroySession", destroy_session)
    MAP("xrDestroyInstance", destroy_instance)
    MAP("xrCreateReferenceSpace", create_space)
    MAP("xrDestroySpace", destroy_space)
    MAP("xrLocateSpace", locate)
    MAP("xrWaitFrame", wait_frame)
    MAP("xrPollEvent", poll)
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

uint32_t word(const tracking::PoseRecord& r, size_t offset) {
    uint32_t n = 0;
    for (unsigned i = 0; i < 4; ++i)
        n |= uint32_t(r[offset + i]) << (i * 8);
    return n;
}

float number(const tracking::PoseRecord& r, size_t offset) {
    const auto n = word(r, offset);
    float f;
    std::memcpy(&f, &n, 4);
    return f;
}

tracking::PoseRecord read_record(const fs::path& path) {
    CHECK(fs::file_size(path) == tracking::pose_bytes);
    tracking::PoseRecord r{};
    std::ifstream input(path, std::ios::binary);
    input.read(reinterpret_cast<char*>(r.data()), r.size());
    CHECK(input.gcount() == static_cast<std::streamsize>(r.size()));
    return r;
}

void integration(const char* library, const fs::path& directory) {
    auto so = dlopen(library, RTLD_NOW | RTLD_LOCAL);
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
    XrInstance i = XR_NULL_HANDLE;
    CHECK(layer.createApiLayerInstance(&ci, &chain, &i) == XR_SUCCESS && i == instance);
    auto create = get<PFN_xrCreateSession>(layer, "xrCreateSession");
    auto destroy = get<PFN_xrDestroySession>(layer, "xrDestroySession");
    auto wait = get<PFN_xrWaitFrame>(layer, "xrWaitFrame");
    auto event = get<PFN_xrPollEvent>(layer, "xrPollEvent");
    auto destroy_owner = get<PFN_xrDestroyInstance>(layer, "xrDestroyInstance");
    XrSessionCreateInfo si{};
    si.type = XR_TYPE_SESSION_CREATE_INFO;
    XrSession s = XR_NULL_HANDLE;
    CHECK(create(instance, &si, &s) == XR_SUCCESS && s == session);
    XrFrameState frame{};
    frame.type = XR_TYPE_FRAME_STATE;
    XrEventDataBuffer buffer{};
    buffer.type = XR_TYPE_EVENT_DATA_BUFFER;
    const auto path = directory / "poses";
    uint32_t last_sequence = 0;
    const auto sample = [&](bool expected_valid, uint32_t expected_recenter) {
        const int before = wait_calls;
        CHECK(wait(session, nullptr, &frame) == wait_result && wait_calls == before + 1);
        const auto r = read_record(path);
        CHECK(word(r, 0) == ++last_sequence);
        CHECK(word(r, 4) == uint32_t(expected_valid));
        CHECK(word(r, 56) == 0 && word(r, 108) == 0 && word(r, 164) == expected_recenter);
        for (size_t offset = 56; offset < 160; offset += 4)
            CHECK(word(r, offset) == 0);
        if (expected_valid) {
            CHECK(std::abs(number(r, 160) - 90) < .001);
            CHECK(std::abs(number(r, 16) + 1) < .001);
            CHECK(number(r, 20) == 1 && number(r, 36) == 2 && number(r, 52) == -3);
        }
    };
    fail_view = true;
    sample(false, 0);
    CHECK(create_calls == 2 && destroy_space_calls == 1 && locate_calls == 0);
    fail_view = false;
    sample(true, 0);
    CHECK(create_calls == 4 && locate_calls == 1);
    sample(true, 0);
    CHECK(create_calls == 4);
    valid = false;
    sample(false, 0);
    valid = true;
    bad_quaternion = true;
    sample(false, 0);
    bad_quaternion = false;
    fail_locate = true;
    sample(false, 0);
    fail_locate = false;
    event_type = XR_TYPE_EVENT_DATA_REFERENCE_SPACE_CHANGE_PENDING;
    CHECK(event(instance, &buffer) == XR_SUCCESS &&
          buffer.type == XR_TYPE_EVENT_DATA_REFERENCE_SPACE_CHANGE_PENDING);
    sample(true, 1);
    event_type = XR_TYPE_EVENT_DATA_REFERENCE_SPACE_CHANGE_PENDING;
    event_space = XR_REFERENCE_SPACE_TYPE_STAGE;
    CHECK(event(instance, &buffer) == XR_SUCCESS);
    sample(true, 1);
    event_type = XR_TYPE_EVENT_DATA_REFERENCE_SPACE_CHANGE_PENDING;
    event_space = XR_REFERENCE_SPACE_TYPE_LOCAL;
    event_time = 1002;
    CHECK(event(instance, &buffer) == XR_SUCCESS);
    sample(true, 1); // origin change is not effective at display time 1001
    wait_result = XR_ERROR_RUNTIME_FAILURE;
    sample(false, 1);
    wait_result = XR_SUCCESS;
    sample(true, 1);
    session_result = XR_ERROR_RUNTIME_FAILURE;
    CHECK(destroy(session) == session_result);
    sample(true, 1);
    session_result = XR_SUCCESS;
    CHECK(destroy(session) == XR_SUCCESS);
    auto r = read_record(path);
    CHECK(word(r, 0) == ++last_sequence && word(r, 4) == 0);
    CHECK(wait(session, nullptr, &frame) == XR_ERROR_HANDLE_INVALID);
    CHECK(create(instance, &si, &s) == XR_SUCCESS);
    sample(true, 1);
    event_type = XR_TYPE_EVENT_DATA_SESSION_STATE_CHANGED;
    CHECK(event(instance, &buffer) == XR_SUCCESS);
    r = read_record(path);
    CHECK(word(r, 0) == ++last_sequence && word(r, 4) == 0);
    CHECK(wait(session, nullptr, &frame) == XR_SUCCESS);
    r = read_record(path);
    CHECK(word(r, 0) == last_sequence && word(r, 4) == 0);
    event_type = XR_TYPE_EVENT_DATA_SESSION_STATE_CHANGED;
    event_state = XR_SESSION_STATE_READY;
    CHECK(event(instance, &buffer) == XR_SUCCESS);
    sample(true, 1);
    CHECK(destroy_owner(instance) == XR_SUCCESS);
    r = read_record(path);
    CHECK(word(r, 0) == ++last_sequence && word(r, 4) == 0);
    CHECK(dlclose(so) == 0);
}
} // namespace

int main(int argc, char** argv) {
    CHECK(argc == 2);
    auto pattern = fs::absolute("build/pose-test-XXXXXX").string();
    CHECK(mkdtemp(pattern.data()));
    CHECK(setenv("KATWALK_CANDIDATE_TEST_DIRECTORY", pattern.c_str(), 1) == 0);
    integration(argv[1], pattern);
    fs::remove_all(pattern);
    std::cout << "PASS reference spaces, pose ABI, yaw, invalidation and recenter events\n";
}
