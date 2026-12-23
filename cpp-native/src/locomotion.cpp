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
static constexpr auto gait_peak_window = 400ms;
static constexpr auto turn_rate_window = 500ms;
static constexpr auto sprint_engage_delay = 200ms;
static constexpr auto sprint_release_grace = 70ms;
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
static constexpr double sprint_hard_release_ratio = 0.90;
static constexpr double weak_uncorroborated_turn_tau = 0.09;

// Bilateral direction pipeline constants (validated in the Rust runtime).
static constexpr auto pair_window = 700ms;
static constexpr auto bilateral_activity_window = 350ms;
static constexpr double pair_direction_limit = 45.0;
static constexpr double reversal_angle_degrees = 90.0;
static constexpr double coarse_step_threshold = 400.0 / 350.0;
static constexpr double foot_direction_tau_seconds = 0.045;
static constexpr double direction_response_start_deg = 10.0;
static constexpr double direction_response_fast_factor = 0.15;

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

    return std::atan2(2.0 * (w * y + x * z), norm - 2.0 * (x * x + y * y)) * rad_to_deg;
}

double angle_confine(double degrees) {
    double result = std::fmod(degrees + 180.0, 360.0);

    if (result < 0.0)
        result += 360.0;

    return result - 180.0;
}

// The direction helpers below mirror the validated Rust runtime (movement.rs):
// per-foot direction filtering, calibrated yaw correction and the bilateral
// acceptance gate used by the paired-steering pipeline.
static double response_tau(double response) {
    return 0.02 / std::clamp(response, 0.05, 0.9);
}

// Correct measured forward-gait yaw without changing vector magnitude. Do not
// extrapolate to sideways or backward gait.
static std::pair<double, double>
correct_shoe_yaw(double x, double y, double magnitude, const std::array<double, 2>& bias,
                 double forward_weight) {
    if ((bias[0] == 0.0 && bias[1] == 0.0) || forward_weight == 0.0)
        return {x, y};

    static const double ln_scale = std::log(3000.0 / 200.0);
    const double pace_blend =
        std::clamp(std::log(std::max(magnitude, 200.0) / 200.0) / ln_scale, 0.0, 1.0);
    const double angle = (bias[0] * (1.0 - pace_blend) + bias[1] * pace_blend) * forward_weight;
    const double radians = angle * (3.14159265358979323846 / 180.0);
    const double sin_value = std::sin(radians);
    const double cos_value = std::cos(radians);

    return {x * cos_value - y * sin_value, y * cos_value + x * sin_value};
}

static double gait_yaw_weight(double angle_degrees) {
    // Smoothly withdraw forward calibration for unmeasured lateral/backward steps.
    const double direction_blend =
        std::clamp((std::abs(angle_confine(angle_degrees)) - 25.0) / 35.0, 0.0, 1.0);

    return 1.0 - direction_blend * direction_blend * (3.0 - 2.0 * direction_blend);
}

// Respond faster to measured steering changes; smooth small alternating-shoe
// variations. Unpaired changes keep the base response.
static double direction_time_factor(double delta, bool corroborated) {
    if (!corroborated)
        return 1.0;

    const double direction_blend =
        std::clamp((std::abs(delta) - direction_response_start_deg) /
                       (70.0 - direction_response_start_deg),
                   0.0, 1.0);

    return 1.0 + (direction_response_fast_factor - 1.0) * direction_blend * direction_blend *
                      (3.0 - 2.0 * direction_blend);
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

std::pair<double, double> stick_for_game(const LocomotionState& state,
                                        const LocomotionParams& params,
                                        std::optional<double> hmd_yaw,
                                        double calibrated_heading,
                                        std::optional<double> calibrated_hmd,
                                        std::uint32_t recenter_sequence) {
    const double local_angle = state.direction - state.heading;
    double angle = local_angle;
    // Do not mix unrelated tracking origins before recenter. Games with their
    // own headset-guided steering already apply head rotation themselves.
    if (params.heading_mode < 0.5 && recenter_sequence != 0) {
        angle -= state.heading - calibrated_heading;
        if (calibrated_hmd)
            angle += hmd_yaw.value_or(*calibrated_hmd) - *calibrated_hmd;
    }

    const bool variable_gait = params.pace_model >= 0.5 && params.pace_model < 1.5 &&
                               params.walk_speed_type < 0.5 && params.cruise_enabled < 0.5;
    const double headroom = variable_gait ? std::clamp(params.speed_headroom, 1.0, 1.4) : 1.0;
    const double raw = std::max(state.speed / 5.0, 0.0);
    const double knee = 2.0 - headroom;
    double magnitude;
    if (raw <= knee || headroom == 1.0)
        magnitude = std::min(raw, 1.0);
    else if (raw >= headroom)
        magnitude = 1.0;
    else {
        const double blend = (raw - knee) / (headroom - knee);
        magnitude = knee + (1.0 - knee) * (2.0 * blend - blend * blend);
    }
    // Reuse the existing vector conversion without changing the public linear
    // helper or its callers' max_speed contract.
    return stick_from_state(angle, magnitude, 0.0, 1.0);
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
    {"paired_steering", &LocomotionParams::paired_steering},
    {"left_gait_yaw", &LocomotionParams::left_gait_yaw},
    {"right_gait_yaw", &LocomotionParams::right_gait_yaw},
    {"left_gait_yaw_fast", &LocomotionParams::left_gait_yaw_fast},
    {"right_gait_yaw_fast", &LocomotionParams::right_gait_yaw_fast},
    {"gait_yaw_fade_start", &LocomotionParams::gait_yaw_fade_start},
    {"gait_yaw_fade_end", &LocomotionParams::gait_yaw_fade_end},
    {"turn_slowdown", &LocomotionParams::turn_slowdown},
    {"speed_headroom", &LocomotionParams::speed_headroom},
    {"heading_mode", &LocomotionParams::heading_mode},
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
    } else if (!cruise_on_) {
        // An interrupted walk cannot count toward initial cruise engagement.
        // Already latched cruise retains its documented hold-until-backstep behavior.
        cruise_since_.reset();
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

void LocomotionModel::update_foot_direction(std::optional<FootDirection>& slot,
                                            std::int16_t foot_x, std::int16_t foot_y,
                                            Clock::time_point now, double elapsed_seconds) {
    constexpr double rad_to_deg = 180.0 / 3.14159265358979323846;
    const double x = -static_cast<double>(foot_x);
    const double y = static_cast<double>(foot_y);
    const double magnitude = std::hypot(x, y);

    if (magnitude < std::max(params_.deadzone, 1e-6))
        return;

    const FootDirection observed{now, x / magnitude, y / magnitude, magnitude};

    if (!slot || now - slot->at > pair_window) {
        slot = observed;
        return;
    }

    if (std::abs(angle_confine(std::atan2(observed.x, observed.y) * rad_to_deg -
                               std::atan2(slot->x, slot->y) * rad_to_deg)) >=
        pair_direction_limit) {
        // Deliberate turns reset the estimate instead of blending through them.
        slot = observed;
        return;
    }

    const double gain = -std::expm1(-elapsed_seconds / foot_direction_tau_seconds);
    const double weight = (1.0 - gain) * slot->weight + gain * magnitude;

    slot = FootDirection{
        now,
        ((1.0 - gain) * slot->weight * slot->x + gain * magnitude * observed.x) / weight,
        ((1.0 - gain) * slot->weight * slot->y + gain * magnitude * observed.y) / weight,
        weight};
}

std::optional<double>
LocomotionModel::paired_direction(const std::array<std::optional<FootDirection>, 2>& feet,
                                  Clock::time_point now, double measured_direction,
                                  double previous_direction,
                                  const std::array<std::array<double, 2>, 2>& biases,
                                  double forward_weight) const {
    constexpr double rad_to_deg = 180.0 / 3.14159265358979323846;
    const FootDirection* left = feet[0] ? &*feet[0] : nullptr;
    const FootDirection* right = feet[1] ? &*feet[1] : nullptr;

    if (!left || !right || now - left->at > pair_window || now - right->at > pair_window)
        return std::nullopt;

    const auto [left_x, left_y] =
        correct_shoe_yaw(left->x, left->y, left->weight, biases[0], forward_weight);
    const auto [right_x, right_y] =
        correct_shoe_yaw(right->x, right->y, right->weight, biases[1], forward_weight);

    if (std::abs(angle_confine(std::atan2(left_x, left_y) * rad_to_deg -
                               std::atan2(right_x, right_y) * rad_to_deg)) >=
            pair_direction_limit ||
        std::abs(angle_confine(measured_direction - previous_direction)) >=
            pair_direction_limit)
        return std::nullopt;

    const double left_magnitude = std::hypot(left_x, left_y);
    const double right_magnitude = std::hypot(right_x, right_y);

    if (left_magnitude <= 1e-6 || right_magnitude <= 1e-6)
        return std::nullopt;

    return std::atan2(left_x / left_magnitude + right_x / right_magnitude,
                      left_y / left_magnitude + right_y / right_magnitude) *
           rad_to_deg;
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
    sprint_below_since_.reset();
    cadence_ = 0.0;
    last_step_.reset();
    last_foot_ = 0;
    previous_ground_left_ = false;
    previous_ground_right_ = false;
    cruise_on_ = false;
    cruise_since_.reset();
    foot_directions_.fill(std::nullopt);
    last_active_left_.reset();
    last_active_right_.reset();
    last_coarse_motion_.reset();
    gait_peaks_.clear();
    heading_window_.clear();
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

double LocomotionModel::update_turn_rate(Clock::time_point now,
                                         double previous_heading, bool gait) {
    if (!gait || params_.turn_slowdown <= 0.0) {
        heading_window_.clear();
        return 0.0;
    }
    // Net rotation over half a second, not instantaneous strap oscillation.
    const double unwrapped = heading_window_.empty()
        ? heading_ : heading_window_.back().second + angle_confine(heading_ - previous_heading);
    heading_window_.emplace_back(now, unwrapped);
    while (heading_window_.size() > 2 &&
           now - heading_window_[1].first >= turn_rate_window)
        heading_window_.pop_front();
    const auto& first = heading_window_.front();
    const double elapsed = std::chrono::duration<double>(now - first.first).count();
    return elapsed >= 0.5 ? (unwrapped - first.second) / elapsed : 0.0;
}

void LocomotionModel::expire_gait_motion() noexcept {
    energy_ = 0.0;
    gait_peaks_.clear();
    last_motion_.reset();
    last_coarse_motion_.reset();
    last_active_left_.reset();
    last_active_right_.reset();
    amp_ = 0.0;
    speed_ = 0.0;
}

void LocomotionModel::update_sprint(bool gait, bool moving, bool inhibited, double output_speed,
                                    Clock::time_point now) {
    const auto clear = [&] {
        sprinting_ = false;
        sprint_since_.reset();
        sprint_below_since_.reset();
    };
    if (gait) {
        if (!moving || inhibited) {
            clear();
        } else if (sprinting_) {
            if (output_speed < params_.sprint_threshold * sprint_hard_release_ratio) {
                clear();
            } else if (output_speed < params_.sprint_threshold * sprint_release_ratio) {
                if (!sprint_below_since_)
                    sprint_below_since_ = now;
                if (now - *sprint_below_since_ >= sprint_release_grace)
                    clear();
            } else {
                sprint_below_since_.reset();
            }
        } else if (output_speed >= params_.sprint_threshold) {
            if (!sprint_since_)
                sprint_since_ = now;
            sprinting_ = now - *sprint_since_ >= sprint_engage_delay;
        } else {
            sprint_since_.reset();
        }
    } else {
        sprinting_ = moving && output_speed >= params_.sprint_threshold;
    }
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

    // Expire the previous episode before a returning shoe report can renew
    // its timestamp or inherit old bilateral/precision classification.
    if (gait && last_motion_ && now - *last_motion_ >= gait_stop_delay) {
        expire_gait_motion();
        sprinting_ = false;
        sprint_since_.reset();
        sprint_below_since_.reset();
    }

    const double previous_heading = heading_;
    if (body_quat)
        heading_ = -heading_deg(*body_quat);
    const double turn_rate = update_turn_rate(now, previous_heading, gait);

    update_cadence(ground_left, ground_right, now, sample_intervals);

    const auto [foot_x, foot_y] = active_foot(foot_left, foot_right, ground_left, ground_right);
    double magnitude = std::hypot(foot_x, foot_y);

    if (magnitude < params_.deadzone)
        magnitude = 0.0;

    // Bilateral direction state (validated in the Rust runtime): shoe activity
    // and coarse-motion memory track gait frames only. The direction
    // pipeline itself runs before the gait energy update because the strong-slip
    // test uses the previous frame's energy.
    const auto left_motion =
        ground_left && foot_left ? *foot_left : std::pair<std::int16_t, std::int16_t>{0, 0};
    const auto right_motion =
        ground_right && foot_right ? *foot_right : std::pair<std::int16_t, std::int16_t>{0, 0};
    const bool left_active = gait && foot_left &&
                             std::hypot(static_cast<double>(left_motion.first),
                                        static_cast<double>(left_motion.second)) >=
                                 params_.deadzone;
    const bool right_active = gait && foot_right &&
                              std::hypot(static_cast<double>(right_motion.first),
                                         static_cast<double>(right_motion.second)) >=
                                  params_.deadzone;

    if (left_active)
        last_active_left_ = now;
    if (right_active)
        last_active_right_ = now;

    // Recent larger pulses distinguish footfall troughs from deliberate small steps.
    if (gait && magnitude * params_.base_scale > coarse_step_threshold)
        last_coarse_motion_ = now;

    const auto recent = [now](const std::optional<Clock::time_point>& last) {
        return last && now - *last <= bilateral_activity_window;
    };

    bool single_foot = false;
    bool precision = false;
    bool direction_corroborated = false;
    bool direction_strong = false;
    std::optional<std::pair<double, double>> gait_direction;

    if (gait) {
        const bool unpaired = !(recent(last_active_left_) && recent(last_active_right_));
        precision = !recent(last_coarse_motion_);

        if (params_.paired_steering >= 0.5) {
            // Do not use a missing or stale shoe as corroboration.
            if (!foot_left)
                foot_directions_[0].reset();
            if (!foot_right)
                foot_directions_[1].reset();

            if (!last_motion_ || now - *last_motion_ >= gait_stop_delay)
                foot_directions_.fill(std::nullopt);

            update_foot_direction(foot_directions_[0], left_motion.first, left_motion.second, now,
                                  dt);
            update_foot_direction(foot_directions_[1], right_motion.first, right_motion.second,
                                  now, dt);
        } else {
            foot_directions_.fill(std::nullopt);
        }

        double net_x = 0.0;
        double net_y = 0.0;

        for (const auto& shoe : {left_motion, right_motion}) {
            const double shoe_x = static_cast<double>(shoe.first);
            const double shoe_y = static_cast<double>(shoe.second);

            if (std::hypot(shoe_x, shoe_y) >= params_.deadzone) {
                net_x -= shoe_x;
                net_y += shoe_y;
            }
        }

        constexpr double deg_to_rad = 3.14159265358979323846 / 180.0;
        constexpr double rad_to_deg = 180.0 / 3.14159265358979323846;
        const double net_magnitude = std::hypot(net_x, net_y);
        const double angle =
            net_magnitude >= params_.deadzone ? std::atan2(net_x, net_y)
                                              : move_offset_ * deg_to_rad;
        const double angle_degrees = angle * rad_to_deg;

        // Treat unpaired lateral motion as precise stepping; forward or backward
        // pulses may be ordinary gait.
        single_foot = unpaired && std::abs(std::sin(angle)) > std::abs(std::cos(angle));
        const double threshold =
            params_.deadzone * (single_foot || precision ? 1.0 : heading_deadzone_multiplier);

        if (net_magnitude >= threshold && magnitude >= threshold) {
            const bool calibrated = params_.paired_steering >= 0.5 && !single_foot && !precision;
            const bool bias_valid =
                params_.walk_speed_type < 0.5 && params_.cruise_enabled < 0.5 &&
                params_.gait_yaw_fade_start > 0.0 &&
                params_.gait_yaw_fade_end > params_.gait_yaw_fade_start &&
                std::isfinite(params_.left_gait_yaw) &&
                std::abs(params_.left_gait_yaw) <= 30.0 && std::isfinite(params_.right_gait_yaw) &&
                std::abs(params_.right_gait_yaw) <= 30.0 &&
                std::isfinite(params_.left_gait_yaw_fast) &&
                std::abs(params_.left_gait_yaw_fast) <= 30.0 &&
                std::isfinite(params_.right_gait_yaw_fast) &&
                std::abs(params_.right_gait_yaw_fast) <= 30.0;
            const std::array<std::array<double, 2>, 2> biases =
                calibrated && bias_valid
                    ? std::array<std::array<double, 2>, 2>{
                          {{params_.left_gait_yaw, params_.left_gait_yaw_fast},
                           {params_.right_gait_yaw, params_.right_gait_yaw_fast}}}
                    : std::array<std::array<double, 2>, 2>{{{{0.0, 0.0}}, {{0.0, 0.0}}}};
            const bool biases_active = biases[0][0] != 0.0 || biases[0][1] != 0.0 ||
                                       biases[1][0] != 0.0 || biases[1][1] != 0.0;

            double forward_weight = gait_yaw_weight(angle_degrees);

            if (params_.gait_yaw_fade_end > params_.gait_yaw_fade_start) {
                const double pace =
                    speed_ / std::max(params_.speed_scale * params_.speed_multiplier, 1e-6);
                const double pace_blend = std::clamp(
                    (pace - params_.gait_yaw_fade_start) /
                        (params_.gait_yaw_fade_end - params_.gait_yaw_fade_start),
                    0.0, 1.0);

                forward_weight *= 1.0 - pace_blend * pace_blend * (3.0 - 2.0 * pace_blend);
            }

            double measured_direction = angle_degrees;

            if (calibrated && biases_active) {
                const std::array<std::pair<std::int16_t, std::int16_t>, 2> shoes = {
                    left_motion, right_motion};
                double sum_x = 0.0;
                double sum_y = 0.0;

                for (std::size_t i = 0; i < shoes.size(); ++i) {
                    const double shoe_x = -static_cast<double>(shoes[i].first);
                    const double shoe_y = static_cast<double>(shoes[i].second);
                    const double shoe_magnitude = std::hypot(shoe_x, shoe_y);

                    if (shoe_magnitude >= params_.deadzone) {
                        const auto [corrected_x, corrected_y] =
                            correct_shoe_yaw(shoe_x, shoe_y, shoe_magnitude, biases[i],
                                             forward_weight);
                        sum_x += corrected_x;
                        sum_y += corrected_y;
                    }
                }

                if (std::hypot(sum_x, sum_y) >= params_.deadzone)
                    measured_direction = std::atan2(sum_x, sum_y) * rad_to_deg;
            }

            std::optional<double> paired_estimate;

            if (calibrated)
                paired_estimate = paired_direction(foot_directions_, now, measured_direction,
                                                   move_offset_, biases, forward_weight);

            const double left_direction =
                std::atan2(-static_cast<double>(left_motion.first),
                           static_cast<double>(left_motion.second)) *
                rad_to_deg;
            const double right_direction =
                std::atan2(-static_cast<double>(right_motion.first),
                           static_cast<double>(right_motion.second)) *
                rad_to_deg;

            direction_corroborated =
                paired_estimate.has_value() ||
                (left_active && right_active &&
                 std::abs(angle_confine(left_direction - right_direction)) <
                     pair_direction_limit);

            const double next_direction = paired_estimate.value_or(measured_direction);
            const double direction_change = angle_confine(next_direction - move_offset_);
            // Reject weak opposing slips during strong gait; allow strong reversals
            // and precise lateral steps.
            const bool strong_enough =
                magnitude * params_.base_scale >= 0.5 * std::sqrt(std::max(0.0, energy_));

            direction_strong = strong_enough;
            if (single_foot || precision || std::abs(direction_change) < reversal_angle_degrees ||
                strong_enough)
                gait_direction = std::make_pair(next_direction, direction_change);
        } else if (left_active && right_active && net_magnitude < params_.deadzone &&
                   magnitude >= threshold) {
            // Equal and opposing motion is not a forward step. Match Rust's
            // immediate cancellation of the previous motion command.
            magnitude = 0.0;
            energy_ = 0.0;
            gait_peaks_.clear();
            speed_ = 0.0;
            last_motion_.reset();
        }
    }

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
        const double input = magnitude * params_.base_scale;

        if (magnitude > 0.0)
            last_motion_ = now;

        if (!last_motion_ || now - *last_motion_ >= gait_stop_delay ||
            (!foot_left && !foot_right)) {
            // A completed stop ends the episode; the next precision step must
            // not inherit bilateral activity or energy from the previous gait.
            expire_gait_motion();
        } else if (single_foot || precision) {
            amp_ = input;
            energy_ = input * input;
            gait_peaks_.clear();
        } else {
            // Monotone rolling maximum over the same 400 ms window as Rust.
            // Expire the oldest peaks, and discard peaks dominated by this one.
            while (!gait_peaks_.empty() && now - gait_peaks_.front().first >= gait_peak_window)
                gait_peaks_.pop_front();
            if (magnitude > 0.0) {
                while (!gait_peaks_.empty() && gait_peaks_.back().second <= input)
                    gait_peaks_.pop_back();
                gait_peaks_.emplace_back(now, input);
            }
            const bool release = !gait_peaks_.empty() &&
                                 gait_peaks_.front().second < std::sqrt(std::max(0.0, energy_));
            const double tau = release ? response_tau(params_.accel_down)
                                       : .65 - .40 * std::clamp(params_.accuracy, 0.0, 1.0);
            if (gait_direction && std::abs(gait_direction->second) >= reversal_angle_degrees) {
                energy_ = std::min(energy_, input * input);
                gait_peaks_.clear();
                speed_ = std::min(speed_, input * params_.speed_scale * params_.speed_multiplier);
            }
            energy_ += -std::expm1(-dt / tau) * (input * input - energy_);
            amp_ = std::sqrt(std::max(0.0, energy_));
        }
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
            const bool precision_step = single_foot || precision;
            const double tau = response_tau(response) * (precision_step ? .25 : 1.0);
            if (precision_step && gait_direction &&
                std::abs(gait_direction->second) >= reversal_angle_degrees)
                speed_ = target;
            else
                speed_ += -std::expm1(-dt / tau) * (target - speed_);
        }
    } else if (target > speed_)
        speed_ = std::min(target, speed_ + params_.accel_up);
    else
        speed_ += params_.accel_down * (target - speed_);

    if (speed_ < stopped_speed_threshold && (!(gait && (precision || single_foot)) || target == 0.0))
        speed_ = 0.0;

    if (responsive)
        moving = speed_ > movement_threshold;

    if (gait) {
        if (gait_direction) {
            const auto [next_direction, direction_change] = *gait_direction;

            if (single_foot || precision ||
                std::abs(direction_change) >= reversal_angle_degrees ||
                speed_ <= movement_threshold) {
                move_offset_ = next_direction;
            } else {
                // Respond faster to measured steering changes; smooth small
                // alternating-shoe variations. The fast response is opt-in via
                // paired_steering, matching the Rust runtime.
                const double base_time_constant =
                    response_tau(params_.accel_up) /
                    (1.0 + 3.0 * std::min(std::abs(direction_change) / reversal_angle_degrees,
                                          1.0));
                const double paired_response = params_.paired_steering >= 0.5
                                                   ? direction_time_factor(direction_change,
                                                                           direction_corroborated)
                                                   : 1.0;
                const double time_constant = params_.paired_steering >= 0.5 &&
                                                     !direction_corroborated && !direction_strong
                                                 ? std::max(response_tau(params_.accel_up),
                                                            weak_uncorroborated_turn_tau)
                                                 : base_time_constant * paired_response;
                move_offset_ += -std::expm1(-dt / time_constant) * direction_change;
            }
        }
    } else if (magnitude >= params_.deadzone * heading_deadzone_multiplier)
        move_offset_ = std::atan2(-foot_x, foot_y) * (180.0 / 3.14159265358979323846);

    if (update_cruise(now, moving)) {
        speed_ = std::max(speed_, params_.cruise_speed * params_.speed_multiplier);
        moving = true;
    }

    const double radians = move_offset_ * (3.14159265358979323846 / 180.0);
    const double cosine = std::cos(radians);
    double turn_factor = 1.0;
    if (gait && !precision && !single_foot && params_.walk_speed_type < 0.5 && !cruise_on_) {
        const double blend = std::clamp((std::abs(turn_rate) - 35.0) / 55.0, 0.0, 1.0);
        turn_factor -= std::clamp(params_.turn_slowdown, 0.0, 0.5) *
                       blend * blend * (3.0 - 2.0 * blend);
    }
    const double vx = speed_ * turn_factor * std::sin(radians) * params_.lateral_sens;
    const double vy = speed_ * turn_factor * cosine *
                      (cosine >= 0.0 ? params_.forward_sens : params_.back_sens);
    const double output_speed = std::hypot(vx, vy);
    const double output_offset =
        output_speed > 1e-6 ? std::atan2(vx, vy) * (180.0 / 3.14159265358979323846) : move_offset_;
    direction_ = heading_ + output_offset;

    const bool sprint_inhibited = gait &&
        (!foot_left || !foot_right ||
         (gait_direction && std::abs(gait_direction->second) >= reversal_angle_degrees));
    update_sprint(gait, moving, sprint_inhibited, output_speed, now);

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
