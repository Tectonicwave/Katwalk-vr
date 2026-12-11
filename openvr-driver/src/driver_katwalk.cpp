// SteamVR treadmill driver. Publishes locomotion without a tracked hand or HMD pose.
#include <openvr_driver.h>
#include "walk_input.hpp"
#include "vr_input_paths.hpp"
#include "output_status.hpp"
#include <array>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>

using namespace vr;

namespace {

void log(const char* s) {
    if (VRDriverLog())
        VRDriverLog()->Log(s);
}

// Publish OpenVR poses separately so the OpenXR layer cannot overwrite them.
class PosePublisher {
  public:
    explicit PosePublisher(std::string directory = "/tmp/katwalk")
        : directory_(std::move(directory)) {}

    void publish(const TrackedDevicePose_t& hmd) {
        if (!fd_ && !open_file())
            return;

        // Invalid tracking still advances the stream, with hmd_valid left clear.
        KatPoses frame{};
        if (++seq_ == 0)
            ++seq_;
        frame.seq = seq_;
        bool valid = hmd.bDeviceIsConnected && hmd.bPoseIsValid;
        for (unsigned row = 0; row < 3; ++row) {
            for (unsigned column = 0; column < 4; ++column) {
                const float component = hmd.mDeviceToAbsoluteTracking.m[row][column];
                valid = valid && std::isfinite(component);
                frame.hmd[row * 4 + column] = component;
            }
        }

        if (valid) {
            frame.hmd_valid = 1;
            constexpr unsigned rotation_xz = 2;  // R02 in the row-major 3x4 matrix
            constexpr unsigned rotation_zz = 10; // R22
            constexpr float degrees_per_radian = 57.29577951308232f;
            frame.hmd_yaw_deg =
                std::atan2(frame.hmd[rotation_xz], frame.hmd[rotation_zz]) * degrees_per_radian;
        }

        ssize_t written;
        do {
            written = ::pwrite(fd_.get(), &frame, sizeof(frame), 0);
        } while (written < 0 && errno == EINTR);
        if (written != sizeof(frame)) {
            (void)fd_.reset();
        }
    }

    void close() {
        if (fd_)
            publish(TrackedDevicePose_t{});
        (void)fd_.reset();
    }

  private:
    bool open_file() {
        kat::safety::UniqueFd directory(
            ::open(directory_.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW));
        struct stat info{};
        if (!directory || ::fstat(directory.get(), &info) || info.st_uid != getuid() ||
            (info.st_mode & 0022))
            return false;

        kat::safety::UniqueFd file(
            ::openat(directory.get(), "poses_openvr",
                     O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK, 0600));
        if (!file || ::fstat(file.get(), &info) || !S_ISREG(info.st_mode) || info.st_uid != getuid() ||
            info.st_nlink != 1 || (info.st_mode & 0022))
            return false;

        if (::ftruncate(file.get(), sizeof(KatPoses)))
            return false;

        fd_ = std::move(file);

        return true;
    }

    kat::safety::UniqueFd fd_;
    uint32_t seq_ = 0;
    std::string directory_;
};

class Treadmill final : public ITrackedDeviceServerDriver {
  public:
    explicit Treadmill(std::vector<std::string> paths = kat::vr_input_paths(),
                       std::string status_dir = "/tmp/katwalk")
        : input_(std::move(paths)), status_("openvr", std::move(status_dir)) {}
    static constexpr const char* serial = "katwalk-linux-Treadmill";

    EVRInitError Activate(uint32_t id) override {
        if (!VRPropertiesRaw() || !VRDriverInput() || !VRServerDriverHost())
            return VRInitError_Init_InterfaceNotFound;

        const auto container = VRProperties()->TrackedDeviceToPropertyContainer(id);
        if (!configure_properties(container)) {
            log("KAT Walk: failed to configure treadmill properties");
            return VRInitError_Driver_Failed;
        }

        if (!create_input_components(container)) {
            log("KAT Walk: failed to create input components");
            return VRInitError_Driver_Failed;
        }

        id_ = id;
        failed_ = false;
        log("KAT Walk: native treadmill role activated");

        return VRInitError_None;
    }

    void Deactivate() override {
        if (active())
            update(0, 0);
        id_ = k_unTrackedDeviceIndexInvalid;
        input_.close();
        status_.close();
    }

    // This callback has no matching wake callback. Clear input until a fresh
    // producer sequence arrives; Provider handles system-wide standby.
    void EnterStandby() override {
        if (active())
            update(0, 0);
        input_.close();
        status_.close();
    }

    void* GetComponent(const char*) override {
        return nullptr;
    }

    void DebugRequest(const char*, char* buf, uint32_t n) override {
        if (buf && n)
            buf[0] = '\0';
    }

    DriverPose_t GetPose() override {
        DriverPose_t p{};
        p.qWorldFromDriverRotation.w = p.qDriverFromHeadRotation.w = p.qRotation.w = 1.;
        p.result = TrackingResult_Running_OK;
        p.poseIsValid = false;
        p.deviceIsConnected = active();

        return p;
    }

    void run(kat::WalkInput::Clock::time_point now = kat::WalkInput::Clock::now()) {
        if (!active())
            return;

        VRServerDriverHost()->TrackedDevicePoseUpdated(id_, GetPose(), sizeof(DriverPose_t));
        float x = 0;
        float y = 0;
        if (!input_.read(x, y, now))
            x = y = 0;
        // Report a neutral stick until the producer supplies valid, fresh input.
        update(x, y);
    }

  private:
    bool configure_properties(PropertyContainerHandle_t container) {
        if (container == k_ulInvalidPropertyContainer)
            return false;

        const auto set_string = [&](ETrackedDeviceProperty property, const char* value) {
            return VRProperties()->SetStringProperty(container, property, value) ==
                   TrackedProp_Success;
        };

        return set_string(Prop_ModelNumber_String, "KAT Walk Locomotion") &&
               set_string(Prop_SerialNumber_String, serial) &&
               set_string(Prop_ManufacturerName_String, "katwalk-linux") &&
               set_string(Prop_TrackingSystemName_String, "katwalk") &&
               set_string(Prop_RegisteredDeviceType_String, "katwalk/treadmill") &&
               VRProperties()->SetInt32Property(container, Prop_ControllerRoleHint_Int32,
                                                TrackedControllerRole_Treadmill) ==
                   TrackedProp_Success &&
               set_string(Prop_ControllerType_String, "katwalk_treadmill") &&
               set_string(Prop_InputProfilePath_String,
                          "{katwalk}/input/katwalk_treadmill_profile.json") &&
               VRProperties()->SetBoolProperty(container, Prop_NeverTracked_Bool, true) ==
                   TrackedProp_Success;
    }

    bool create_input_components(PropertyContainerHandle_t container) {
        const auto create_scalar = [&](const char* path, VRInputComponentHandle_t& handle) {
            return VRDriverInput()->CreateScalarComponent(container, path, &handle,
                                                          VRScalarType_Absolute,
                                                          VRScalarUnits_NormalizedTwoSided) ==
                       VRInputError_None &&
                   handle != k_ulInvalidInputComponentHandle;
        };
        const auto create_boolean = [&](const char* path, VRInputComponentHandle_t& handle) {
            return VRDriverInput()->CreateBooleanComponent(container, path, &handle) ==
                       VRInputError_None &&
                   handle != k_ulInvalidInputComponentHandle;
        };

        return create_scalar("/input/joystick/x", x_) &&
               create_scalar("/input/joystick/y", y_) &&
               create_boolean("/input/joystick/touch", touch_) &&
               create_boolean("/input/joystick/click", click_);
    }

    bool active() const {
        return id_ != k_unTrackedDeviceIndexInvalid;
    }

    void update(float x, float y) {
        const auto x_result = VRDriverInput()->UpdateScalarComponent(x_, x, 0.0);
        const auto y_result = VRDriverInput()->UpdateScalarComponent(y_, y, 0.0);
        const auto touch_result =
            VRDriverInput()->UpdateBooleanComponent(touch_, x != 0.f || y != 0.f, 0.0);
        const auto click_result = VRDriverInput()->UpdateBooleanComponent(click_, false, 0.0);
        const bool bad = x_result != VRInputError_None || y_result != VRInputError_None ||
                         touch_result != VRInputError_None || click_result != VRInputError_None;
        if (bad && !failed_)
            log("KAT Walk: SteamVR input update failed; neutralizing");
        if (bad) {
            // A partial component update must not leave old movement active.
            (void)VRDriverInput()->UpdateScalarComponent(x_, 0, 0.0);
            (void)VRDriverInput()->UpdateScalarComponent(y_, 0, 0.0);
            (void)VRDriverInput()->UpdateBooleanComponent(touch_, false, 0.0);
        }

        failed_ = bad;
        status_.report(bad ? kat::OutputError : kat::OutputReady, bad ? 0 : x, bad ? 0 : y);
    }

    kat::WalkInput input_;
    kat::OutputStatusWriter status_;
    uint32_t id_ = k_unTrackedDeviceIndexInvalid;
    VRInputComponentHandle_t x_ = 0;
    VRInputComponentHandle_t y_ = 0;
    VRInputComponentHandle_t touch_ = 0;
    VRInputComponentHandle_t click_ = 0;
    bool failed_ = false;
};

class Provider final : public IServerTrackedDeviceProvider {
  public:
    explicit Provider(std::vector<std::string> paths = kat::vr_input_paths(),
                      std::string directory = "/tmp/katwalk")
        : device_(std::move(paths), directory), poses_(std::move(directory)) {}
    EVRInitError Init(IVRDriverContext* ctx) override {
        if (!ctx)
            return VRInitError_Init_InterfaceNotFound;

        standby_ = false;
        VR_INIT_SERVER_DRIVER_CONTEXT(ctx);
        if (!VRPropertiesRaw() || !VRDriverInput()) {
            VR_CLEANUP_SERVER_DRIVER_CONTEXT();
            return VRInitError_Init_InterfaceNotFound;
        }

        if (!VRServerDriverHost()->TrackedDeviceAdded(Treadmill::serial,
                                                      TrackedDeviceClass_Controller, &device_)) {
            log("KAT Walk: SteamVR rejected treadmill registration");
            VR_CLEANUP_SERVER_DRIVER_CONTEXT();
            return VRInitError_Driver_Failed;
        }

        return VRInitError_None;
    }

    void Cleanup() override {
        device_.Deactivate();
        poses_.close();
        VR_CLEANUP_SERVER_DRIVER_CONTEXT();
    }

    const char* const* GetInterfaceVersions() override {
        return k_InterfaceVersions;
    }

    void RunFrame() override {
        if (standby_)
            return;

        device_.run();
        std::array<TrackedDevicePose_t, 1> poses{};
        VRServerDriverHost()->GetRawTrackedDevicePoses(0, poses.data(), poses.size());
        poses_.publish(poses[k_unTrackedDeviceIndex_Hmd]);
    }

    bool ShouldBlockStandbyMode() override {
        return false;
    }

    void EnterStandby() override {
        standby_ = true;
        device_.EnterStandby();
        poses_.close();
    }

    void LeaveStandby() override {
        standby_ = false;
    }

  private:
    Treadmill device_;
    PosePublisher poses_;
    bool standby_ = false;
};
Provider provider;

} // namespace

extern "C" __attribute__((visibility("default"))) void* HmdDriverFactory(const char* name,
                                                                         int* result) {
    if (name && std::strcmp(name, IServerTrackedDeviceProvider_Version) == 0) {
        if (result)
            *result = VRInitError_None;
        return &provider;
    }

    if (result)
        *result = VRInitError_Init_InterfaceNotFound;
    return nullptr;
}
