#pragma once

#include "common.hpp"
#include "config.hpp"

#include <array>
#include <chrono>
#include <cstdint>
#include <fstream>
#include <optional>
#include <span>
#include <string>
#include <utility>
#include <vector>

namespace kat {

inline constexpr std::array<std::uint8_t, 3> kFrameHeader{0x1f, 0x55, 0xaa};
inline constexpr std::size_t kSensorFrameSize = 32;

struct SensorFrame {
    std::optional<std::uint8_t> type;
    std::optional<std::uint8_t> subtype;
    std::string kind{"invalid"};
    std::optional<int> role;
    std::optional<std::array<double, 4>> quat;
    std::optional<std::pair<std::int16_t, std::int16_t>> foot;
    bool idle{false};
    bool recenter{false};
    bool changed{false};
    std::optional<bool> contact;
    std::optional<int> heart_rate;
    std::optional<int> battery;
    std::optional<int> firmware;
    std::vector<std::uint8_t> raw;
};

std::span<const std::uint8_t> align_frame(std::span<const std::uint8_t> bytes);
bool valid_quaternion(const std::array<double, 4>& quaternion);

class SensorDecoder {
  public:
    SensorFrame parse(std::span<const std::uint8_t> bytes);
    void reset();

  private:
    std::array<std::optional<int>, 3> slots_{};
    std::optional<bool> direction_button_;
};

double heading_deg(const std::array<double, 4>& quat);
double angle_confine(double degrees);
std::pair<double, double> stick_from_state(double direction_deg, double speed,
                                           double hmd_yaw_deg = 0.0, double max_speed = 5.0);

struct LocomotionParams {
    double speed_multiplier{1.0};
    double deadzone{60.0};
    double accuracy{0.35};
    double player_height{1.78};
    double forward_sens{1.0};
    double lateral_sens{1.0};
    double back_sens{1.0};
    double walk_speed_type{0.0};
    double constant_speed{4.0};
    double cruise_enabled{0.0};
    double cruise_speed{3.5};
    double cruise_engage_s{1.0};
    double sprint_threshold{3.8};
    double speed_scale{1.0};
    double base_scale{1.0 / 350.0};
    double accel_up{0.15};
    double accel_down{0.30};
    double cadence_gain{1.5};
    double min_cadence{1.4};
    // 0: legacy locomotion model; 1: time-based gait; 2: responsive measured pace.
    double pace_model{0.0};

    static LocomotionParams from_json(const Json& values);
};

struct LocomotionState {
    double heading{0.0};
    double direction{0.0};
    double speed{0.0};
    int cadence_spm{0};
    std::uint64_t steps{0};
    bool moving{false};
    bool sprinting{false};
    std::array<int, 2> foot_left{0, 0};
    std::array<int, 2> foot_right{0, 0};
};

class LocomotionModel {
  public:
    explicit LocomotionModel(LocomotionParams params = {});

    LocomotionState
    update(const std::optional<std::array<double, 4>>& body_quat,
           const std::optional<std::pair<std::int16_t, std::int16_t>>& foot_left,
           const std::optional<std::pair<std::int16_t, std::int16_t>>& foot_right,
           bool ground_left = false, bool ground_right = false,
           std::chrono::steady_clock::time_point now = std::chrono::steady_clock::now());
    bool set(const std::string& key, double value);
    void reset_motion() noexcept;

    double heading() const noexcept {
        return heading_;
    }

    double speed() const noexcept {
        return speed_;
    }

    void set_speed(double speed) noexcept {
        speed_ = speed;
    }

    const LocomotionParams& params() const noexcept {
        return params_;
    }

  private:
    void update_cadence(bool ground_left, bool ground_right,
                        std::chrono::steady_clock::time_point now, double sample_intervals);
    void update_sprint(bool gait, bool moving, double output_speed,
                       std::chrono::steady_clock::time_point now);
    bool update_cruise(std::chrono::steady_clock::time_point now, bool moving);
    static std::pair<double, double>
    active_foot(const std::optional<std::pair<std::int16_t, std::int16_t>>& left,
                const std::optional<std::pair<std::int16_t, std::int16_t>>& right, bool ground_left,
                bool ground_right);

    LocomotionParams params_;
    double heading_{0.0};
    double speed_{0.0};
    double direction_{0.0};
    double move_offset_{0.0};
    double amp_{0.0};
    double energy_{0.0};
    bool sprinting_{false};
    std::optional<std::chrono::steady_clock::time_point> last_update_;
    std::optional<std::chrono::steady_clock::time_point> last_motion_;
    std::optional<std::chrono::steady_clock::time_point> sprint_since_;
    double cadence_{0.0};
    std::uint64_t steps_{0};
    std::optional<std::chrono::steady_clock::time_point> last_step_;
    char last_foot_{0};
    bool previous_ground_left_{false};
    bool previous_ground_right_{false};
    bool cruise_on_{false};
    std::optional<std::chrono::steady_clock::time_point> cruise_since_;
};

class HmdYaw {
  public:
    explicit HmdYaw(std::string path = "/tmp/katwalk/poses") : path_(std::move(path)) {}

    ~HmdYaw();
    HmdYaw(const HmdYaw&) = delete;
    HmdYaw& operator=(const HmdYaw&) = delete;

    bool start();
    std::optional<double>
    poll(std::chrono::steady_clock::time_point now = std::chrono::steady_clock::now());
    void stop();

  private:
    bool attach();
    void drop();

    std::string path_;
    safety::UniqueFd fd_;
    std::optional<double> yaw_;
    std::optional<std::uint32_t> last_sequence_;
    std::chrono::steady_clock::time_point last_change_{};
    std::chrono::steady_clock::time_point next_try_{};
    std::chrono::steady_clock::time_point next_identity_check_{};
};

class StickWriter {
  public:
    StickWriter();
    explicit StickWriter(const std::vector<fs::path>& paths);
    ~StickWriter();
    StickWriter(const StickWriter&) = delete;
    StickWriter& operator=(const StickWriter&) = delete;

    void write(double x, double y, bool sprint = false, bool jump = false);
    void close();

  private:
    std::vector<safety::UniqueFd> output_files_;
    std::uint32_t sequence_{0};
};

class VirtualGamepad {
  public:
    explicit VirtualGamepad(const std::string& name = "katwalk-linux Gamepad");
    ~VirtualGamepad();
    VirtualGamepad(const VirtualGamepad&) = delete;
    VirtualGamepad& operator=(const VirtualGamepad&) = delete;

    void left_stick(double x, double y);
    void button(std::uint16_t code, bool pressed);
    void set_locomotion(double x, double y, bool sprint = false, bool jump = false);
    void close();

  private:
    void emit(std::uint16_t type, std::uint16_t code, std::int32_t value);
    safety::UniqueFd fd_;
    bool created_{false};
};

class MotionRecorder {
  public:
    MotionRecorder() = default;
    ~MotionRecorder();
    MotionRecorder(const MotionRecorder&) = delete;
    MotionRecorder& operator=(const MotionRecorder&) = delete;

    std::string start(const std::string& label, const fs::path& directory = {});
    void stop();
    void write(std::chrono::steady_clock::time_point now, const SensorFrame& frame);
    Json status() const;

  private:
    std::string label_;
    std::string path_;
    std::ofstream file_;
    std::uint64_t count_{0};
    std::chrono::steady_clock::time_point started_{};
};

std::array<std::uint8_t, 16> encode_stick_frame(double x, double y, bool sprint, bool jump,
                                                std::uint32_t sequence);
int daemon_main(int argc, char** argv);

} // namespace kat
