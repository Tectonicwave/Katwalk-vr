#include "../src/driver_katwalk.cpp"
#include <cassert>
#include <filesystem>
#include <limits>
#include <map>
using namespace std::chrono_literals;

struct FakeProps final : IVRProperties {
    int role = 0;
    bool fail = false;
    ETrackedPropertyError ReadPropertyBatch(PropertyContainerHandle_t, PropertyRead_t*,
                                            uint32_t) override {
        return TrackedProp_UnknownProperty;
    }

    ETrackedPropertyError WritePropertyBatch(PropertyContainerHandle_t, PropertyWrite_t* b,
                                             uint32_t n) override {
        for (uint32_t i = 0; i < n; ++i) {
            b[i].eError = fail ? TrackedProp_UnknownProperty : TrackedProp_Success;
            if (!fail && b[i].prop == Prop_ControllerRoleHint_Int32)
                std::memcpy(&role, b[i].pvBuffer, sizeof(role));
        }

        return fail ? TrackedProp_UnknownProperty : TrackedProp_Success;
    }

    const char* GetPropErrorNameFromEnum(ETrackedPropertyError) override {
        return "fake";
    }

    PropertyContainerHandle_t TrackedDeviceToPropertyContainer(TrackedDeviceIndex_t) override {
        return 1;
    }
};
struct FakeInput final : IVRDriverInput {
    std::map<std::string, VRInputComponentHandle_t> handles;
    std::map<VRInputComponentHandle_t, float> values;
    bool fail_create = false;
    bool fail_once = false;
    EVRInputError create(const char* path, VRInputComponentHandle_t* h) {
        if (fail_create)
            return VRInputError_InvalidParam;
        *h = handles.size() + 1;
        handles[path] = *h;
        values[*h] = 0;

        return VRInputError_None;
    }

    EVRInputError CreateBooleanComponent(PropertyContainerHandle_t, const char* p,
                                         VRInputComponentHandle_t* h) override {
        return create(p, h);
    }

    EVRInputError CreateScalarComponent(PropertyContainerHandle_t, const char* p,
                                        VRInputComponentHandle_t* h, EVRScalarType t,
                                        EVRScalarUnits u) override {
        assert(t == VRScalarType_Absolute && u == VRScalarUnits_NormalizedTwoSided);

        return create(p, h);
    }

    EVRInputError UpdateScalarComponent(VRInputComponentHandle_t h, float value, double) override {
        if (fail_once) {
            fail_once = false;
            return VRInputError_InvalidParam;
        }

        values.at(h) = value;

        return VRInputError_None;
    }

    EVRInputError UpdateBooleanComponent(VRInputComponentHandle_t h, bool value, double) override {
        values.at(h) = value;

        return VRInputError_None;
    }

    EVRInputError CreateHapticComponent(PropertyContainerHandle_t, const char*,
                                        VRInputComponentHandle_t*) override {
        return VRInputError_InvalidParam;
    }

    EVRInputError CreateSkeletonComponent(PropertyContainerHandle_t, const char*, const char*,
                                          const char*, EVRSkeletalTrackingLevel,
                                          const VRBoneTransform_t*, uint32_t,
                                          VRInputComponentHandle_t*) override {
        return VRInputError_InvalidParam;
    }

    EVRInputError UpdateSkeletonComponent(VRInputComponentHandle_t, EVRSkeletalMotionRange,
                                          const VRBoneTransform_t*, uint32_t) override {
        return VRInputError_InvalidParam;
    }

    EVRInputError CreatePoseComponent(PropertyContainerHandle_t, const char*,
                                      VRInputComponentHandle_t*) override {
        return VRInputError_InvalidParam;
    }

    EVRInputError UpdatePoseComponent(VRInputComponentHandle_t, const HmdMatrix34_t*,
                                      double) override {
        return VRInputError_InvalidParam;
    }

    EVRInputError CreateEyeTrackingComponent(PropertyContainerHandle_t, const char*,
                                             VRInputComponentHandle_t*) override {
        return VRInputError_InvalidParam;
    }

    EVRInputError UpdateEyeTrackingComponent(VRInputComponentHandle_t, const VREyeTrackingData_t*,
                                             double) override {
        return VRInputError_InvalidParam;
    }

    float x() {
        return values.at(handles.at("/input/joystick/x"));
    }

    float y() {
        return values.at(handles.at("/input/joystick/y"));
    }
};
struct FakeHost final : IVRServerDriverHost {
    unsigned frames = 0;
    ITrackedDeviceServerDriver* added = nullptr;
    bool TrackedDeviceAdded(const char*, ETrackedDeviceClass,
                            ITrackedDeviceServerDriver* device) override {
        added = device;

        return true;
    }

    void TrackedDevicePoseUpdated(uint32_t, const DriverPose_t& p, uint32_t n) override {
        assert(n == sizeof(p) && p.qRotation.w == 1 && p.qDriverFromHeadRotation.w == 1 &&
               p.qWorldFromDriverRotation.w == 1);
        assert(!p.poseIsValid && p.deviceIsConnected);
        ++frames;
    }

    void VsyncEvent(double) override {}
    void VendorSpecificEvent(uint32_t, EVREventType, const VREvent_Data_t&, double) override {}
    bool IsExiting() override {
        return false;
    }

    bool PollNextEvent(VREvent_t*, uint32_t) override {
        return false;
    }

    void GetRawTrackedDevicePoses(float, TrackedDevicePose_t*, uint32_t) override {}
    void RequestRestart(const char*, const char*, const char*, const char*) override {}
    uint32_t GetFrameTimings(Compositor_FrameTiming*, uint32_t) override {
        return 0;
    }

    void SetDisplayEyeToHead(uint32_t, const HmdMatrix34_t&, const HmdMatrix34_t&) override {}
    void SetDisplayProjectionRaw(uint32_t, const HmdRect2_t&, const HmdRect2_t&) override {}
    void SetRecommendedRenderTargetSize(uint32_t, uint32_t, uint32_t) override {}
};
struct FakeLog final : IVRDriverLog {
    void Log(const char*) override {}
};
// Required by the SDK's InitServer context validation; the tested
// provider never calls these methods.
struct FakeSettings final : IVRSettings {
    const char* GetSettingsErrorNameFromEnum(EVRSettingsError) override {
        return "fake";
    }

    void SetBool(const char*, const char*, bool, EVRSettingsError*) override {
        assert(false);
    }

    void SetInt32(const char*, const char*, int32_t, EVRSettingsError*) override {
        assert(false);
    }

    void SetFloat(const char*, const char*, float, EVRSettingsError*) override {
        assert(false);
    }

    void SetString(const char*, const char*, const char*, EVRSettingsError*) override {
        assert(false);
    }

    bool GetBool(const char*, const char*, EVRSettingsError*) override {
        assert(false);

        return false;
    }

    int32_t GetInt32(const char*, const char*, EVRSettingsError*) override {
        assert(false);

        return 0;
    }

    float GetFloat(const char*, const char*, EVRSettingsError*) override {
        assert(false);

        return 0;
    }

    void GetString(const char*, const char*, char*, uint32_t, EVRSettingsError*) override {
        assert(false);
    }

    void RemoveSection(const char*, EVRSettingsError*) override {
        assert(false);
    }

    void RemoveKeyInSection(const char*, const char*, EVRSettingsError*) override {
        assert(false);
    }
};
struct FakeManager final : IVRDriverManager {
    uint32_t GetDriverCount() const override {
        assert(false);

        return 0;
    }

    uint32_t GetDriverName(DriverId_t, char*, uint32_t) override {
        assert(false);

        return 0;
    }

    DriverHandle_t GetDriverHandle(const char*) override {
        assert(false);

        return 0;
    }

    bool IsEnabled(DriverId_t) const override {
        assert(false);

        return false;
    }
};
struct FakeResources final : IVRResources {
    uint32_t LoadSharedResource(const char*, char*, uint32_t) override {
        assert(false);

        return 0;
    }

    uint32_t GetResourceFullPath(const char*, const char*, char*, uint32_t) override {
        assert(false);

        return 0;
    }
};
struct FakeContext final : IVRDriverContext {
    FakeProps props;
    FakeInput input;
    FakeHost host;
    FakeLog log;
    FakeSettings settings;
    FakeManager manager;
    FakeResources resources;
    void* GetGenericInterface(const char* name, EVRInitError* err) override {
        if (err)
            *err = VRInitError_None;
        if (!std::strcmp(name, IVRProperties_Version))
            return &props;

        if (!std::strcmp(name, IVRDriverInput_Version))
            return &input;

        if (!std::strcmp(name, IVRServerDriverHost_Version))
            return &host;

        if (!std::strcmp(name, IVRDriverLog_Version))
            return &log;

        if (!std::strcmp(name, IVRSettings_Version))
            return &settings;

        if (!std::strcmp(name, IVRDriverManager_Version))
            return &manager;

        if (!std::strcmp(name, IVRResources_Version))
            return &resources;

        if (err)
            *err = VRInitError_Init_InterfaceNotFound;
        return nullptr;
    }

    DriverHandle_t GetDriverHandle() override {
        return 1;
    }
};

template <typename WriteSample>
static void test_device_input(const std::string& path, const char* dir, FakeContext& ctx,
                              WriteSample& write) {
    VRDriverContext() = &ctx;
    {
        Treadmill device({path}, dir);
        ctx.props.fail = true;
        assert(device.Activate(7) != VRInitError_None);
        ctx.props.fail = false;
        ctx.input.fail_create = true;
        assert(device.Activate(7) != VRInitError_None);
        ctx.input.fail_create = false;
        assert(device.Activate(7) == VRInitError_None);
        assert(ctx.props.role == TrackedControllerRole_Treadmill);
        const auto t = kat::WalkInput::Clock::now();
        write(.2f, .8f, 1);
        device.run(t);
        assert(ctx.input.x() == 0 && ctx.input.y() == 0);
        write(.2f, .8f, 2);
        device.run(t + 1ms);
        assert(ctx.input.x() == .2f && ctx.input.y() == .8f);
        device.run(t + 102ms);
        assert(ctx.input.x() == 0 && ctx.input.y() == 0);
        write(.5f, -.8f, 3);
        device.run(t + 103ms);
        assert(ctx.input.x() == .5f && ctx.input.y() == -.8f);
        write(.5f, -.8f, 4, KATWALK_INPUT_GAMEPAD);
        device.run(t + 104ms);
        assert(ctx.input.x() == 0 && ctx.input.y() == 0);
        write(.5f, .8f, 5);
        ctx.input.fail_once = true;
        device.run(t + 105ms);
        assert(ctx.input.x() == 0 && ctx.input.y() == 0);
        write(.5f, .8f, 6);
        device.run(t + 106ms);
        assert(ctx.input.y() == .8f);
        device.EnterStandby();
        assert(ctx.input.y() == 0);
        device.run(t + 107ms);
        assert(ctx.input.y() == 0);
        device.run(t + 108ms);
        assert(ctx.input.y() == 0);
        // Regression: SteamVR calls device EnterStandby, without a provider
        // LeaveStandby callback. Fresh data must resume on ordinary frames.
        write(0, .8f, 7);
        device.run(t + 109ms);
        assert(ctx.input.y() == .8f);
        write(std::numeric_limits<float>::quiet_NaN(), .8f, 8);
        device.run(t + 110ms);
        assert(ctx.input.x() == 0 && ctx.input.y() == 0);
        write(.3f, .6f, 9);
        device.run(t + 111ms);
        assert(ctx.input.y() == .6f);
        write(.012f, -.009f, 10);
        device.run(t + 112ms);
        assert(ctx.input.x() == .012f && ctx.input.y() == -.009f);
        assert(ctx.input.values.at(ctx.input.handles.at("/input/joystick/touch")) == 1);
        device.Deactivate();
        assert(ctx.input.x() == 0 && ctx.input.y() == 0 && !device.GetPose().deviceIsConnected);
    }
    CleanupDriverContext();
}

template <typename WriteSample>
static void test_provider_standby(const std::string& path, const char* dir, WriteSample& write) {
    // Separate system-wide standby from per-device standby using the
    // actual provider callbacks, with isolated test IPC paths.
    FakeContext system;
    Provider driver({path}, dir);
    assert(driver.Init(&system) == VRInitError_None);
    assert(system.host.added);
    assert(system.host.added->Activate(7) == VRInitError_None);
    write(0, .6f, 10);
    driver.RunFrame();
    assert(system.input.y() == 0);
    write(0, .6f, 11);
    driver.RunFrame();
    assert(system.input.y() == .6f);
    system.host.added->EnterStandby();
    assert(system.input.y() == 0);
    driver.RunFrame();
    assert(system.input.y() == 0);
    write(0, .5f, 12);
    driver.RunFrame();
    assert(system.input.y() == .5f);
    driver.EnterStandby();
    assert(system.input.y() == 0);
    auto frames = system.host.frames;
    write(0, .9f, 13);
    driver.RunFrame();
    assert(system.input.y() == 0 && system.host.frames == frames);
    driver.LeaveStandby();
    driver.RunFrame();
    assert(system.input.y() == 0);
    write(0, .7f, 14);
    driver.RunFrame();
    assert(system.input.y() == .7f);
    driver.Cleanup();
    assert(system.input.y() == 0);
}

int main() {
    int err = -1;
    assert(HmdDriverFactory(IServerTrackedDeviceProvider_Version, &err) && err == VRInitError_None);
    assert(!HmdDriverFactory("not-a-supported-interface", &err) &&
           err == VRInitError_Init_InterfaceNotFound);
    char dir[] = "/tmp/katwalk-openvr-test-XXXXXX";
    assert(::mkdtemp(dir));
    const std::string path = std::string(dir) + "/input";
    kat::safety::UniqueFd fd(::open(path.c_str(), O_RDWR | O_CREAT | O_EXCL, 0600));
    assert(fd);
    auto write = [&](float x, float y, uint32_t seq, uint32_t buttons = 0) {
        KatInput sample{x, y, buttons, seq};
        assert(::pwrite(fd.get(), &sample, sizeof(sample), 0) == sizeof(sample));
    };
    FakeContext ctx;
    test_device_input(path, dir, ctx, write);
    test_provider_standby(path, dir, write);

    fd.reset();
    std::filesystem::remove_all(dir);
    std::puts("OpenVR driver mock runtime: registration, failures, freshness, standby, "
              "neutralisation and exclusive route PASS");
}
