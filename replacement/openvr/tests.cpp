#include "driver.hpp"
#include <cassert>
#include <bit>
#include <cmath>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <limits>
#include <map>
#include <sys/stat.h>
#include <unistd.h>

namespace fs = std::filesystem;
using namespace locomotion;
using namespace std::chrono_literals;
using namespace vr;

struct Scratch {
    fs::path path;

    Scratch() {
        auto pattern = (fs::canonical("build") / "test.XXXXXX").string();
        assert(mkdtemp(pattern.data()));
        path = pattern;
    }

    ~Scratch() {
        fs::remove_all(path);
    }
};

void word(unsigned char* out, uint32_t v) {
    for (int i = 0; i < 4; ++i)
        out[i] = static_cast<unsigned char>(v >> (8 * i));
}

uint32_t word(const unsigned char* in) {
    uint32_t v = 0;
    for (int i = 0; i < 4; ++i)
        v += uint32_t(in[i]) << (8 * i);
    return v;
}

void sample(const fs::path& dir, uint32_t seq, float x = .5f, float y = -.75f, uint32_t flags = 0) {
    std::array<unsigned char, 16> raw{};
    word(raw.data(), std::bit_cast<uint32_t>(x));
    word(raw.data() + 4, std::bit_cast<uint32_t>(y));
    word(raw.data() + 8, flags);
    word(raw.data() + 12, seq);
    std::ofstream output(dir / "input", std::ios::binary | std::ios::trunc);
    output.write(reinterpret_cast<char*>(raw.data()), raw.size());
    assert(output);
}

PoseRecord read_pose(const fs::path& path) {
    PoseRecord raw{};
    std::ifstream in(path / "poses_openvr", std::ios::binary);
    in.read(reinterpret_cast<char*>(raw.data()), raw.size());
    assert(in.gcount() == static_cast<std::streamsize>(raw.size()));
    assert(in.peek() == EOF);
    return raw;
}

void assert_neutral(Axes a) {
    assert(a.x == 0 && a.y == 0);
}

void input_tests(const fs::path& root) {
    auto a = root / "a", b = root / "b";
    fs::create_directory(a);
    fs::create_directory(b);
    InputReader reader({a.string(), b.string()});
    auto t = Clock::time_point{};
    sample(b, 10);
    assert_neutral(reader.read(t));
    sample(b, 11);
    assert(reader.read(t + 1ms).x == .5f);
    assert(reader.read(t + 100ms).y == -.75f);
    assert_neutral(reader.read(t + 101ms));
    sample(b, 12);
    assert(reader.read(t + 102ms).x == .5f);
    sample(a, 21);
    assert_neutral(reader.read(t + 103ms)); // higher-priority source needs its own advance
    sample(a, 22);
    assert(reader.read(t + 104ms).y == -.75f);
    sample(a, 22, .25f);
    assert_neutral(reader.read(t + 105ms)); // mutation without sequence
    sample(a, 23, std::numeric_limits<float>::quiet_NaN());
    assert_neutral(reader.read(t + 106ms));
    sample(a, 24, 1.1f);
    assert_neutral(reader.read(t + 107ms));
    sample(a, 25, .5f, .5f, 1u << 31);
    assert_neutral(reader.read(t + 108ms));
    sample(a, 26);
    assert_neutral(reader.read(t + 109ms));
    sample(a, 27);
    assert(reader.read(t + 110ms).x == .5f);
    {
        std::ofstream out(a / "input", std::ios::app);
        out.put('x');
    }
    assert_neutral(reader.read(t + 111ms));
    fs::remove(a / "input");
    fs::create_symlink(b / "input", a / "input");
    assert_neutral(reader.read(t + 112ms));
    fs::remove(a / "input");
    fs::create_hard_link(b / "input", a / "input");
    assert_neutral(reader.read(t + 113ms));
    fs::remove(a / "input");
    assert(mkfifo((a / "input").c_str(), 0600) == 0);
    assert_neutral(reader.read(t + 114ms));
    fs::remove(a / "input");
    sample(a, 28);
    fs::permissions(a / "input", fs::perms::group_write, fs::perm_options::add);
    assert_neutral(reader.read(t + 115ms));
    fs::remove(a / "input");
    fs::remove(a);
    fs::create_directory_symlink(b, a);
    assert_neutral(reader.read(t + 116ms));
}

void pose_tests(const fs::path& root) {
    auto dir = root / "poses";
    PoseWriter writer(dir.string());
    const Matrix right{0, 0, -1, 3, 0, 1, 0, 4, 1, 0, 0, 5};
    assert(writer.publish(right));
    auto raw = read_pose(dir);
    assert(word(raw.data()) == 1 && word(raw.data() + 4) == 1);
    assert(std::bit_cast<float>(word(raw.data() + 160)) == 90);
    for (size_t i = 0; i < right.size(); ++i)
        assert(std::bit_cast<float>(word(raw.data() + 8 + 4 * i)) == right[i]);
    for (size_t i = 56; i < 160; ++i)
        assert(raw[i] == 0);
    assert(word(raw.data() + 164) == 0);
    assert(writer.publish({}));
    raw = read_pose(dir);
    assert(word(raw.data()) == 2);
    for (size_t i = 4; i < raw.size(); ++i)
        assert(raw[i] == 0);
    Matrix invalid = right;
    invalid[0] = std::numeric_limits<float>::infinity();
    assert(word(encode_pose(3, invalid).data() + 4) == 0);
    const Matrix up{1, 0, 0, 0, 0, 0, -1, 0, 0, 1, 0, 0};
    assert(word(encode_pose(3, up).data() + 4) == 0);
    fs::remove(dir / "poses_openvr");
    fs::create_symlink(root / "absent", dir / "poses_openvr");
    assert(!writer.publish(right));
    assert(!fs::exists(root / "absent"));
    fs::remove(dir / "poses_openvr");
    assert(writer.publish(right));
    assert(word(read_pose(dir).data()) == 3);
}

struct Properties : IVRProperties {
    std::map<ETrackedDeviceProperty, int32_t> integers;
    std::map<ETrackedDeviceProperty, std::string> strings;

    ETrackedPropertyError ReadPropertyBatch(PropertyContainerHandle_t, PropertyRead_t*,
                                            uint32_t) override {
        return TrackedProp_UnknownProperty;
    }

    ETrackedPropertyError WritePropertyBatch(PropertyContainerHandle_t id, PropertyWrite_t* p,
                                             uint32_t n) override {
        assert(id == 100);
        for (uint32_t i = 0; i < n; ++i) {
            if (p[i].unTag == k_unInt32PropertyTag) {
                int32_t value;
                std::memcpy(&value, p[i].pvBuffer, sizeof value);
                integers[p[i].prop] = value;
            } else if (p[i].unTag == k_unStringPropertyTag)
                strings[p[i].prop] = static_cast<const char*>(p[i].pvBuffer);
            p[i].eError = TrackedProp_Success;
        }
        return TrackedProp_Success;
    }

    const char* GetPropErrorNameFromEnum(ETrackedPropertyError) override {
        return "";
    }

    PropertyContainerHandle_t TrackedDeviceToPropertyContainer(TrackedDeviceIndex_t id) override {
        assert(id == 3);
        return 100;
    }
};

struct Input : IVRDriverInput {
    std::map<std::string, VRInputComponentHandle_t> paths;
    VRInputComponentHandle_t next = 1;
    float x = 0, y = 0;
    bool touch = false, fail_next = false, fail_create = false;

    EVRInputError CreateBooleanComponent(PropertyContainerHandle_t, const char* p,
                                         VRInputComponentHandle_t* out) override {
        if (fail_create)
            return VRInputError_InvalidHandle;
        *out = next++;
        paths[p] = *out;
        return VRInputError_None;
    }

    EVRInputError UpdateBooleanComponent(VRInputComponentHandle_t, bool b, double) override {
        touch = b;
        return VRInputError_None;
    }

    EVRInputError CreateScalarComponent(PropertyContainerHandle_t, const char* p,
                                        VRInputComponentHandle_t* out, EVRScalarType type,
                                        EVRScalarUnits units) override {
        assert(type == VRScalarType_Absolute && units == VRScalarUnits_NormalizedTwoSided);
        *out = next++;
        paths[p] = *out;
        return VRInputError_None;
    }

    EVRInputError UpdateScalarComponent(VRInputComponentHandle_t h, float v, double) override {
        if (fail_next) {
            fail_next = false;
            return VRInputError_InvalidHandle;
        }
        if (h == paths.at("/input/joystick/x"))
            x = v;
        else if (h == paths.at("/input/joystick/y"))
            y = v;
        else
            assert(false);
        return VRInputError_None;
    }

    EVRInputError CreateHapticComponent(PropertyContainerHandle_t, const char*,
                                        VRInputComponentHandle_t*) override {
        return VRInputError_InvalidHandle;
    }

    EVRInputError CreateSkeletonComponent(PropertyContainerHandle_t, const char*, const char*,
                                          const char*, EVRSkeletalTrackingLevel,
                                          const VRBoneTransform_t*, uint32_t,
                                          VRInputComponentHandle_t*) override {
        return VRInputError_InvalidHandle;
    }

    EVRInputError UpdateSkeletonComponent(VRInputComponentHandle_t, EVRSkeletalMotionRange,
                                          const VRBoneTransform_t*, uint32_t) override {
        return VRInputError_InvalidHandle;
    }

    EVRInputError CreatePoseComponent(PropertyContainerHandle_t, const char*,
                                      VRInputComponentHandle_t*) override {
        return VRInputError_InvalidHandle;
    }

    EVRInputError UpdatePoseComponent(VRInputComponentHandle_t, const HmdMatrix34_t*,
                                      double) override {
        return VRInputError_InvalidHandle;
    }

    EVRInputError CreateEyeTrackingComponent(PropertyContainerHandle_t, const char*,
                                             VRInputComponentHandle_t*) override {
        return VRInputError_InvalidHandle;
    }

    EVRInputError UpdateEyeTrackingComponent(VRInputComponentHandle_t, const VREyeTrackingData_t*,
                                             double) override {
        return VRInputError_InvalidHandle;
    }

    void neutral() const {
        assert(x == 0 && y == 0 && !touch);
    }
};

struct Host : IVRServerDriverHost {
    ITrackedDeviceServerDriver* device = nullptr;
    bool accept = true;
    DriverPose_t last{};
    TrackedDevicePose_t head{};

    bool TrackedDeviceAdded(const char* serial, ETrackedDeviceClass type,
                            ITrackedDeviceServerDriver* d) override {
        assert(std::strlen(serial) > 0 && type == TrackedDeviceClass_Controller);
        if (!accept)
            return false;
        device = d;
        return true;
    }

    void TrackedDevicePoseUpdated(uint32_t index, const DriverPose_t& p, uint32_t size) override {
        assert(index == 3 && size == sizeof p);
        last = p;
    }

    void VsyncEvent(double) override {}

    void VendorSpecificEvent(uint32_t, EVREventType, const VREvent_Data_t&, double) override {}

    bool IsExiting() override {
        return false;
    }

    bool PollNextEvent(VREvent_t*, uint32_t) override {
        return false;
    }

    void GetRawTrackedDevicePoses(float, TrackedDevicePose_t* p, uint32_t count) override {
        assert(count == 1);
        *p = head;
    }

    void RequestRestart(const char*, const char*, const char*, const char*) override {}

    uint32_t GetFrameTimings(Compositor_FrameTiming*, uint32_t) override {
        return 0;
    }

    void SetDisplayEyeToHead(uint32_t, const HmdMatrix34_t&, const HmdMatrix34_t&) override {}

    void SetDisplayProjectionRaw(uint32_t, const HmdRect2_t&, const HmdRect2_t&) override {}

    void SetRecommendedRenderTargetSize(uint32_t, uint32_t, uint32_t) override {}
};

struct Context : IVRDriverContext {
    Host host;
    Input input;
    Properties properties;
    bool missing = false;

    void* GetGenericInterface(const char* v, EVRInitError* error) override {
        *error = VRInitError_None;
        if (!std::strcmp(v, IVRServerDriverHost_Version))
            return &host;
        if (!std::strcmp(v, IVRDriverInput_Version) && !missing)
            return &input;
        if (!std::strcmp(v, IVRProperties_Version))
            return &properties;
        *error = VRInitError_Init_InterfaceNotFound;
        return nullptr;
    }

    DriverHandle_t GetDriverHandle() override {
        return 1;
    }
};

extern "C" void* HmdDriverFactory(const char*, int*);

void driver_tests(const fs::path& root) {
    int error = -1;
    assert(!HmdDriverFactory("wrong", &error) && error == VRInitError_Init_InterfaceNotFound);
    assert(HmdDriverFactory(IServerTrackedDeviceProvider_Version, &error) &&
           error == VRInitError_None);
    auto dir = root / "device";
    fs::create_directory(dir);
    Context context;
    Provider provider({dir.string()}, dir.string());
    context.missing = true;
    assert(provider.Init(&context) == VRInitError_Init_InterfaceNotFound);
    context.missing = false;
    context.host.accept = false;
    assert(provider.Init(&context) == VRInitError_Driver_Failed);
    context.host.accept = true;
    assert(provider.Init(&context) == VRInitError_None);
    auto* d = context.host.device;
    assert(d->Activate(3) == VRInitError_None);
    assert(context.properties.integers.at(Prop_ControllerRoleHint_Int32) ==
           TrackedControllerRole_Treadmill);
    assert(context.properties.strings.at(Prop_InputProfilePath_String) ==
           "{stridebridge}/input/treadmill_profile.json");
    assert(context.input.paths.size() == 3);
    auto pose = d->GetPose();
    assert(pose.deviceIsConnected && !pose.poseIsValid);
    assert(pose.qWorldFromDriverRotation.w == 1 && pose.qDriverFromHeadRotation.w == 1 &&
           pose.qRotation.w == 1);
    context.input.neutral();
    sample(dir, 1);
    provider.RunFrame();
    context.input.neutral();
    sample(dir, 2);
    provider.RunFrame();
    assert(context.input.x == .5f && context.input.y == -.75f && context.input.touch);
    context.input.fail_next = true;
    provider.RunFrame();
    context.input.neutral();
    sample(dir, 3);
    provider.RunFrame();
    context.input.neutral();
    sample(dir, 4);
    provider.RunFrame();
    assert(context.input.touch);
    context.host.head.bDeviceIsConnected = true;
    context.host.head.bPoseIsValid = true;
    context.host.head.mDeviceToAbsoluteTracking.m[0][0] = 1;
    context.host.head.mDeviceToAbsoluteTracking.m[1][1] = 1;
    context.host.head.mDeviceToAbsoluteTracking.m[2][2] = 1;
    provider.RunFrame();
    auto raw = read_pose(dir);
    assert(word(raw.data() + 4) == 1);
    assert(!provider.ShouldBlockStandbyMode());
    provider.EnterStandby();
    context.input.neutral();
    assert(word(read_pose(dir).data() + 4) == 0);
    sample(dir, 5);
    provider.RunFrame();
    context.input.neutral();
    provider.LeaveStandby();
    provider.RunFrame();
    context.input.neutral();
    sample(dir, 6);
    provider.RunFrame();
    assert(context.input.touch);
    context.host.head.bPoseIsValid = false;
    provider.RunFrame();
    assert(word(read_pose(dir).data() + 4) == 0);
    provider.Cleanup();
    context.input.neutral();
    assert(!context.host.last.deviceIsConnected);
    assert(word(read_pose(dir).data() + 4) == 0);
    provider.Cleanup();

    Input failing;
    failing.fail_create = true;
    Device partial(context.host, failing, context.properties, {dir.string()});
    assert(partial.Activate(3) == VRInitError_Driver_Failed);
    assert(!partial.GetPose().deviceIsConnected);
    failing.neutral();
}

int main() {
    Scratch scratch;
    input_tests(scratch.path);
    pose_tests(scratch.path);
    driver_tests(scratch.path);
    std::cout << "OpenVR candidate transport, pose and mock driver tests passed\n";
}
