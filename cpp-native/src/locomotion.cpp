#include "daemon_core.hpp"

#include <algorithm>
#include <cmath>
#include <limits>
#include <stdexcept>

namespace kat {

using Clock = std::chrono::steady_clock;
using namespace std::chrono_literals;

// Keep the existing model tuning separate from profile-controlled settings.
static constexpr auto motion_history_expiry = 250ms;
static constexpr auto cadence_expiry = 1500ms;
static constexpr auto gait_stop_delay = 230ms;
static constexpr auto sprint_engage_delay = 200ms;
static constexpr double initial_sample_seconds = 0.02;
static constexpr double reference_sample_seconds = 0.011;
static constexpr double minimum_step_interval_seconds = 0.15;
static constexpr double maximum_cadence_hz = 4.0;
static constexpr double cadence_smoothing = 0.5;
static constexpr double cadence_decay = 0.90;
static constexpr double movement_threshold = 0.03;
static constexpr double stopped_speed_threshold = 0.02;
static constexpr double heading_deadzone_multiplier = 1.8;
static constexpr double sprint_release_ratio = 0.95;

static std::optional<double> json_number(const Json& values, const char* key) {
    if (!values.is_object() || !values.contains(key)) {
        return std::nullopt;
    }

    const auto& value = values.at(key);

    if (value.is_number()) {
        const double number = value.get<double>();

        return std::isfinite(number) ? std::optional<double>(number) : std::nullopt;
    }

    if (!value.is_string()) {
        return std::nullopt;
    }

    // Older profiles can store numeric settings as strings.
    try {
        const auto& text = value.get_ref<const std::string&>();
        std::size_t consumed = 0;
        const double number = std::stod(text, &consumed);

        if (consumed == text.size() && std::isfinite(number)) {
            return number;
        }
    } catch (const std::invalid_argument&) {
        return std::nullopt;
    } catch (const std::out_of_range&) {
        return std::nullopt;
    }

    return std::nullopt;
}

double heading_deg(const std::array<double, 4>& quat) {
    const auto [w, x, y, z] = quat;
    const double norm = w * w + x * x + y * y + z * z;
    const double test = x * w - y * z;
    constexpr double rad_to_deg = 180.0 / 3.14159265358979323846;

    if (test > 0.4995 * norm)
        return 2.0 * std::atan2(y, x) * rad_to_deg;

    if (test < -0.4995 * norm)
        return -2.0 * std::atan2(y, x) * rad_to_deg;

    return std::atan2(2.0 * (w * y + x * z), 1.0 - 2.0 * (x * x + y * y)) * rad_to_deg;
}

double angle_confine(double degrees) {
    double result = std::fmod(degrees + 180.0, 360.0);

    if (result < 0.0)
        result += 360.0;

    return result - 180.0;
}

std::pair<double, double> stick_from_state(double direction_deg, double speed, double hmd_yaw_deg,
                                           double max_speed) {
    const double magnitude = max_speed <= 0.0 ? 0.0 : std::clamp(speed / max_speed, 0.0, 1.0);

    if (magnitude <= 0.0)
        return {0.0, 0.0};

    constexpr double deg_to_rad = 3.14159265358979323846 / 180.0;
    const double relative = (direction_deg - hmd_yaw_deg) * deg_to_rad;

    return {std::sin(relative) * magnitude, std::cos(relative) * magnitude};
}

struct NumericSetting {
    const char* key;
    double LocomotionParams::* member;
};

// Settings shared by profile loading and live updates.
static constexpr NumericSetting numeric_settings[] = {
    {"speed_multiplier", &LocomotionParams::speed_multiplier},
    {"deadzone", &LocomotionParams::deadzone},
    {"accuracy", &LocomotionParams::accuracy},
    {"player_height", &LocomotionParams::player_height},
    {"forward_sens", &LocomotionParams::forward_sens},
    {"lateral_sens", &LocomotionParams::lateral_sens},
    {"back_sens", &LocomotionParams::back_sens},
    {"walk_speed_type", &LocomotionParams::walk_speed_type},
    {"constant_speed", &LocomotionParams::constant_speed},
    {"cruise_enabled", &LocomotionParams::cruise_enabled},
    {"cruise_speed", &LocomotionParams::cruise_speed},
    {"cruise_engage_s", &LocomotionParams::cruise_engage_s},
    {"sprint_threshold", &LocomotionParams::sprint_threshold},
    {"speed_scale", &LocomotionParams::speed_scale},
    {"base_scale", &LocomotionParams::base_scale},
    {"accel_up", &LocomotionParams::accel_up},
    {"accel_down", &LocomotionParams::accel_down},
    {"cadence_gain", &LocomotionParams::cadence_gain},
    {"min_cadence", &LocomotionParams::min_cadence},
};

LocomotionParams LocomotionParams::from_json(const Json& values) {
    LocomotionParams params;

    for (const auto& setting : numeric_settings) {
        if (const auto value = json_number(values, setting.key))
            params.*setting.member = *value;
    }

    if (const auto mode = json_number(values, "pace_model"))
        params.pace_model = *mode;

    return params;
}

LocomotionModel::LocomotionModel(LocomotionParams params) : params_(std::move(params)) {}

bool LocomotionModel::update_cruise(Clock::time_point now, bool moving) {
    if (params_.cruise_enabled < 0.5) {
        cruise_on_ = false;
        cruise_since_.reset();

        return false;
    }

    const double forward = std::cos(move_offset_ * 3.14159265358979323846 / 180.0);

    if (moving && forward < 0.0) {
        cruise_on_ = false;
        cruise_since_.reset();
    } else if (moving && forward >= 0.0) {
        if (!cruise_since_)
            cruise_since_ = now;

        if (std::chrono::duration<double>(now - *cruise_since_).count() >= params_.cruise_engage_s)
            cruise_on_ = true;
    }

    return cruise_on_;
}

std::pair<double, double>
LocomotionModel::active_foot(const std::optional<std::pair<std::int16_t, std::int16_t>>& left,
                             const std::optional<std::pair<std::int16_t, std::int16_t>>& right,
                             bool ground_left, bool ground_right) {
    const auto l = ground_left && left ? *left : std::pair<std::int16_t, std::int16_t>{0, 0};
    const auto r = ground_right && right ? *right : std::pair<std::int16_t, std::int16_t>{0, 0};
    const auto lm =
        static_cast<double>(l.first) * l.first + static_cast<double>(l.second) * l.second;
    const auto rm =
        static_cast<double>(r.first) * r.first + static_cast<double>(r.second) * r.second;
    const auto chosen = lm >= rm ? l : r;

    return {static_cast<double>(chosen.first), static_cast<double>(chosen.second)};
}

bool LocomotionModel::set(const std::string& key, double value) {
    if (!std::isfinite(value))
        return false;

    // A model change must discard the previous movement history.
    if (key == "pace_model") {
        if (value < 0.0 || value > 2.0)
            return false;

        if (params_.pace_model != value)
            reset_motion();

        params_.pace_model = value;
        return true;
    }

    for (const auto& setting : numeric_settings) {
        if (key == setting.key) {
            params_.*setting.member = value;
            return true;
        }
    }

    return false;
}

void LocomotionModel::reset_motion() noexcept {
    speed_ = 0.0;
    direction_ = heading_;
    move_offset_ = 0.0;
    amp_ = 0.0;
    energy_ = 0.0;
    sprinting_ = false;
    last_update_.reset();
    last_motion_.reset();
    sprint_since_.reset();
    cadence_ = 0.0;
    last_step_.reset();
    last_foot_ = 0;
    previous_ground_left_ = false;
    previous_ground_right_ = false;
    cruise_on_ = false;
    cruise_since_.reset();
}

void LocomotionModel::update_cadence(bool ground_left, bool ground_right, Clock::time_point now,
                                     double sample_intervals) {
    char new_contact = 0;

    if (ground_left && !previous_ground_left_)
        new_contact = 'L';
    else if (ground_right && !previous_ground_right_)
        new_contact = 'R';

    previous_ground_left_ = ground_left;
    previous_ground_right_ = ground_right;

    if (new_contact && new_contact != last_foot_) {
        if (last_step_) {
            const double step_interval = std::chrono::duration<double>(now - *last_step_).count();

            if (step_interval > minimum_step_interval_seconds) {
                cadence_ += cadence_smoothing *
                            (std::min(maximum_cadence_hz, 1.0 / step_interval) - cadence_);
            }
        }

        last_step_ = now;
        last_foot_ = new_contact;
        ++steps_;
    }

    if (!last_step_ || now - *last_step_ > cadence_expiry) {
        cadence_ *= std::pow(cadence_decay, sample_intervals);
        last_step_.reset();
        last_foot_ = 0;
    }
}

void LocomotionModel::update_sprint(bool gait, bool moving, double output_speed,
                                    Clock::time_point now) {
    if (gait) {
        if (!moving ||
            (sprinting_ && output_speed < params_.sprint_threshold * sprint_release_ratio)) {
            sprinting_ = false;
            sprint_since_.reset();
        } else if (!sprinting_ && output_speed >= params_.sprint_threshold) {
            if (!sprint_since_)
                sprint_since_ = now;

            sprinting_ = now - *sprint_since_ >= sprint_engage_delay;
        } else if (!sprinting_) {
            sprint_since_.reset();
        }
    } else
        sprinting_ = moving && output_speed >= params_.sprint_threshold;
}

LocomotionState
LocomotionModel::update(const std::optional<std::array<double, 4>>& body_quat,
                        const std::optional<std::pair<std::int16_t, std::int16_t>>& foot_left,
                        const std::optional<std::pair<std::int16_t, std::int16_t>>& foot_right,
                        bool ground_left, bool ground_right, Clock::time_point now) {
    const bool responsive = params_.pace_model >= 1.5;
    const bool gait = params_.pace_model >= 0.5 && !responsive;
    const bool modern = responsive || gait;
    // Do not carry motion history across a gap in sensor measurements.
    if (modern && last_update_ && now - *last_update_ > motion_history_expiry)
        reset_motion();

    const double dt =
        last_update_ ? std::max(0.0, std::chrono::duration<double>(now - *last_update_).count())
                     : initial_sample_seconds;
    const double sample_intervals = modern && last_update_ ? dt / reference_sample_seconds : 1.0;
    last_update_ = now;

    if (body_quat)
        heading_ = -heading_deg(*body_quat);

    update_cadence(ground_left, ground_right, now, sample_intervals);

    const auto [foot_x, foot_y] = active_foot(foot_left, foot_right, ground_left, ground_right);
    double magnitude = std::hypot(foot_x, foot_y);

    if (magnitude < params_.deadzone)
        magnitude = 0.0;

    const double smoothing = 0.10 + 0.40 * std::clamp(params_.accuracy, 0.0, 1.0);

    if (responsive) {
        if (magnitude > 0.0) {
            const double next = std::atan2(-foot_x, foot_y) * (180.0 / 3.14159265358979323846);
            speed_ *=
                std::max(0.0, std::cos((next - move_offset_) * (3.14159265358979323846 / 180.0)));
            move_offset_ = next;
        }

        amp_ = magnitude * params_.base_scale;
    } else if (gait) {
        const double tau = .65 - .40 * std::clamp(params_.accuracy, 0.0, 1.0);
        const double input = magnitude * params_.base_scale;

        if (magnitude > 0.0)
            last_motion_ = now;

        energy_ += -std::expm1(-dt / tau) * (input * input - energy_);

        if (!last_motion_ || now - *last_motion_ >= gait_stop_delay ||
            (!foot_left && !foot_right)) {
            energy_ = 0.0;
            last_motion_.reset();
        }

        amp_ = std::sqrt(std::max(0.0, energy_));
    } else {
        amp_ += smoothing * (magnitude * params_.base_scale - amp_);
    }
    bool moving = amp_ > movement_threshold;

    double target = 0.0;

    if (moving) {
        target = params_.walk_speed_type >= 0.5
                     ? params_.constant_speed * params_.speed_multiplier
                     : amp_ * params_.speed_scale * params_.speed_multiplier;
    }

    if (modern) {
        const double response = target > speed_ ? params_.accel_up : params_.accel_down;

        if (!foot_left && !foot_right) {
            speed_ = 0.0;
            cruise_on_ = false;
            cruise_since_.reset();
        } else if (responsive) {
            const double noise = std::max(movement_threshold,
                                          std::abs(params_.deadzone * params_.base_scale *
                                                   params_.speed_scale * params_.speed_multiplier));
            const double band = noise * (6.0 - 4.0 * std::clamp(params_.accuracy, 0.0, 1.0));
            const double innovation = std::clamp(std::abs(target - speed_) / band, 0.0, 1.0);
            const double response_gain =
                1.0 - std::pow(1.0 - std::clamp(response, 0.0, 1.0),
                               sample_intervals * (1.0 + 3.0 * innovation));
            speed_ += response_gain * (target - speed_);
        } else {
            const double tau = .02 / std::clamp(response, .05, .9);
            speed_ += -std::expm1(-dt / tau) * (target - speed_);
        }
    } else if (target > speed_)
        speed_ = std::min(target, speed_ + params_.accel_up);
    else
        speed_ += params_.accel_down * (target - speed_);

    if (speed_ < stopped_speed_threshold)
        speed_ = 0.0;

    if (responsive)
        moving = speed_ > movement_threshold;

    if (magnitude >= params_.deadzone * heading_deadzone_multiplier)
        move_offset_ = std::atan2(-foot_x, foot_y) * (180.0 / 3.14159265358979323846);

    if (update_cruise(now, moving)) {
        speed_ = std::max(speed_, params_.cruise_speed * params_.speed_multiplier);
        moving = true;
    }

    const double radians = move_offset_ * (3.14159265358979323846 / 180.0);
    const double cosine = std::cos(radians);
    const double vx = speed_ * std::sin(radians) * params_.lateral_sens;
    const double vy = speed_ * cosine * (cosine >= 0.0 ? params_.forward_sens : params_.back_sens);
    const double output_speed = std::hypot(vx, vy);
    const double output_offset =
        output_speed > 1e-6 ? std::atan2(vx, vy) * (180.0 / 3.14159265358979323846) : move_offset_;
    direction_ = heading_ + output_offset;

    update_sprint(gait, moving, output_speed, now);

    LocomotionState state;
    state.heading = heading_;
    state.direction = direction_;
    state.speed = output_speed;
    state.cadence_spm = static_cast<int>(std::nearbyint(cadence_ * 60.0));
    state.steps = steps_;
    state.moving = moving;
    state.sprinting = sprinting_;

    if (foot_left)
        state.foot_left = {foot_left->first, foot_left->second};

    if (foot_right)
        state.foot_right = {foot_right->first, foot_right->second};

    return state;
}

} // namespace kat
