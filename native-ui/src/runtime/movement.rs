//! Locomotion estimation and steering from timestamped sensor samples.

use crate::calibration::Sample;
use crate::store::Params;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub mod sprint_classifier;
use sprint_classifier::{Classifier, ClassifierState, FeaturePoint};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaceModel {
    Legacy,
    Gait,
    Responsive,
}

impl PaceModel {
    pub fn from_param(value: f32) -> Self {
        if value >= 1.5 {
            Self::Responsive
        } else if value >= 0.5 {
            Self::Gait
        } else {
            Self::Legacy
        }
    }

    pub fn is_driven(self) -> bool {
        self != Self::Legacy
    }
}

/// Linear response for small steps, with a quadratic shoulder that still reaches full stick
/// deflection.
pub fn pace_to_stick(speed: f64, headroom: f64) -> f64 {
    let raw_magnitude = (speed / 5.0).max(0.0);
    let max_headroom = headroom.clamp(1.0, 1.4);
    let knee = 2.0 - max_headroom;

    if raw_magnitude <= knee || max_headroom == 1.0 {
        return raw_magnitude.min(1.0);
    }
    if raw_magnitude >= max_headroom {
        return 1.0;
    }

    let blend = (raw_magnitude - knee) / (max_headroom - knee);

    knee + (1.0 - knee) * (2.0 * blend - blend * blend)
}

pub fn cadence_feature(optical: f64, cadence: f64, floor: f64, gate: f64) -> f64 {
    // Product of two nonnegative monotone hinges; zero at optical <= gate.
    ((optical - gate.max(0.0)) / gate.max(0.25)).clamp(0.0, 1.0)
        * (cadence - floor.max(0.0)).max(0.0)
}

fn stick_from_state(direction: f64, speed: f64, headroom: f64) -> (f64, f64) {
    let magnitude = pace_to_stick(speed, headroom);
    let relative_angle = direction.to_radians();

    (
        relative_angle.sin() * magnitude,
        relative_angle.cos() * magnitude,
    )
}

// Average the two shoe directions equally to avoid alternating bias. Expire old estimates and reset
// on deliberate turns.
#[derive(Clone, Copy)]
struct FootDirection {
    at: Instant,
    x: f64,
    y: f64,
    weight: f64,
}

const MOTION_RESET_GAP: Duration = Duration::from_millis(250);
const BILATERAL_ACTIVITY_WINDOW: Duration = Duration::from_millis(350);
const GAIT_MOTION_EXPIRY: Duration = Duration::from_millis(230);
const GAIT_PEAK_WINDOW: Duration = Duration::from_millis(400);
const TURN_RATE_WINDOW: Duration = Duration::from_millis(500);
const TURN_RATE_MIN_SECONDS: f64 = 0.5;
const REVERSAL_ANGLE_DEGREES: f64 = 90.0;
const SPRINT_ENGAGE_TIME: Duration = Duration::from_millis(200);
pub const SPRINT_RELEASE_RATIO: f64 = 0.95;
// A short release grace handles marginal stride troughs, not genuine slowing.
// Entry and the calibrated classifier's independently fitted timing are unchanged.
const SPRINT_RELEASE_GRACE: Duration = Duration::from_millis(70);
const SPRINT_HARD_RELEASE_RATIO: f64 = 0.90;
const WEAK_UNCORROBORATED_TURN_TAU: f64 = 0.09;

const PAIR_WINDOW: Duration = Duration::from_millis(700);
const PAIR_DIRECTION_LIMIT: f64 = 45.0;

pub(super) fn quaternion_heading(quaternion: [f64; 4]) -> f64 {
    let [w, x, y, z] = quaternion;
    let norm = w * w + x * x + y * y + z * z;
    let pitch_test = x * w - y * z;
    if pitch_test > 0.4995 * norm {
        (2.0 * y.atan2(x)).to_degrees()
    } else if pitch_test < -0.4995 * norm {
        (-2.0 * y.atan2(x)).to_degrees()
    } else {
        (2.0 * (w * y + x * z))
            .atan2(norm - 2.0 * (x * x + y * y))
            .to_degrees()
    }
}

fn response_tau(response: f32) -> f64 {
    0.02 / f64::from(response).clamp(0.05, 0.9)
}

fn angle_delta(angle: f64, reference: f64) -> f64 {
    (angle - reference + 180.0).rem_euclid(360.0) - 180.0
}

fn update_foot_direction(
    previous: &mut Option<FootDirection>,
    foot: (i16, i16),
    now: Instant,
    elapsed_seconds: f64,
    deadzone: f64,
) {
    let (x, y) = (-f64::from(foot.0), f64::from(foot.1));
    let magnitude = x.hypot(y);

    if magnitude < deadzone.max(1e-6) {
        return;
    }

    let (x, y) = (x / magnitude, y / magnitude);
    let observed_direction = FootDirection {
        at: now,
        x,
        y,
        weight: magnitude,
    };

    let Some(previous_direction) =
        previous.filter(|v| now.saturating_duration_since(v.at) <= PAIR_WINDOW)
    else {
        *previous = Some(observed_direction);

        return;
    };
    if angle_delta(
        x.atan2(y).to_degrees(),
        previous_direction
            .x
            .atan2(previous_direction.y)
            .to_degrees(),
    )
    .abs()
        >= PAIR_DIRECTION_LIMIT
    {
        *previous = Some(observed_direction);

        return;
    }
    let gain = -(-elapsed_seconds / 0.045).exp_m1();
    let weight = (1.0 - gain) * previous_direction.weight + gain * magnitude;
    *previous = Some(FootDirection {
        at: now,
        x: ((1.0 - gain) * previous_direction.weight * previous_direction.x + gain * magnitude * x)
            / weight,
        y: ((1.0 - gain) * previous_direction.weight * previous_direction.y + gain * magnitude * y)
            / weight,
        weight,
    });
}

/// Correct measured forward-gait yaw without changing vector magnitude. Do not extrapolate to
/// sideways or backward gait.
fn correct_shoe_yaw(
    x: f64,
    y: f64,
    magnitude: f64,
    bias: [f32; 2],
    forward_weight: f64,
) -> (f64, f64) {
    if bias == [0.0; 2] || forward_weight == 0.0 {
        return (x, y);
    }

    let pace_blend =
        ((magnitude.max(200.0) / 200.0).ln() / (3000.0f64 / 200.0).ln()).clamp(0.0, 1.0);
    let angle = (f64::from(bias[0]) * (1.0 - pace_blend) + f64::from(bias[1]) * pace_blend)
        * forward_weight;
    let (sin, cos) = angle.to_radians().sin_cos();

    (x * cos - y * sin, y * cos + x * sin)
}

fn gait_yaw_weight(angle: f64) -> f64 {
    // Smoothly withdraw forward calibration for unmeasured lateral/backward steps.
    let direction_blend = ((angle_delta(angle, 0.0).abs() - 25.0) / 35.0).clamp(0.0, 1.0);

    1.0 - direction_blend * direction_blend * (3.0 - 2.0 * direction_blend)
}

fn paired_direction(
    feet: &[Option<FootDirection>; 2],
    now: Instant,
    measured_direction: f64,
    previous_direction: f64,
    biases: [[f32; 2]; 2],
    forward_weight: f64,
) -> Option<f64> {
    let left = feet[0].filter(|v| now.saturating_duration_since(v.at) <= PAIR_WINDOW)?;
    let right = feet[1].filter(|v| now.saturating_duration_since(v.at) <= PAIR_WINDOW)?;
    let (left_x, left_y) = correct_shoe_yaw(left.x, left.y, left.weight, biases[0], forward_weight);
    let (right_x, right_y) =
        correct_shoe_yaw(right.x, right.y, right.weight, biases[1], forward_weight);

    if angle_delta(
        left_x.atan2(left_y).to_degrees(),
        right_x.atan2(right_y).to_degrees(),
    )
    .abs()
        >= PAIR_DIRECTION_LIMIT
        || angle_delta(measured_direction, previous_direction).abs() >= PAIR_DIRECTION_LIMIT
    {
        return None;
    }
    let left_magnitude = left_x.hypot(left_y);
    let right_magnitude = right_x.hypot(right_y);

    if left_magnitude <= 1e-6 || right_magnitude <= 1e-6 {
        return None;
    }

    Some(
        (left_x / left_magnitude + right_x / right_magnitude)
            .atan2(left_y / left_magnitude + right_y / right_magnitude)
            .to_degrees(),
    )
}

fn turn_pace_factor(rate: f64, reduction: f64) -> f64 {
    // The transition reflects straight and circular walking traces; it maps turn rate to game pace.
    let turn_blend = ((rate.abs() - 35.0) / 55.0).clamp(0.0, 1.0);

    1.0 - reduction.clamp(0.0, 0.5) * turn_blend * turn_blend * (3.0 - 2.0 * turn_blend)
}

/// Controls steering response for corroborated direction changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectionResponse {
    pub start_deg: f64,
    pub fast_factor: f64,
    pub corroborated_only: bool,
    #[cfg(test)]
    pub weak_bilateral: bool,
}

impl DirectionResponse {
    #[cfg(test)]
    pub const BASELINE: Self = Self {
        start_deg: 25.0,
        fast_factor: 1.0,
        corroborated_only: false,
        weak_bilateral: false,
    };
    pub const ACTIVE: Self = Self {
        start_deg: 10.0,
        fast_factor: 0.15,
        corroborated_only: true,
        #[cfg(test)]
        weak_bilateral: false,
    };

    fn time_factor(self, delta: f64, paired: bool) -> f64 {
        if self.corroborated_only && !paired {
            return 1.0;
        }

        let direction_blend =
            ((delta.abs() - self.start_deg) / (70.0 - self.start_deg)).clamp(0.0, 1.0);
        1.0 + (self.fast_factor - 1.0)
            * direction_blend
            * direction_blend
            * (3.0 - 2.0 * direction_blend)
    }
}

// Keep the calibrated timing stream independent from legacy cadence telemetry.
// Its equations are the same as the tested estimator, with explicit reset on
// stop or missing shoe freshness.
#[derive(Default)]
struct CadenceState {
    hz: f64,
    last_step: Option<Instant>,
    last_foot: Option<bool>,
    prev_l: bool,
    prev_r: bool,
}
impl CadenceState {
    fn update(
        &mut self,
        now: Instant,
        left_grounded: bool,
        right_grounded: bool,
        legacy_steps: f64,
        reject_short_interval: bool,
    ) {
        let landed_foot = if left_grounded && !self.prev_l {
            Some(true)
        } else if right_grounded && !self.prev_r {
            Some(false)
        } else {
            None
        };
        self.prev_l = left_grounded;
        self.prev_r = right_grounded;
        if let Some(foot) = landed_foot
            && self.last_foot != Some(foot)
        {
            if let Some(last) = self.last_step {
                let step_interval = now.saturating_duration_since(last).as_secs_f64();
                if step_interval > 0.15 {
                    self.hz += 0.5 * (4.0f64.min(1.0 / step_interval) - self.hz);
                } else if reject_short_interval {
                    // A rejected contact edge must not consume the next valid
                    // alternating step or advance the cadence evidence clock.
                    return;
                }
            }
            self.last_step = Some(now);
            self.last_foot = Some(foot);
        }
        if self
            .last_step
            .is_none_or(|last| now.saturating_duration_since(last).as_secs_f64() > 1.5)
        {
            self.hz *= 0.9_f64.powf(legacy_steps);
            self.last_step = None;
            self.last_foot = None;
        }
    }
    fn end_episode(&mut self) {
        self.hz = 0.0;
        self.last_step = None;
        self.last_foot = None;
    }
}

#[derive(Default)]
pub struct Model {
    pub heading: f64,
    speed: f64,
    pub out_speed: f64,
    speed_headroom: f64,
    pub(super) direction: f64,
    move_offset: f64,
    amp: f64,
    energy: f64,
    gait_peaks: VecDeque<(Instant, f64)>,
    foot_directions: [Option<FootDirection>; 2],
    heading_window: VecDeque<(Instant, f64)>,
    last_coarse_motion: Option<Instant>,
    last_active_l: Option<Instant>,
    last_active_r: Option<Instant>,
    #[cfg(test)]
    weak_last_support: Option<(bool, Instant)>,
    #[cfg(test)]
    weak_alternations: u8,
    #[cfg(test)]
    weak_prev_active: [bool; 2],
    last_update: Option<Instant>,
    last_motion: Option<Instant>,
    gait_mode: bool,
    responsive_mode: bool,
    sprint_since: Option<Instant>,
    sprint_below_since: Option<Instant>,
    sprint_inhibited: bool,
    pub(super) cadence: f64,
    contact_score: Option<f64>,
    stride_start: [Option<Instant>; 2],
    stride_integral: [f64; 2],
    stride_prev: [f64; 2],
    stride_complete: [Option<(Instant, f64)>; 2],
    stride_score: Option<f64>,
    pub fit_optical: f64,
    pub fit_cadence: f64,
    legacy_cadence: CadenceState,
    calibration_cadence: CadenceState,
    cruise_on: bool,
    cruise_since: Option<Instant>,
    pub(super) cal_heading: f64,
    pub(super) cal_hmd: Option<f64>,
    pub(super) recenter_seq: u32,
    pub moving: bool,
    pub sprinting: bool,
    // Shadow has no classifier or boost; update_core cannot construct a shadow.
    sprint_reference: Option<Box<Model>>,
    sprint_classifier_state: ClassifierState,
    movement_cache: Option<MovementCache>,
}

struct MovementCache {
    params: Params,
    classifier: Option<Classifier>,
    reference_params: Option<Params>,
}

impl MovementCache {
    fn build(params: &Params) -> Self {
        let classifier = Classifier::from_params(params);
        let reference_params =
            (classifier.is_some() || params.sprint_reference_scale > 0.0).then(|| {
                let mut reference = params.clone();
                if params.sprint_reference_scale > 0.0 {
                    reference.speed_scale = params.sprint_reference_scale;
                }
                reference.pace_cadence_weight = 0.0;
                reference.sprint_classifier_enabled = 0.0;
                reference.sprint_reference_scale = 0.0;
                reference
            });
        Self {
            params: params.clone(),
            classifier,
            reference_params,
        }
    }
}

impl Model {
    pub(super) fn reset_motion(&mut self) {
        let (cal_heading, cal_hmd, recenter_seq) =
            (self.cal_heading, self.cal_hmd, self.recenter_seq);
        let mut gait_peaks = std::mem::take(&mut self.gait_peaks);
        let mut heading_window = std::mem::take(&mut self.heading_window);
        gait_peaks.clear();
        heading_window.clear();
        *self = Self::default();
        self.gait_peaks = gait_peaks;
        self.heading_window = heading_window;
        self.cal_heading = cal_heading;
        self.cal_hmd = cal_hmd;
        self.recenter_seq = recenter_seq;
    }

    fn clear_stride_evidence(&mut self) {
        self.stride_start = [None; 2];
        self.stride_complete = [None; 2];
        self.stride_integral = [0.0; 2];
        self.stride_prev = [0.0; 2];
        self.stride_score = None;
    }

    pub fn stride_score(&self) -> Option<f64> {
        self.stride_score
    }
    pub fn contact_score(&self) -> Option<f64> {
        self.contact_score
    }
    pub fn cadence_hz(&self) -> f64 {
        self.calibration_cadence.hz
    }

    pub fn classifier_features(&self, fresh: bool, time: Instant) -> FeaturePoint {
        FeaturePoint {
            t: time,
            x: [
                Some(self.out_speed),
                Some(self.cadence_hz()),
                self.contact_score(),
                self.stride_score(),
            ],
            moving: self.moving,
            fresh: fresh && !self.sprint_inhibited,
        }
    }
    pub fn recenter(&mut self, hmd: Option<f64>) {
        self.cal_heading = self.heading;
        self.cal_hmd = hmd;
        self.recenter_seq = self.recenter_seq.wrapping_add(1);
    }

    pub fn stick(&self, hmd: f64) -> (f64, f64) {
        let angle = (self.direction - self.heading) - (self.heading - self.cal_heading)
            + self.cal_hmd.map_or(
                if self.recenter_seq == 0 { hmd } else { 0.0 },
                |reference| hmd - reference,
            );

        stick_from_state(angle, self.out_speed, self.speed_headroom)
    }

    pub fn stick_for_game(&self, hmd: Option<f64>, params: &Params) -> (f64, f64) {
        // Headset-guided games already apply HMD yaw. Before calibration, shoe direction is the
        // only shared reference.
        if params.heading_mode >= 0.5 || self.recenter_seq == 0 {
            return stick_from_state(
                self.direction - self.heading,
                self.out_speed,
                self.speed_headroom,
            );
        }

        self.stick(hmd.unwrap_or(self.cal_hmd.unwrap_or(0.0)))
    }

    pub fn unscaled_gait_pace(&self, params: &Params) -> f64 {
        self.speed / (f64::from(params.speed_scale) * f64::from(params.speed_multiplier)).max(1e-6)
    }

    pub fn update_at(&mut self, sample: &Sample, params: &Params) {
        self.update_with_direction_response(sample, params, DirectionResponse::ACTIVE);
    }

    pub fn update_with_direction_response(
        &mut self,
        sample: &Sample,
        params: &Params,
        response: DirectionResponse,
    ) {
        let params_match = self
            .movement_cache
            .as_ref()
            .is_some_and(|cache| cache.params.movement_equivalent(params));
        if !params_match && !params.valid_calibration_model() {
            // A direct in-memory malformed configuration must not generate
            // movement or sprint; persisted settings are rejected at load/save.
            self.reset_motion();
            return;
        }
        let gait = PaceModel::from_param(params.pace_model) == PaceModel::Gait;
        let enabled = gait
            && params.walk_speed_type < 0.5
            && params.cruise_enabled < 0.5
            && (params.sprint_classifier_enabled != 0.0 || params.pace_cadence_weight != 0.0);
        if !enabled {
            if self.movement_cache.is_some() {
                self.reset_motion();
            }
            self.update_core(sample, params, response);
            return;
        }
        if !params_match {
            self.reset_motion();
            self.movement_cache = Some(MovementCache::build(params));
        }
        self.update_core(sample, params, response);
        // update_core may reset on time gaps or mode changes. Rebuild the derived cache
        // only after that call so steady-state frames reuse it without cloning parameters.
        if self.movement_cache.is_none() {
            self.movement_cache = Some(MovementCache::build(params));
        }
        let cache = self
            .movement_cache
            .as_ref()
            .expect("movement cache present");
        if let Some(reference_params) = &cache.reference_params {
            let reference = self
                .sprint_reference
                .get_or_insert_with(|| Box::new(Model::default()));
            reference.update_core(sample, reference_params, response);
            if self.sprint_inhibited {
                reference.clear_sprint();
                reference.clear_stride_evidence();
            }
            if let Some(classifier) = cache.classifier {
                let point = reference.classifier_features(
                    sample.fresh_left && sample.fresh_right && !self.sprint_inhibited,
                    sample.time,
                );
                self.sprinting = self.sprint_classifier_state.update(&point, &classifier);
            } else {
                self.sprinting = reference.sprinting;
            }
        }
        if self.sprint_inhibited {
            self.clear_sprint();
            self.sprint_classifier_state = ClassifierState::default();
        }
    }

    fn update_core(&mut self, sample: &Sample, params: &Params, response: DirectionResponse) {
        let Sample {
            time: now,
            q: quaternion,
            left,
            right,
            gl: left_grounded,
            gr: right_grounded,
            ..
        } = *sample;

        let pace_model = PaceModel::from_param(params.pace_model);
        let responsive_mode = pace_model == PaceModel::Responsive;
        let gait_mode = pace_model == PaceModel::Gait;

        if self.gait_mode != gait_mode
            || self.responsive_mode != responsive_mode
            || self
                .last_update
                .is_some_and(|t| now.saturating_duration_since(t) > MOTION_RESET_GAP)
        {
            self.reset_motion();
            self.gait_mode = gait_mode;
            self.responsive_mode = responsive_mode;
        }

        // Apply headroom only to variable gait speed; fixed and cruise modes keep their selected
        // stick levels.
        self.speed_headroom =
            if gait_mode && params.walk_speed_type < 0.5 && params.cruise_enabled < 0.5 {
                f64::from(params.speed_headroom)
            } else {
                1.0
            };

        let elapsed_seconds = self
            .last_update
            .map_or(0.02, |t| now.saturating_duration_since(t).as_secs_f64());
        // Scale the C2 response from its nominal 11 ms sensor cadence.
        let legacy_steps = self.last_update.map_or(1.0, |_| elapsed_seconds / 0.011);
        self.last_update = Some(now);
        let gain_at = |gain: f64| 1.0 - (1.0 - gain.clamp(0.0, 1.0)).powf(legacy_steps);

        // End the old gait before classifying this report. A returning nonzero
        // shoe sample must not renew an already expired episode.
        if gait_mode
            && self
                .last_motion
                .is_some_and(|at| now.saturating_duration_since(at) >= GAIT_MOTION_EXPIRY)
        {
            self.expire_gait_motion();
            self.calibration_cadence.end_episode();
            self.clear_stride_evidence();
            self.clear_sprint();
            self.sprint_classifier_state = ClassifierState::default();
        }

        let sensor_heading = quaternion_heading(quaternion);

        let previous_heading = self.heading;
        self.heading = -sensor_heading;
        let turn_rate = self.update_turn_rate(now, previous_heading, gait_mode, params);

        self.legacy_cadence
            .update(now, left_grounded, right_grounded, legacy_steps, false);
        self.cadence = self.legacy_cadence.hz;
        if sample.fresh_left && sample.fresh_right {
            self.calibration_cadence
                .update(now, left_grounded, right_grounded, legacy_steps, true);
        } else {
            self.calibration_cadence = CadenceState::default();
        }

        let left_motion = if left_grounded && sample.fresh_left {
            left.unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        let right_motion = if right_grounded && sample.fresh_right {
            right.unwrap_or((0, 0))
        } else {
            (0, 0)
        };

        let (strongest_x, strongest_y) = if i64::from(left_motion.0).pow(2)
            + i64::from(left_motion.1).pow(2)
            >= i64::from(right_motion.0).pow(2) + i64::from(right_motion.1).pow(2)
        {
            (left_motion.0 as f64, left_motion.1 as f64)
        } else {
            (right_motion.0 as f64, right_motion.1 as f64)
        };
        let mut magnitude = strongest_x.hypot(strongest_y);

        if magnitude < params.deadzone as f64 {
            magnitude = 0.0;
        }

        // Require recent activity from both shoes before applying gait-energy smoothing. A single
        // shoe can supply precise steps.
        let left_active = sample.fresh_left
            && f64::from(left_motion.0).hypot(f64::from(left_motion.1))
                >= f64::from(params.deadzone);
        let right_active = sample.fresh_right
            && f64::from(right_motion.0).hypot(f64::from(right_motion.1))
                >= f64::from(params.deadzone);

        if left_active {
            self.last_active_l = Some(now);
        }
        if right_active {
            self.last_active_r = Some(now);
        }

        let recent = |last: Option<Instant>| {
            last.is_some_and(|t| now.saturating_duration_since(t) <= BILATERAL_ACTIVITY_WINDOW)
        };
        let unpaired = gait_mode && !(recent(self.last_active_l) && recent(self.last_active_r));

        // Recent larger pulses distinguish footfall troughs from deliberate small steps. The
        // threshold uses unscaled pace.
        let large_step = magnitude * f64::from(params.base_scale) > 400.0 / 350.0;

        if large_step {
            self.last_coarse_motion = Some(now);
        }

        // Test-only classifier for low-amplitude alternating steps.
        #[cfg(test)]
        let mut weak_gait = false;
        #[cfg(not(test))]
        let weak_gait = false;
        #[cfg(test)]
        if response.weak_bilateral && gait_mode && params.paired_steering >= 0.5 {
            let onset = [
                left_active && !self.weak_prev_active[0],
                right_active && !self.weak_prev_active[1],
            ];
            self.weak_prev_active = [left_active, right_active];

            if recent(self.last_coarse_motion)
                || !sample.fresh_left
                || !sample.fresh_right
                || self
                    .last_motion
                    .is_some_and(|t| now.saturating_duration_since(t) >= GAIT_MOTION_EXPIRY)
                || self.weak_last_support.is_some_and(|(_, t)| {
                    now.saturating_duration_since(t) > Duration::from_millis(1100)
                })
            {
                self.weak_alternations = 0;
                self.weak_last_support = None;
            }
            if !recent(self.last_coarse_motion) && (onset[0] ^ onset[1]) {
                let side = onset[0];

                if let Some((old, t)) = self.weak_last_support {
                    let gap = now.saturating_duration_since(t);

                    if side != old
                        && gap >= Duration::from_millis(100)
                        && gap <= Duration::from_millis(1100)
                    {
                        self.weak_alternations = self.weak_alternations.saturating_add(1);
                    } else {
                        self.weak_alternations = 0;
                    }
                }

                self.weak_last_support = Some((side, now));
            }

            weak_gait = self.weak_alternations >= 2 && !recent(self.last_coarse_motion);
        }

        #[cfg(test)]
        let mut precision = gait_mode && !recent(self.last_coarse_motion) && !weak_gait;
        #[cfg(not(test))]
        let precision = gait_mode && !recent(self.last_coarse_motion);

        let mut gait_direction = None;
        let mut direction_corroborated = false;
        let mut direction_strong = false;
        let mut single_foot = false;

        if gait_mode {
            let (mut net_x, mut net_y) = (0.0f64, 0.0f64);

            for (shoe_x, shoe_y) in [left_motion, right_motion] {
                let (shoe_x, shoe_y) = (f64::from(shoe_x), f64::from(shoe_y));

                if shoe_x.hypot(shoe_y) >= f64::from(params.deadzone) {
                    net_x -= shoe_x;
                    net_y += shoe_y;
                }
            }

            if params.paired_steering >= 0.5 {
                // Do not use a missing or stale shoe as corroboration.
                if !sample.fresh_left {
                    self.foot_directions[0] = None;
                }
                if !sample.fresh_right {
                    self.foot_directions[1] = None;
                }
                if self
                    .last_motion
                    .is_none_or(|t| now.saturating_duration_since(t) >= GAIT_MOTION_EXPIRY)
                {
                    self.foot_directions = [None, None];
                }
                update_foot_direction(
                    &mut self.foot_directions[0],
                    left_motion,
                    now,
                    elapsed_seconds,
                    f64::from(params.deadzone),
                );
                update_foot_direction(
                    &mut self.foot_directions[1],
                    right_motion,
                    now,
                    elapsed_seconds,
                    f64::from(params.deadzone),
                );
            } else {
                self.foot_directions = [None, None];
            }

            let net_magnitude = net_x.hypot(net_y);
            let angle = if net_magnitude >= f64::from(params.deadzone) {
                net_x.atan2(net_y)
            } else {
                self.move_offset.to_radians()
            };
            // Reset the low-pace classifier when the measured direction changes sharply.
            #[cfg(test)]
            if weak_gait
                && net_magnitude >= f64::from(params.deadzone)
                && angle_delta(angle.to_degrees(), self.move_offset).abs() >= PAIR_DIRECTION_LIMIT
            {
                weak_gait = false;
                precision = true;
                self.weak_alternations = 0;
                self.weak_last_support = None;
            }

            // Treat unpaired lateral motion as precise stepping; forward or backward pulses may be
            // ordinary gait.
            single_foot = unpaired && angle.sin().abs() > angle.cos().abs();
            let deadzone = f64::from(params.deadzone);
            let threshold_multiplier = if single_foot || precision || weak_gait {
                1.0
            } else {
                1.8
            };
            let threshold = deadzone * threshold_multiplier;

            if net_magnitude >= threshold && magnitude >= threshold {
                let calibrated = params.paired_steering >= 0.5 && !single_foot && !precision;
                let bias_valid = params.walk_speed_type < 0.5
                    && params.cruise_enabled < 0.5
                    && params.gait_yaw_fade_start > 0.0
                    && params.gait_yaw_fade_end > params.gait_yaw_fade_start
                    && [
                        params.left_gait_yaw,
                        params.right_gait_yaw,
                        params.left_gait_yaw_fast,
                        params.right_gait_yaw_fast,
                    ]
                    .into_iter()
                    .all(|yaw_bias| yaw_bias.is_finite() && yaw_bias.abs() <= 30.0);
                let biases = if calibrated && bias_valid {
                    [
                        [params.left_gait_yaw, params.left_gait_yaw_fast],
                        [params.right_gait_yaw, params.right_gait_yaw_fast],
                    ]
                } else {
                    [[0.0; 2]; 2]
                };

                let forward_weight = gait_yaw_weight(angle.to_degrees());
                let pace_weight = if params.gait_yaw_fade_end > params.gait_yaw_fade_start {
                    let pace = self.unscaled_gait_pace(params);
                    let pace_blend = ((pace - f64::from(params.gait_yaw_fade_start))
                        / f64::from(params.gait_yaw_fade_end - params.gait_yaw_fade_start))
                    .clamp(0.0, 1.0);

                    1.0 - pace_blend * pace_blend * (3.0 - 2.0 * pace_blend)
                } else {
                    1.0
                };
                let forward_weight = forward_weight * pace_weight;

                let measured_direction = if calibrated && biases != [[0.0; 2]; 2] {
                    let mut x = 0.0;
                    let mut y = 0.0;

                    for ((shoe_x, shoe_y), bias) in
                        [left_motion, right_motion].into_iter().zip(biases)
                    {
                        let (shoe_x, shoe_y) = (-f64::from(shoe_x), f64::from(shoe_y));
                        let shoe_magnitude = shoe_x.hypot(shoe_y);

                        if shoe_magnitude >= f64::from(params.deadzone) {
                            let (corrected_x, corrected_y) = correct_shoe_yaw(
                                shoe_x,
                                shoe_y,
                                shoe_magnitude,
                                bias,
                                forward_weight,
                            );
                            x += corrected_x;
                            y += corrected_y;
                        }
                    }
                    if x.hypot(y) >= f64::from(params.deadzone) {
                        x.atan2(y).to_degrees()
                    } else {
                        angle.to_degrees()
                    }
                } else {
                    angle.to_degrees()
                };

                let paired_estimate = if calibrated {
                    paired_direction(
                        &self.foot_directions,
                        now,
                        measured_direction,
                        self.move_offset,
                        biases,
                        forward_weight,
                    )
                } else {
                    None
                };

                direction_corroborated = paired_estimate.is_some()
                    || (left_active
                        && right_active
                        && angle_delta(
                            (-f64::from(left_motion.0))
                                .atan2(f64::from(left_motion.1))
                                .to_degrees(),
                            (-f64::from(right_motion.0))
                                .atan2(f64::from(right_motion.1))
                                .to_degrees(),
                        )
                        .abs()
                            < PAIR_DIRECTION_LIMIT);

                let next_direction = paired_estimate.unwrap_or(measured_direction);
                let direction_change =
                    (next_direction - self.move_offset + 180.0).rem_euclid(360.0) - 180.0;
                // Reject weak opposing slips during strong gait; allow strong reversals and precise
                // lateral steps.
                let strong_enough =
                    magnitude * f64::from(params.base_scale) >= 0.5 * self.energy.max(0.0).sqrt();

                direction_strong = strong_enough;
                if single_foot
                    || precision
                    || direction_change.abs() < REVERSAL_ANGLE_DEGREES
                    || strong_enough
                {
                    gait_direction = Some((next_direction, direction_change));
                }
            } else if left_active
                && right_active
                && net_magnitude < f64::from(params.deadzone)
                && magnitude >= threshold
            {
                // Opposing shoes with no net motion must clear the previous movement command.
                magnitude = 0.0;
                self.energy = 0.0;
                self.gait_peaks.clear();
                self.speed = 0.0;
                self.last_motion = None;
            }
        }

        if responsive_mode {
            if magnitude > 0.0 {
                let next_offset = (-strongest_x).atan2(strongest_y).to_degrees();
                // Project prior speed onto the new heading before filtering.
                let alignment = (next_offset - self.move_offset).to_radians().cos();
                self.speed *= alignment.max(0.0);
                self.move_offset = next_offset;
            }

            // Use the latest grounded shoe magnitude directly; the speed filter handles smoothing.
            self.amp = magnitude * params.base_scale as f64;
        } else if gait_mode {
            self.update_gait_amplitude(
                sample,
                params,
                magnitude,
                elapsed_seconds,
                single_foot || precision,
                gait_direction,
            );
        } else {
            let amplitude_gain = 0.10 + 0.40 * (params.accuracy as f64).clamp(0.0, 1.0);
            self.amp += gain_at(amplitude_gain) * (magnitude * params.base_scale as f64 - self.amp);
        }

        self.moving = self.amp > 0.03;
        self.fit_optical = if self.moving { self.amp } else { 0.0 };
        // Causal alternating-contact cadence, with expiry and precision bypass.
        // These fields are diagnostic features, independent of fitted weight.
        self.fit_cadence = if self.moving
            && gait_mode
            && !precision
            && !single_foot
            && sample.fresh_left
            && sample.fresh_right
        {
            let age = self
                .calibration_cadence
                .last_step
                .map_or(f64::INFINITY, |t| {
                    now.saturating_duration_since(t).as_secs_f64()
                });
            self.calibration_cadence.hz * ((0.85 - age) / 0.35).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if gait_mode && !self.moving {
            self.calibration_cadence.end_episode();
        }

        let target_speed = if !self.moving {
            0.0
        } else if params.walk_speed_type >= 0.5 {
            (params.constant_speed * params.speed_multiplier) as f64
        } else {
            let optical = self.amp * f64::from(params.speed_scale);
            let cadence = if gait_mode && params.cruise_enabled < 0.5 {
                cadence_feature(
                    self.fit_optical,
                    self.fit_cadence,
                    f64::from(params.pace_cadence_floor),
                    f64::from(params.pace_cadence_gate),
                ) * f64::from(params.pace_cadence_weight).max(0.0)
            } else {
                0.0
            };
            (optical + cadence) * f64::from(params.speed_multiplier)
        };

        if responsive_mode {
            self.update_responsive_speed(sample, params, target_speed, legacy_steps);
        } else if gait_mode {
            self.update_gait_speed(
                sample,
                params,
                target_speed,
                elapsed_seconds,
                single_foot || precision,
                gait_direction,
            );
        } else if target_speed > self.speed {
            self.speed = target_speed.min(self.speed + params.accel_up as f64 * legacy_steps);
        } else {
            self.speed += gain_at(params.accel_down as f64) * (target_speed - self.speed);
        }

        if self.speed < 0.02
            && (!(gait_mode && (precision || single_foot || weak_gait)) || target_speed == 0.0)
        {
            self.speed = 0.0;
        }
        if responsive_mode {
            self.moving = self.speed > 0.03;
        }

        if gait_mode {
            if let Some((next_direction, direction_change)) = gait_direction {
                if single_foot
                    || precision
                    || direction_change.abs() >= REVERSAL_ANGLE_DEGREES
                    || self.speed <= 0.03
                {
                    self.move_offset = next_direction;
                } else {
                    // Respond faster to measured steering changes; smooth small alternating-shoe
                    // variations.
                    let base_time_constant = response_tau(params.accel_up)
                        / (1.0 + 3.0 * (direction_change.abs() / 90.0).min(1.0));
                    let paired_response = if params.paired_steering >= 0.5 {
                        response.time_factor(direction_change, direction_corroborated)
                    } else {
                        1.0
                    };
                    // A weak single-shoe pulse must not receive the fast turn gain
                    // during established gait. Retain deliberate strong/corroborated
                    // turns and all immediate precision/reversal paths.
                    let time_constant = if params.paired_steering >= 0.5
                        && response.corroborated_only
                        && !direction_corroborated
                        && !direction_strong
                    {
                        response_tau(params.accel_up).max(WEAK_UNCORROBORATED_TURN_TAU)
                    } else {
                        base_time_constant * paired_response
                    };
                    self.move_offset +=
                        (-(-elapsed_seconds / time_constant).exp_m1()) * direction_change;
                }
            }
        } else if magnitude >= params.deadzone as f64 * 1.8 {
            self.move_offset = (-strongest_x).atan2(strongest_y).to_degrees();
        }

        self.update_cruise(now, params);

        let movement_angle = self.move_offset.to_radians();
        // Slow sustained body turns without affecting precision steps, cruise, fixed pace or gaze
        // steering.
        let turn_factor = if gait_mode
            && !precision
            && !single_foot
            && params.walk_speed_type < 0.5
            && !self.cruise_on
        {
            turn_pace_factor(turn_rate, f64::from(params.turn_slowdown))
        } else {
            1.0
        };

        self.apply_directional_gain(params, movement_angle, turn_factor);

        if sample.fresh_left && sample.fresh_right {
            let contact = f64::from(u8::from(left_grounded) + u8::from(right_grounded));
            let alpha = -(-elapsed_seconds / 0.35).exp_m1();
            let old = self.contact_score.unwrap_or(contact);
            self.contact_score = Some(old + alpha * (contact - old));
        } else {
            self.contact_score = None;
        }
        for (i, motion) in [left_motion, right_motion].into_iter().enumerate() {
            let fresh = [sample.fresh_left, sample.fresh_right][i];
            let strength = f64::from(motion.0).hypot(f64::from(motion.1));
            let active = fresh && strength >= 40.0;
            if !fresh || elapsed_seconds > 0.10 {
                self.stride_start[i] = None;
                self.stride_integral[i] = 0.;
                self.stride_prev[i] = 0.;
                self.stride_complete[i] = None;
            } else if active {
                if self.stride_start[i].is_none() {
                    self.stride_start[i] = Some(now);
                    self.stride_integral[i] = 0.;
                } else {
                    self.stride_integral[i] +=
                        0.5 * (self.stride_prev[i] + strength) * elapsed_seconds;
                }
                self.stride_prev[i] = strength;
            } else if let Some(start) = self.stride_start[i].take() {
                let duration = now.saturating_duration_since(start).as_secs_f64();
                if (0.06..=1.2).contains(&duration) {
                    self.stride_complete[i] = Some((now, self.stride_integral[i]));
                }
                self.stride_integral[i] = 0.;
                self.stride_prev[i] = 0.;
            }
        }
        if !self.moving
            || !sample.fresh_left
            || !sample.fresh_right
            || (gait_mode
                && gait_direction.is_some_and(|(_, delta)| delta.abs() >= REVERSAL_ANGLE_DEGREES))
        {
            // A completed stride belongs to its direction episode. Neither
            // live nor calibration scoring may reuse it across a reversal.
            self.clear_stride_evidence();
        }
        let mut sum = 0.;
        let mut count = 0;
        for item in self.stride_complete.iter().flatten() {
            if now.saturating_duration_since(item.0).as_secs_f64() <= 0.85 {
                sum += item.1;
                count += 1;
            }
        }
        self.stride_score = (count == 2).then(|| sum / 2.);
        // A stale shoe or accepted sharp reversal cannot inherit an engaged sprint.
        // Keep this eligibility in the model so training features and the calibrated
        // live shadow also reject the same observation.
        self.sprint_inhibited = gait_mode
            && (!sample.fresh_left
                || !sample.fresh_right
                || !self.moving
                || gait_direction.is_some_and(|(_, delta)| delta.abs() >= REVERSAL_ANGLE_DEGREES));
        self.update_sprint(now, gait_mode, params);
    }

    fn apply_directional_gain(&mut self, params: &Params, movement_angle: f64, turn_factor: f64) {
        let lateral_velocity =
            self.speed * turn_factor * movement_angle.sin() * params.lateral_sens as f64;
        let forward_component = self.speed * turn_factor * movement_angle.cos();
        let forward_sensitivity = if movement_angle.cos() >= 0.0 {
            params.forward_sens
        } else {
            params.back_sens
        };
        let forward_velocity = forward_component * forward_sensitivity as f64;

        self.out_speed = lateral_velocity.hypot(forward_velocity);
        let output_direction_offset = if self.out_speed > 1e-6 {
            lateral_velocity.atan2(forward_velocity).to_degrees()
        } else {
            self.move_offset
        };
        self.direction = self.heading + output_direction_offset;
    }

    fn update_responsive_speed(
        &mut self,
        sample: &Sample,
        params: &Params,
        target_speed: f64,
        legacy_steps: f64,
    ) {
        if !sample.fresh_left && !sample.fresh_right {
            self.clear_speed_and_cruise();
        } else {
            let response = if target_speed > self.speed {
                params.accel_up
            } else {
                params.accel_down
            } as f64;
            // Respond faster to changes outside the noise band without overshooting the target.
            let noise = (params.deadzone as f64
                * params.base_scale as f64
                * params.speed_scale as f64
                * params.speed_multiplier as f64)
                .abs()
                .max(0.03);
            let band = noise * (6.0 - 4.0 * (params.accuracy as f64).clamp(0.0, 1.0));
            let innovation = ((target_speed - self.speed).abs() / band).clamp(0.0, 1.0);
            let steps = legacy_steps * (1.0 + 3.0 * innovation);
            let gain = 1.0 - (1.0 - response.clamp(0.0, 1.0)).powf(steps);
            self.speed += gain * (target_speed - self.speed);
        }
    }

    fn update_gait_speed(
        &mut self,
        sample: &Sample,
        params: &Params,
        target_speed: f64,
        elapsed_seconds: f64,
        precision_step: bool,
        gait_direction: Option<(f64, f64)>,
    ) {
        // Scale symmetric smoothing to the actual report interval while preserving nominal 50
        // Hz settings.
        let response = if target_speed > self.speed {
            params.accel_up
        } else {
            params.accel_down
        };
        let time_constant = if precision_step {
            response_tau(response) * 0.25
        } else {
            response_tau(response)
        };

        // Start a new single-foot direction from its measured magnitude.
        if precision_step
            && gait_direction.is_some_and(|(_, direction_change)| {
                direction_change.abs() >= REVERSAL_ANGLE_DEGREES
            })
        {
            self.speed = target_speed;
        } else {
            self.speed +=
                (-(-elapsed_seconds / time_constant).exp_m1()) * (target_speed - self.speed);
        }
        if !sample.fresh_left && !sample.fresh_right {
            self.clear_speed_and_cruise();
        }
    }

    fn clear_speed_and_cruise(&mut self) {
        self.speed = 0.0;
        self.cruise_on = false;
        self.cruise_since = None;
    }

    fn expire_gait_motion(&mut self) {
        #[cfg(test)]
        {
            self.weak_last_support = None;
            self.weak_alternations = 0;
        }
        self.energy = 0.0;
        self.gait_peaks.clear();
        self.last_motion = None;
        // Do not classify the next step using the previous gait episode.
        self.last_coarse_motion = None;
        self.last_active_l = None;
        self.last_active_r = None;
        self.amp = 0.0;
        self.speed = 0.0;
    }

    fn update_gait_amplitude(
        &mut self,
        sample: &Sample,
        params: &Params,
        magnitude: f64,
        elapsed_seconds: f64,
        precision_step: bool,
        gait_direction: Option<(f64, f64)>,
    ) {
        let now = sample.time;
        let input = magnitude * f64::from(params.base_scale);

        if magnitude > 0.0 {
            self.last_motion = Some(now);
        }

        let expired = self
            .last_motion
            .is_none_or(|t| now.saturating_duration_since(t) >= GAIT_MOTION_EXPIRY)
            || (!sample.fresh_left && !sample.fresh_right);

        if expired {
            self.expire_gait_motion();
        } else if precision_step {
            // Bypass gait-energy smoothing for precision steps.
            self.amp = input;
            self.energy = input * input;
            self.gait_peaks.clear();
        } else {
            // Use configured deceleration when recent peaks no longer support the current gait
            // energy.
            let steady_tau = 0.65 - 0.40 * f64::from(params.accuracy).clamp(0.0, 1.0);
            self.update_gait_peaks(now, magnitude, input);

            let release = self
                .gait_peaks
                .front()
                .is_some_and(|(_, peak)| *peak < self.energy.max(0.0).sqrt());
            let time_constant = if release {
                response_tau(params.accel_down)
            } else {
                steady_tau
            };

            if let Some((_, direction_change)) = gait_direction
                && direction_change.abs() >= REVERSAL_ANGLE_DEGREES
            {
                // Limit retained gait energy and speed when direction reverses.
                self.energy = self.energy.min(input * input);
                self.gait_peaks.clear();
                self.speed = self.speed.min(
                    input * f64::from(params.speed_scale) * f64::from(params.speed_multiplier),
                );
            }
            self.energy +=
                (-(-elapsed_seconds / time_constant).exp_m1()) * (input * input - self.energy);
            self.amp = self.energy.max(0.0).sqrt();
        }
    }

    fn update_turn_rate(
        &mut self,
        now: Instant,
        previous_heading: f64,
        gait_mode: bool,
        params: &Params,
    ) -> f64 {
        // Measure net rotation over half a second to reject strap oscillation. Slow pace without
        // delaying steering.
        let mut turn_rate = 0.0;

        if gait_mode && params.turn_slowdown > 0.0 {
            let unwrapped_heading = self
                .heading_window
                .back()
                .map_or(self.heading, |&(_, heading)| {
                    heading + angle_delta(self.heading, previous_heading)
                });
            self.heading_window.push_back((now, unwrapped_heading));

            while self.heading_window.len() > 2
                && self
                    .heading_window
                    .get(1)
                    .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= TURN_RATE_WINDOW)
            {
                self.heading_window.pop_front();
            }
            if let Some(&(at, heading)) = self.heading_window.front() {
                let elapsed = now.saturating_duration_since(at).as_secs_f64();

                if elapsed >= TURN_RATE_MIN_SECONDS {
                    turn_rate = (unwrapped_heading - heading) / elapsed;
                }
            }
        } else {
            self.heading_window.clear();
        }

        turn_rate
    }

    fn update_gait_peaks(&mut self, now: Instant, magnitude: f64, input: f64) {
        // Keep a rolling maximum to distinguish footfall troughs from a sustained pace
        // drop.
        while self
            .gait_peaks
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) >= GAIT_PEAK_WINDOW)
        {
            self.gait_peaks.pop_front();
        }
        if magnitude > 0.0 {
            while self
                .gait_peaks
                .back()
                .is_some_and(|(_, peak_magnitude)| *peak_magnitude <= input)
            {
                self.gait_peaks.pop_back();
            }
            self.gait_peaks.push_back((now, input));
        }
    }

    fn update_cruise(&mut self, now: Instant, params: &Params) {
        if params.cruise_enabled >= 0.5 {
            let cosine = self.move_offset.to_radians().cos();

            if self.moving && cosine < 0.0 {
                self.cruise_on = false;
                self.cruise_since = None;
            } else if self.moving {
                let since = *self.cruise_since.get_or_insert(now);
                if now.saturating_duration_since(since).as_secs_f32() >= params.cruise_engage_s {
                    self.cruise_on = true;
                }
            } else if !self.cruise_on {
                // Only uninterrupted movement qualifies for initial cruise engagement.
                // An engaged cruise still holds until an explicit backward step.
                self.cruise_since = None;
            }
        } else {
            self.cruise_on = false;
            self.cruise_since = None;
        }
        if self.cruise_on {
            self.speed = self
                .speed
                .max((params.cruise_speed * params.speed_multiplier) as f64);
            self.moving = true;
        }
    }

    fn clear_sprint(&mut self) {
        self.sprinting = false;
        self.sprint_since = None;
        self.sprint_below_since = None;
    }

    fn update_sprint(&mut self, now: Instant, gait_mode: bool, params: &Params) {
        let sprint_threshold = params.sprint_threshold as f64;

        if gait_mode {
            if !self.moving || self.sprint_inhibited {
                self.clear_sprint();
            } else if self.sprinting {
                if self.out_speed < sprint_threshold * SPRINT_HARD_RELEASE_RATIO {
                    self.clear_sprint();
                } else if self.out_speed < sprint_threshold * SPRINT_RELEASE_RATIO {
                    let below = *self.sprint_below_since.get_or_insert(now);
                    if now.saturating_duration_since(below) >= SPRINT_RELEASE_GRACE {
                        self.clear_sprint();
                    }
                } else {
                    self.sprint_below_since = None;
                }
            } else if self.out_speed >= sprint_threshold {
                let since = *self.sprint_since.get_or_insert(now);
                self.sprinting = now.saturating_duration_since(since) >= SPRINT_ENGAGE_TIME;
            } else {
                self.sprint_since = None;
            }
        } else {
            self.sprinting = self.moving && self.out_speed >= sprint_threshold;
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod calibrated_tests;
