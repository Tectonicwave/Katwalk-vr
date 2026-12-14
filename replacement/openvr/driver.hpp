#pragma once
#include "transport.hpp"
#include <openvr_driver.h>
#include <memory>

namespace locomotion {
class Device final : public vr::ITrackedDeviceServerDriver {
  public:
    Device(vr::IVRServerDriverHost& host, vr::IVRDriverInput& input, vr::IVRProperties& properties,
           std::vector<std::string> directories);
    vr::EVRInitError Activate(std::uint32_t id) override;
    void Deactivate() override;
    void EnterStandby() override;
    void* GetComponent(const char*) override;
    void DebugRequest(const char*, char* response, std::uint32_t size) override;
    vr::DriverPose_t GetPose() override;
    void wake();
    void frame(Clock::time_point now);

  private:
    bool update(Axes axes);
    void neutralize();
    vr::IVRServerDriverHost& host_;
    vr::IVRDriverInput& input_;
    vr::CVRPropertyHelpers properties_;
    InputReader reader_;
    vr::TrackedDeviceIndex_t id_ = vr::k_unTrackedDeviceIndexInvalid;
    vr::VRInputComponentHandle_t x_ = 0, y_ = 0, touch_ = 0;
    bool standby_ = false;
};

class Provider final : public vr::IServerTrackedDeviceProvider {
  public:
    Provider(std::vector<std::string> input_directories, std::string pose_directory);
    vr::EVRInitError Init(vr::IVRDriverContext* context) override;
    void Cleanup() override;
    const char* const* GetInterfaceVersions() override;
    void RunFrame() override;
    bool ShouldBlockStandbyMode() override;
    void EnterStandby() override;
    void LeaveStandby() override;

  private:
    void publish(const std::optional<Matrix>& head);
    std::vector<std::string> input_directories_;
    std::unique_ptr<Device> device_;
    vr::IVRServerDriverHost* host_ = nullptr;
    vr::IVRDriverLog* log_ = nullptr;
    PoseWriter pose_writer_;
    bool standby_ = false;
    bool pose_error_ = false;
};
}
