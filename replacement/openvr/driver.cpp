#include "driver.hpp"
#include <algorithm>
#include <cstring>
#include <memory>
#include <utility>

namespace locomotion {
namespace {
constexpr char serial[] = "stridebridge-locomotion-1";
constexpr char controller_type[] = "stridebridge_treadmill";
constexpr char profile[] = "{stridebridge}/input/treadmill_profile.json";
constexpr char axis_x[] = "/input/joystick/x";
constexpr char axis_y[] = "/input/joystick/y";
constexpr char touch_path[] = "/input/joystick/touch";
constexpr auto ok = vr::VRInputError_None;

template <class Interface> Interface* query(vr::IVRDriverContext& context, const char* version) {
    vr::EVRInitError error = vr::VRInitError_None;
    auto* pointer = context.GetGenericInterface(version, &error);
    return error == vr::VRInitError_None ? static_cast<Interface*>(pointer) : nullptr;
}

std::optional<Matrix> head_matrix(vr::IVRServerDriverHost& host) {
    vr::TrackedDevicePose_t head{};
    host.GetRawTrackedDevicePoses(0, &head, 1);
    if (!head.bDeviceIsConnected || !head.bPoseIsValid)
        return {};
    Matrix matrix{};
    for (std::size_t row = 0; row < 3; ++row)
        for (std::size_t col = 0; col < 4; ++col)
            matrix[row * 4 + col] = head.mDeviceToAbsoluteTracking.m[row][col];
    return matrix;
}

}

Provider::Provider(std::vector<std::string> input_directories, std::string pose_directory)
    : input_directories_(std::move(input_directories)), pose_writer_(std::move(pose_directory)) {}

vr::EVRInitError Provider::Init(vr::IVRDriverContext* context) {
    if (!context || device_)
        return vr::VRInitError_Driver_Failed;
    auto* host = query<vr::IVRServerDriverHost>(*context, vr::IVRServerDriverHost_Version);
    auto* input = query<vr::IVRDriverInput>(*context, vr::IVRDriverInput_Version);
    auto* properties = query<vr::IVRProperties>(*context, vr::IVRProperties_Version);
    if (!host || !input || !properties)
        return vr::VRInitError_Init_InterfaceNotFound;
    device_ = std::make_unique<Device>(*host, *input, *properties, input_directories_);
    if (!host->TrackedDeviceAdded(serial, vr::TrackedDeviceClass_Controller, device_.get())) {
        device_.reset();
        return vr::VRInitError_Driver_Failed;
    }
    host_ = host;
    log_ = query<vr::IVRDriverLog>(*context, vr::IVRDriverLog_Version);
    standby_ = false;
    return vr::VRInitError_None;
}

void Provider::Cleanup() {
    if (device_)
        device_->Deactivate();
    if (host_)
        publish({});
    device_.reset();
    host_ = nullptr;
    log_ = nullptr;
    standby_ = false;
}

const char* const* Provider::GetInterfaceVersions() {
    return vr::k_InterfaceVersions;
}

void Provider::RunFrame() {
    if (!device_)
        return;
    device_->frame(Clock::now());
    if (!standby_)
        publish(head_matrix(*host_));
}

bool Provider::ShouldBlockStandbyMode() {
    return false;
}

void Provider::EnterStandby() {
    standby_ = true;
    if (device_)
        device_->EnterStandby();
    if (host_)
        publish({});
}

void Provider::LeaveStandby() {
    standby_ = false;
    if (device_)
        device_->wake();
}

void Provider::publish(const std::optional<Matrix>& head) {
    const bool failed = !pose_writer_.publish(head);
    if (log_ && failed != pose_error_)
        log_->Log(failed ? "StrideBridge: pose publication failed"
                         : "StrideBridge: pose publication recovered");
    pose_error_ = failed;
}

Device::Device(vr::IVRServerDriverHost& host, vr::IVRDriverInput& input,
               vr::IVRProperties& properties, std::vector<std::string> directories)
    : host_(host), input_(input), properties_(&properties), reader_(std::move(directories)) {}

vr::EVRInitError Device::Activate(std::uint32_t id) {
    if (id_ != vr::k_unTrackedDeviceIndexInvalid || id == vr::k_unTrackedDeviceIndexInvalid)
        return vr::VRInitError_Driver_Failed;
    const auto container = properties_.TrackedDeviceToPropertyContainer(id);
    if (container == vr::k_ulInvalidPropertyContainer ||
        properties_.SetInt32Property(container, vr::Prop_ControllerRoleHint_Int32,
                                     vr::TrackedControllerRole_Treadmill) !=
            vr::TrackedProp_Success ||
        properties_.SetStringProperty(container, vr::Prop_ControllerType_String, controller_type) !=
            vr::TrackedProp_Success ||
        properties_.SetStringProperty(container, vr::Prop_InputProfilePath_String, profile) !=
            vr::TrackedProp_Success ||
        properties_.SetStringProperty(container, vr::Prop_ModelNumber_String,
                                      "StrideBridge locomotion") != vr::TrackedProp_Success)
        return vr::VRInitError_Driver_Failed;

    auto scalar = [&](const char* path, vr::VRInputComponentHandle_t& handle) {
        return input_.CreateScalarComponent(container, path, &handle, vr::VRScalarType_Absolute,
                                            vr::VRScalarUnits_NormalizedTwoSided) == ok &&
               handle;
    };
    if (!scalar(axis_x, x_) || !scalar(axis_y, y_) ||
        input_.CreateBooleanComponent(container, touch_path, &touch_) != ok || !touch_) {
        neutralize();
        x_ = y_ = touch_ = 0;
        return vr::VRInitError_Driver_Failed;
    }
    reader_.reset();
    standby_ = false;
    if (!update({})) {
        neutralize();
        x_ = y_ = touch_ = 0;
        return vr::VRInitError_Driver_Failed;
    }
    id_ = id;
    host_.TrackedDevicePoseUpdated(id_, GetPose(), sizeof(vr::DriverPose_t));
    return vr::VRInitError_None;
}

bool Device::update(Axes axes) {
    const auto x_status =
        x_ ? input_.UpdateScalarComponent(x_, axes.x, 0) : vr::VRInputError_InvalidHandle;
    const auto y_status =
        y_ ? input_.UpdateScalarComponent(y_, axes.y, 0) : vr::VRInputError_InvalidHandle;
    const auto touch_status =
        touch_ ? input_.UpdateBooleanComponent(touch_, axes.x != 0 || axes.y != 0, 0)
               : vr::VRInputError_InvalidHandle;
    return x_status == ok && y_status == ok && touch_status == ok;
}

void Device::neutralize() {
    update({});
    reader_.reset();
}

void Device::Deactivate() {
    if (id_ == vr::k_unTrackedDeviceIndexInvalid)
        return;
    neutralize();
    const auto previous = id_;
    id_ = vr::k_unTrackedDeviceIndexInvalid;
    host_.TrackedDevicePoseUpdated(previous, GetPose(), sizeof(vr::DriverPose_t));
    x_ = y_ = touch_ = 0;
}

void Device::EnterStandby() {
    standby_ = true;
    if (id_ != vr::k_unTrackedDeviceIndexInvalid)
        neutralize();
}

void Device::wake() {
    reader_.reset();
    standby_ = false;
}

void Device::frame(Clock::time_point now) {
    if (id_ == vr::k_unTrackedDeviceIndexInvalid)
        return;
    if (!update(standby_ ? Axes{} : reader_.read(now)))
        neutralize();
    host_.TrackedDevicePoseUpdated(id_, GetPose(), sizeof(vr::DriverPose_t));
}

void* Device::GetComponent(const char*) {
    return nullptr;
}

void Device::DebugRequest(const char*, char* response, std::uint32_t size) {
    if (response && size)
        response[0] = '\0';
}

vr::DriverPose_t Device::GetPose() {
    vr::DriverPose_t pose{};
    pose.qWorldFromDriverRotation.w = 1;
    pose.qDriverFromHeadRotation.w = 1;
    pose.qRotation.w = 1;
    pose.result = vr::TrackingResult_Uninitialized;
    pose.deviceIsConnected = id_ != vr::k_unTrackedDeviceIndexInvalid;
    pose.poseIsValid = false;
    return pose;
}
}

extern "C" __attribute__((visibility("default"))) void* HmdDriverFactory(const char* interface_name,
                                                                         int* return_code) {
    static locomotion::Provider provider(locomotion::default_input_directories(), "/tmp/katwalk");
    const bool matches = interface_name &&
                         std::strcmp(interface_name, vr::IServerTrackedDeviceProvider_Version) == 0;
    if (return_code)
        *return_code = matches ? vr::VRInitError_None : vr::VRInitError_Init_InterfaceNotFound;
    return matches ? static_cast<vr::IServerTrackedDeviceProvider*>(&provider) : nullptr;
}
