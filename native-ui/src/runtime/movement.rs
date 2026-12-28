//! Locomotion estimation and steering from timestamped sensor samples.

use crate::calibration::Sample;
use crate::store::Params;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

mod heading;
pub mod sprint_classifier;
use heading::HeadingSwayEstimator;
use sprint_classifier::{Classifier, ClassifierState, FeaturePoint};

const STANCE_GAP: Duration = Duration::from_millis(60);

// A single skipped report is not a new contact or stride. Contact still
// follows the debounced absence; stride history tolerates a longer skip.
const REPORT_GAP: f64 = 0.05;
const STRIDE_REPORT_GAP: f64 = 0.10;

/// Time-weighted contact duty for one shoe. A short optical dropout inside
/// a slide is not a swing. Delay the falling edge until the same absence
/// that closes a stride, then include the entire absence in the EMA.
#[derive(Default)]
struct OpticalSupport {
    // Last actual observation, never advanced by a stale report.
    last_report: Option<Instant>,
    interrupted: bool,
    retained: Option<(Instant, f64, Option<f64>)>,
    period: Option<Duration>,
    // A gap inside a slide makes the edge-to-edge time an upper bound.
    bridged: bool,
    uncertain: bool,
    duty: Option<f64>,
    pending: f64,
    start: Option<Instant>,
    completed: Option<(Instant, f64)>,
    previous_end: Option<Instant>,
    cycle_duty: Option<f64>,
}

impl OpticalSupport {
    fn track(&mut self, fresh: bool, present: bool, dt: f64, now: Instant) {
        let age = self.last_report.map(|at| now.saturating_duration_since(at));
        if age.is_some_and(|d| d > MOTION_RESET_GAP) {
            *self = Self::default();
        }
        if !fresh {
            self.interrupted = true;
            return;
        }
        self.last_report = Some(now);
        let interrupted = std::mem::take(&mut self.interrupted);
        if interrupted || dt > REPORT_GAP {
            // An unknown edge cannot close a stance. Keep the timestamp
            // of the last complete observation without extending its life.
            // Both optical endpoints are measured. Their separation is
            // only an upper bound on uninterrupted support. Never add
            // displacement, duty samples or edges inside the hole.
            if present && self.pending == 0. && self.start.is_some() {
                self.bridged = true;
                return;
            }
            if let Some((at, duration)) = self.completed {
                self.retained = Some((at, duration, self.cycle_duty));
            }
            self.bridged = false;
            self.start = None;
            self.completed = None;
            self.cycle_duty = None;
            self.previous_end = None;
            // Resynchronize from the new observation without reporting
            // an edge. An observed absence can precede a new slide.
            self.pending = if present {
                0.
            } else {
                STANCE_GAP.as_secs_f64()
            };
            return;
        }
        let prior = self.previous_end;
        self.observe(present, dt, now);
        if self.previous_end != prior {
            self.uncertain = std::mem::take(&mut self.bridged);
            if self.uncertain {
                self.cycle_duty = None;
            }
        }
        if let (Some(end), Some(old)) = (self.previous_end, prior)
            && end > old
            && self.cycle_duty.is_some()
        {
            self.period = Some(end.duration_since(old));
        }
        if self.completed.is_some() {
            self.retained = None;
        }
    }

    fn recent(&self, now: Instant) -> Option<(Instant, f64, Option<f64>)> {
        // Allow one missed cycle only if this foot measured its period.
        // Do not predict a new contact time or refresh the old timestamp.
        let horizon = Duration::from_millis(850);
        self.completed
            .map(|(at, d)| (at, d, self.cycle_duty))
            .filter(|(at, _, _)| now.saturating_duration_since(*at) <= horizon)
            .or_else(|| {
                self.retained.filter(|(at, _, _)| {
                    now.saturating_duration_since(*at)
                        <= horizon + self.period.unwrap_or_default().min(horizon)
                })
            })
    }

    fn observe(&mut self, present: bool, dt: f64, now: Instant) {
        let Some(duty) = self.duty.as_mut() else {
            self.duty = Some(if present { 1. } else { 0. });
            self.pending = if present {
                0.
            } else {
                STANCE_GAP.as_secs_f64()
            };
            return;
        };
        if dt > 0.05 {
            self.start = None;
            self.completed = None;
            self.previous_end = None;
            self.cycle_duty = None;
            self.pending = if present {
                0.
            } else {
                STANCE_GAP.as_secs_f64()
            };
            return;
        }
        if present && self.pending >= STANCE_GAP.as_secs_f64() {
            self.start = Some(now);
        }
        let target = if present {
            self.pending = 0.;
            1.
        } else if self.pending < STANCE_GAP.as_secs_f64() {
            self.pending += dt;
            if self.pending >= STANCE_GAP.as_secs_f64() {
                if let Some(start) = self.start.take() {
                    let end = now - Duration::from_secs_f64(self.pending - dt);
                    let duration = end.saturating_duration_since(start).as_secs_f64();
                    self.completed = None;
                    self.cycle_duty = self.previous_end.replace(end).and_then(|previous| {
                        let cycle = end.saturating_duration_since(previous).as_secs_f64();
                        (cycle > duration && cycle <= 2.5).then(|| duration / cycle)
                    });
                    if (0.08..=2.5).contains(&duration) {
                        self.completed = Some((now, duration));
                    }
                }
                // Undo the contribution of the provisional contact interval.
                *duty -= -(-(self.pending - dt) / 0.35).exp_m1();
                0.
            } else {
                1.
            }
        } else {
            0.
        };
        *duty += -(-dt / 0.35).exp_m1() * (target - *duty);
    }
}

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
/// Shared quiet-input hold used by every movement mode. A short interval
/// without usable shoe slide is normal between stride pushes; it is held so
/// the existing pace estimator does not see a fake zero. Values are derived
/// from the supplied captures: non-planted stride gaps have p99 ~284 ms and
/// reach ~330 ms, and stops with both shoes planted are shorter (~180 ms).
const QUIET_HOLD_NORMAL: Duration = Duration::from_millis(330);
const QUIET_HOLD_PLANTED: Duration = Duration::from_millis(150);
/// When a sprint's stride evidence has already dropped below its release
/// threshold, the following quiet interval is a slowdown/stop, not a stride
/// gap. Normal run stride gaps measured at most ~122 ms (p99) without contact
/// loss, so this retains a margin while keeping the stop within the 170 ms
/// response gate.
const QUIET_HOLD_STALE_SPRINT: Duration = Duration::from_millis(160);
/// Reset the gait episode (cadence/peaks/direction evidence) only after this
/// full quiet interval, after any stop has already released.
const GAIT_MOTION_EXPIRY: Duration = Duration::from_millis(450);
/// Stride-window fallback when contact cadence is not yet established.
const GAIT_TROUGH_WINDOW_SECONDS: f64 = 0.55;
/// Maximum *retained* optical amplitude across a transfer, before speed
/// scaling. At the Skyrim scale (0.72), this corresponds to 36% stick.
/// Larger values in replay held more running speed into fine steps.
const TRANSFER_RETENTION_MAX: f64 = 2.5;
/// Peak envelope spans more than one slow stride cycle so a normal trough
/// cannot expire the previous peak and look like a pace release.
const GAIT_PEAK_WINDOW: Duration = Duration::from_millis(800);
/// A sustained new pace must exceed the recent peak envelope by this factor
/// before the fast attack replaces steady stride smoothing. This is above the
/// measured slow harness load swing so loading alone does not look like a pace change.
const GAIT_NEW_PACE_RATIO: f64 = 1.20;
/// After a new-pace trigger, follow the new pace long enough for the energy
/// estimate to converge instead of latching back to steady smoothing as soon
/// as the speed filter reaches three quarters of an instantaneous stride peak.
const GAIT_NEW_PACE_ATTACK: Duration = Duration::from_millis(450);
const TURN_RATE_WINDOW: Duration = Duration::from_millis(800);
const TURN_RATE_MIN_SECONDS: f64 = 0.5;
const REVERSAL_ANGLE_DEGREES: f64 = 90.0;
const SPRINT_ENGAGE_TIME: Duration = Duration::from_millis(200);
/// An active sprint survives a brief one-shoe stale report, within the same
/// bound the calibrated classifier uses. A receiver stall of a few frames is
/// not a stop and must not flicker sprint off and re-engage after 200 ms.
const SPRINT_STALE_HOLD: Duration = Duration::from_millis(250);
pub const SPRINT_RELEASE_RATIO: f64 = 0.95;
// A short release grace handles marginal stride troughs, not genuine slowing.
// Entry and the calibrated classifier's independently fitted timing are unchanged.
const SPRINT_RELEASE_GRACE: Duration = Duration::from_millis(70);
const SPRINT_HARD_RELEASE_RATIO: f64 = 0.90;
/// Fast release path for genuine slowdowns. The stride/step windows keep
/// sprint engagement stable but lag a real reduction in pace; this filtered
/// raw pace must stay well below the sprint threshold before it overrides
/// them, so stride troughs and short slips cannot release a sprint.
const SPRINT_FAST_RELEASE_RATIO: f64 = 0.80;
const SPRINT_FAST_RELEASE_GRACE: Duration = Duration::from_millis(160);
const SPRINT_FAST_DECAY_TAU: f64 = 0.14;
/// A sustained fall from this sprint episode's own pace peak is also a
/// genuine slowdown, even when the reduced pace is still above the absolute
/// entry threshold (for example running down to brisk walking).
/// The slower aggregate must also confirm the slowdown. Fast-only troughs
/// during real running flicker; a genuine slowdown lowers both estimates.
const SPRINT_FAST_SLOW_CONFIRM_RATIO: f64 = 0.65;
const SPRINT_PEAK_DROP_RATIO: f64 = 0.50;
const SPRINT_PEAK_DROP_SLOW_RATIO: f64 = 0.65;
/// Only use the peak-relative release for a genuine sprint/running peak,
/// not a marginal walking false positive hovering near the entry threshold.
const SPRINT_PEAK_DROP_MIN_RATIO: f64 = 1.20;
const SPRINT_PEAK_DROP_GRACE: Duration = Duration::from_millis(360);
/// A quiet gap uses the short running hold only when the faster decay
/// estimate is well below the slower aggregate at the last usable motion:
/// that is genuine deceleration into a slowdown, not a steady running stride
/// gap or sensor dropout (whose fast/slow ratio stays near or above one).
const SPRINT_QUIET_DECEL_RATIO: f64 = 0.85;
/// Deceleration into a running stop still carries meaningful pace at the last
/// motion. A tiny residual slide after a long low-speed transfer must keep
/// the normal walking hold.
const SPRINT_QUIET_MIN_PACE_RATIO: f64 = 0.05;
/// A quiet interval this soon after sprinting uses the shorter running hold.
const SPRINT_RECENT_QUIET_WINDOW: Duration = Duration::from_millis(700);
const WEAK_UNCORROBORATED_TURN_TAU: f64 = 0.09;
/// Steering response is independent of the fitted speed acceleration so pace
/// calibration cannot change turn/precision direction dynamics.
const DIRECTION_RESPONSE_TAU: f64 = 0.05;

const PAIR_WINDOW: Duration = Duration::from_millis(700);
const PAIR_DIRECTION_LIMIT: f64 = 45.0;
/// Persistent left/right shoe angular offset at which paired averaging is
/// used at full weight. Smaller offsets blend toward the current measured
/// direction so that symmetric shoes do not inherit stale turn lag.
const PAIR_FULL_BIAS: f64 = 8.0;
/// Slow adaptation of the measured left/right shoe offset. Turns add a
/// short-lived differential that cancels over a few seconds; per-shoe yaw
/// bias is persistent.
const PAIR_BIAS_TAU: f64 = 3.0;
/// Body turn rate above which shoe asymmetry is not learned.
const PAIR_TURN_RATE_LIMIT: f64 = 25.0;

pub(crate) fn quaternion_heading(quaternion: [f64; 4]) -> f64 {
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
        // A weak slip as a foot lifts should not replace its entire
        // stance direction. A strong pivot still replaces it immediately.
        if magnitude >= previous_direction.weight * 0.5 {
            *previous = Some(observed_direction);
        }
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

struct PairContext<'a> {
    biases: [[f32; 2]; 2],
    forward_weight: f64,
    bias: &'a mut Option<f64>,
    elapsed_seconds: f64,
    turning: bool,
}

fn paired_direction(
    feet: &[Option<FootDirection>; 2],
    now: Instant,
    measured_direction: f64,
    previous_direction: f64,
    context: &mut PairContext,
) -> Option<f64> {
    let left = feet[0].filter(|v| now.saturating_duration_since(v.at) <= PAIR_WINDOW)?;
    let right = feet[1].filter(|v| now.saturating_duration_since(v.at) <= PAIR_WINDOW)?;
    let (left_x, left_y) = correct_shoe_yaw(
        left.x,
        left.y,
        left.weight,
        context.biases[0],
        context.forward_weight,
    );
    let (right_x, right_y) = correct_shoe_yaw(
        right.x,
        right.y,
        right.weight,
        context.biases[1],
        context.forward_weight,
    );

    let separation = angle_delta(
        left_x.atan2(left_y).to_degrees(),
        right_x.atan2(right_y).to_degrees(),
    );
    if separation.abs() >= PAIR_DIRECTION_LIMIT
        || angle_delta(measured_direction, previous_direction).abs() >= PAIR_DIRECTION_LIMIT
    {
        return None;
    }
    let weight = if let Some(previous) = *context.bias {
        // A sustained turn adds a differential shoe angle. Learn the
        // persistent per-shoe offset only during straight gait.
        if !context.turning {
            let alpha = -(-context.elapsed_seconds.max(0.0) / PAIR_BIAS_TAU).exp_m1();
            *context.bias = Some(previous + alpha * angle_delta(separation, previous));
        }
        (previous.abs() / PAIR_FULL_BIAS).clamp(0.0, 1.0)
    } else if context.turning {
        0.0
    } else {
        *context.bias = Some(separation);
        (separation.abs() / PAIR_FULL_BIAS).clamp(0.0, 1.0)
    };
    if weight <= 0.02 {
        return None;
    }
    let left_magnitude = left_x.hypot(left_y);
    let right_magnitude = right_x.hypot(right_y);

    if left_magnitude <= 1e-6 || right_magnitude <= 1e-6 {
        return None;
    }

    // Equal unit averaging cancels opposing left/right shoe yaw biases.
    // Weak or stale samples are excluded by motion reliability gates before
    // they can contribute here.
    let left_unit_x = left_x / left_magnitude;
    let left_unit_y = left_y / left_magnitude;
    let right_unit_x = right_x / right_magnitude;
    let right_unit_y = right_y / right_magnitude;
    let average = (left_unit_x + right_unit_x)
        .atan2(left_unit_y + right_unit_y)
        .to_degrees();
    Some(measured_direction + weight * angle_delta(average, measured_direction))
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
        start_deg: 8.0,
        fast_factor: 0.15,
        corroborated_only: true,
        #[cfg(test)]
        weak_bilateral: false,
    };

    /// Angle at which steering reaches the full fast-turn gain. Medium deliberate
    /// turns (tight-space pivots) sit below the old 70 deg saturation and only ever
    /// received a partial boost; saturating earlier makes them respond without
    /// touching the sub-`start_deg` straight-walk noise floor.
    pub const TURN_BOOST_FULL_DEGREES: f64 = 45.0;

    fn time_factor(self, delta: f64, paired: bool) -> f64 {
        if self.corroborated_only && !paired {
            return 1.0;
        }

        let direction_blend = ((delta.abs() - self.start_deg)
            / (Self::TURN_BOOST_FULL_DEGREES - self.start_deg))
            .clamp(0.0, 1.0);
        1.0 + (self.fast_factor - 1.0)
            * direction_blend
            * direction_blend
            * (3.0 - 2.0 * direction_blend)
    }
}

// Keep the calibrated timing stream independent from legacy cadence telemetry.
// Its equations are the same as the tested estimator, with explicit reset on
// stop or missing shoe freshness.
/// A real foot landing follows at least this much continuous swing. Brief
/// pressure-report drops (about 20-60 ms) happen during double support while
/// the shoe never leaves the surface; they must not look like new steps and
/// corrupt the cadence used to tell walking from running.
const MIN_SWING_FOR_LANDING: Duration = Duration::from_millis(100);

#[derive(Default)]
struct CadenceState {
    missing: [bool; 2],
    hz: f64,
    instant_hz: f64,
    interval: f64,
    pending_interval: f64,
    pending_count: u8,
    last_step: Option<Instant>,
    last_foot: Option<bool>,
    prev_l: bool,
    prev_r: bool,
    off_since: [Option<Instant>; 2],
}
impl CadenceState {
    fn update_swing(&mut self, now: Instant, side: usize, grounded: bool, previous: bool) {
        if grounded {
            if previous {
                // Still grounded: not swinging.
                self.off_since[side] = None;
            }
        } else if previous || self.off_since[side].is_none() {
            // First observation of this swing, or a new swing after stance.
            self.off_since[side] = Some(now);
        }
    }

    fn update(
        &mut self,
        now: Instant,
        left_grounded: bool,
        right_grounded: bool,
        legacy_steps: f64,
        reject_short_interval: bool,
    ) {
        let previous = [self.prev_l, self.prev_r];
        self.update_swing(now, 0, left_grounded, previous[0]);
        self.update_swing(now, 1, right_grounded, previous[1]);
        // A genuine landing needs an observed swing first. The initial report
        // has no history and is treated as a landing to establish step order.
        let swing_long_enough = |i: usize, previous: bool| {
            previous
                || self.off_since[i].is_none_or(|start| {
                    now.saturating_duration_since(start) >= MIN_SWING_FOR_LANDING
                })
        };
        // A simultaneous false-to-true transition follows a both-off report
        // gap; it is not an alternating step and must not corrupt foot order.
        let both_landed = left_grounded && !self.prev_l && right_grounded && !self.prev_r;
        let landed_foot = if both_landed {
            // Both shoes can report landing together when a fast stride or
            // contact-report gap coalesces the edges. The gait still
            // alternates; treat it as the next expected foot only when that
            // foot actually completed a long enough observed swing. A receiver
            // stall that coalesces unrelated contact edges must not manufacture
            // an extra high-rate step.
            self.last_foot.map(|foot| !foot).filter(|&foot| {
                let side = usize::from(!foot);
                swing_long_enough(side, previous[side])
            })
        } else if left_grounded && !self.prev_l {
            swing_long_enough(0, previous[0]).then_some(true)
        } else if right_grounded && !self.prev_r {
            swing_long_enough(1, previous[1]).then_some(false)
        } else {
            None
        };
        // Clear the swing clock for the foot that just landed.
        if left_grounded {
            self.off_since[0] = None;
        }
        if right_grounded {
            self.off_since[1] = None;
        }
        self.prev_l = left_grounded;
        self.prev_r = right_grounded;
        if let Some(foot) = landed_foot
            && self.last_foot != Some(foot)
        {
            if let Some(last) = self.last_step {
                let step_interval = now.saturating_duration_since(last).as_secs_f64();
                if step_interval <= 0.15 && reject_short_interval {
                    // A rejected contact edge must not consume the next valid
                    // alternating step or advance the cadence evidence clock.
                    return;
                }
                // A plausible step updates the cadence estimate. A double-time
                // gap from one missed landing is consumed by the step clock but
                // cannot halve the cadence estimate, and the next normal step
                // resynchronizes without locking the estimator.
                let plausible = step_interval > 0.15 && step_interval <= 0.85;
                let consistent = self.interval <= 0.0
                    || (step_interval >= self.interval * 0.72
                        && step_interval <= self.interval * 1.35);
                let mut accept = plausible && consistent;
                if plausible && !consistent {
                    // One missed or doubled landing must not lock the cadence
                    // estimator at the old half/double rate. Count consecutive
                    // mutually similar intervals at the new pace and resync.
                    // Faster pace needs two steps; a slower pace needs three so
                    // every other missed landing cannot halve cadence at once.
                    let similar = self.pending_interval > 0.0
                        && step_interval >= self.pending_interval * 0.72
                        && step_interval <= self.pending_interval * 1.35;
                    self.pending_count = if similar {
                        self.pending_count.saturating_add(1)
                    } else {
                        1
                    };
                    self.pending_interval = step_interval;
                    // Two consecutive steps at a new mutually consistent
                    // interval are enough to resynchronize in either
                    // direction. A single missed or doubled landing is
                    // followed by a step at the old interval, which resets the
                    // candidate without ever moving the estimate.
                    if self.pending_count >= 2 {
                        self.interval = step_interval;
                        self.pending_interval = 0.0;
                        self.pending_count = 0;
                        accept = true;
                    }
                } else if plausible {
                    self.pending_interval = 0.0;
                    self.pending_count = 0;
                }
                if accept {
                    if self.interval > 0.0 && consistent {
                        self.interval = 0.5 * self.interval + 0.5 * step_interval;
                    } else {
                        self.interval = step_interval;
                    }
                    // Instant cadence follows the newest accepted interval so
                    // a real pace change is visible after one step instead of
                    // waiting for the smoothed interval to converge.
                    let instant = 4.0f64.min(1.0 / step_interval);
                    self.instant_hz = instant;
                    if self.hz > 0.0 {
                        self.hz += 0.65 * (instant - self.hz);
                    } else {
                        // The first clean alternating step gives a full cadence
                        // estimate; starting from half rate made phase drift.
                        self.hz = instant;
                    }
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
            self.instant_hz = 0.0;
            self.last_step = None;
            self.last_foot = None;
        }
    }
    fn phase_hz(&self, now: Instant) -> f64 {
        // Use the smoothed cadence: the instant interval jitters with report
        // timing and packet loss, which makes the sway phase drift.
        let _ = now;
        self.hz
    }
    /// A stale or missing shoe frame is not a stop. Keep cadence history across
    /// short stale gaps and require sustained loss before clearing it.
    fn stale(&mut self, now: Instant, left_grounded: bool, right_grounded: bool) {
        let previous = [self.prev_l, self.prev_r];
        self.update_swing(now, 0, left_grounded, previous[0]);
        self.update_swing(now, 1, right_grounded, previous[1]);
        if left_grounded {
            self.off_since[0] = None;
        }
        if right_grounded {
            self.off_since[1] = None;
        }
        self.prev_l = left_grounded;
        self.prev_r = right_grounded;
        if self
            .last_step
            .is_some_and(|last| now.saturating_duration_since(last).as_secs_f64() > 0.85)
        {
            self.last_step = None;
            self.last_foot = None;
        }
    }
    // Resynchronize a shoe when its reports resume after a gap. The gap
    // cannot supply a landing edge or leave a stale swing timer running.
    fn resync(&mut self, fresh: [bool; 2], grounded: [bool; 2]) {
        for i in 0..2 {
            if !fresh[i] {
                self.missing[i] = true;
            } else if std::mem::take(&mut self.missing[i]) {
                if i == 0 {
                    self.prev_l = grounded[0];
                } else {
                    self.prev_r = grounded[1];
                }
                self.off_since[i] = None;
            }
        }
    }
    fn end_episode(&mut self) {
        self.hz = 0.0;
        self.instant_hz = 0.0;
        self.interval = 0.0;
        self.pending_interval = 0.0;
        self.pending_count = 0;
        self.last_step = None;
        self.last_foot = None;
        self.off_since = [None, None];
    }
}

#[derive(Default)]
struct SlideWindow {
    samples: VecDeque<(Instant, f64)>,
    area: f64,
}
impl SlideWindow {
    fn clear(&mut self) {
        self.samples.clear();
        self.area = 0.;
    }
    fn push(&mut self, now: Instant, input: f64, period: f64) -> f64 {
        if let Some(&(at, last)) = self.samples.back() {
            self.area += last * now.saturating_duration_since(at).as_secs_f64();
        }
        self.samples.push_back((now, input));
        let edge = now - Duration::from_secs_f64(period);
        while self.samples.len() > 1 && self.samples[1].0 <= edge {
            let (at, x) = self.samples.pop_front().unwrap();
            self.area -= x * self.samples[0]
                .0
                .saturating_duration_since(at)
                .as_secs_f64();
        }
        let (at, x) = self.samples[0];
        let elapsed = now.saturating_duration_since(at.max(edge)).as_secs_f64();
        if elapsed > 0.0 {
            (self.area - x * edge.saturating_duration_since(at).as_secs_f64()).max(0.) / elapsed
        } else {
            input
        }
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
    slide: SlideWindow,
    short: SlideWindow,
    gait_peaks: VecDeque<(Instant, f64)>,
    foot_directions: [Option<FootDirection>; 2],
    pair_bias: Option<f64>,
    last_turn_rate: f64,
    heading_window: VecDeque<(Instant, f64)>,
    heading_sway: HeadingSwayEstimator,
    last_coarse_motion: Option<Instant>,
    last_active_l: Option<Instant>,
    last_active_r: Option<Instant>,
    #[cfg(test)]
    weak_last_support: Option<(bool, Instant)>,
    #[cfg(test)]
    weak_alternations: u8,
    #[cfg(test)]
    weak_prev_active: [bool; 2],
    /// Diagnostic: last apply_directional_gain triple (output_direction_offset,
    /// movement_angle_deg, turn_factor). Not part of the game API.
    debug_direction_gain: (f64, f64, f64),
    last_update: Option<Instant>,
    last_motion: Option<Instant>,
    last_usable_motion: Option<Instant>,
    planted_since: Option<Instant>,
    quiet_planted: bool,
    quiet_stopped: bool,
    quiet_sprint_stale: bool,
    quiet_latch_pending: bool,
    quiet_sensor_gap: bool,
    quiet_amp: f64,
    gait_mode: bool,
    responsive_mode: bool,
    sprint_since: Option<Instant>,
    sprint_below_since: Option<Instant>,
    /// Fast attack and slower release for raw shoe pulses. The manual
    /// decision below checks both the last step and the complete stride.
    sprint_speed: Option<(Instant, f64)>,
    sprint_stride: SlideWindow,
    sprint_step: SlideWindow,
    sprint_decision: Option<f64>,
    sprint_fast_speed: Option<(Instant, f64)>,
    sprint_stale_since: Option<Instant>,
    sprint_reversed: bool,
    last_raw_sprint_speed: f64,
    sprint_fast_low_since: Option<Instant>,
    sprint_release_peak: Option<f64>,
    sprint_peak_low_since: Option<Instant>,
    last_sprint: Option<Instant>,
    /// Rolling median of recent raw pace used by the sprint classifier. A
    /// median over about half a second rejects stride-phase peaks and sensor
    /// outliers without holding onto an old peak when pace drops.
    sprint_window: VecDeque<(Instant, f64)>,
    sprint_values: Vec<f64>,
    sprint_peak: Option<f64>,
    sprint_inhibited: bool,
    sprint_sensor_stale: bool,
    pub(super) cadence: f64,
    contact_score: Option<f64>,
    classifier_support: [OpticalSupport; 2],
    stride_start: [Option<Instant>; 2],
    stride_integral: [[f64; 2]; 2],
    stride_prev: [[f64; 2]; 2],
    stride_complete: [Option<(Instant, f64)>; 2],
    /// Contact pulses close after this long without a detected shoe, so a
    /// brief optical flicker inside one stance does not split a step.
    stride_pending_end: [Option<Instant>; 2],
    /// Recent completed stance displacements for each shoe. Keeping the two
    /// shoes separate prevents one shoe's sample count from dominating the
    /// stride feature. Retained across brief stale reports for the classifier.
    stride_history: [VecDeque<(Instant, f64)>; 2],
    stride_score: Option<f64>,
    /// Longer-window contact duty for the classifier. Summing the two shoe
    /// duty EMAs still carries stride-phase ripple at walking cadence; one
    /// second averages about one and a half stride cycles without hiding a
    /// real gait change for long.
    classifier_contact: Option<(Instant, f64)>,
    gait_pace_ready: bool,
    gait_fast_since: Option<Instant>,
    gait_low_since: Option<Instant>,
    bilateral_hold: Option<(Instant, f64)>,
    /// True when unequal left/right contact has confirmed alternating gait in
    /// the current movement episode.
    contact_alternation: bool,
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
        let mut slide = std::mem::take(&mut self.slide);
        slide.clear();
        let mut heading_window = std::mem::take(&mut self.heading_window);
        let mut heading_sway = std::mem::take(&mut self.heading_sway);
        gait_peaks.clear();
        heading_window.clear();
        heading_sway.reset();
        *self = Self::default();
        self.gait_peaks = gait_peaks;
        self.slide = slide;
        self.heading_window = heading_window;
        self.heading_sway = heading_sway;
        self.cal_heading = cal_heading;
        self.cal_hmd = cal_hmd;
        self.recenter_seq = recenter_seq;
    }

    fn clear_stride_evidence(&mut self) {
        for shoe in &mut self.classifier_support {
            shoe.bridged = false;
            shoe.uncertain = false;
            shoe.period = None;
            shoe.retained = None;
            shoe.completed = None;
            shoe.start = None;
            shoe.previous_end = None;
            shoe.cycle_duty = None;
        }
        self.stride_start = [None; 2];
        self.stride_complete = [None; 2];
        self.stride_pending_end = [None; 2];
        self.stride_integral = [[0.0; 2]; 2];
        self.stride_prev = [[0.0; 2]; 2];
        self.stride_history = std::array::from_fn(|_| VecDeque::new());
        self.stride_score = None;
        self.classifier_contact = None;
    }

    pub fn stride_score(&self) -> Option<f64> {
        self.stride_score
    }

    /// Relative slide displacement of recent completed steps: the median norm
    /// of the integrated shoe motion vector over the last four completed
    /// slide pulses. Counts have no verified metre scale, so this is a
    /// relative foot-travel measure, not an absolute length in metres. It
    /// survives short stale gaps because the last completed steps remain valid
    /// for the current movement episode.
    pub fn stride_displacement(&self) -> Option<f64> {
        let side_median = |history: &VecDeque<(Instant, f64)>| -> Option<f64> {
            // A stride window that has just restarted after a stop is not a
            // stable displacement estimate yet. Wait for at least three
            // completed steps so the short first steps cannot drag the
            // classifier score toward walking.
            if history.len() < 3 {
                return None;
            }
            let mut values = [0.0; 4];
            let mut count = 0;
            for &(_, value) in history.iter().rev().take(4) {
                values[count] = value;
                count += 1;
            }
            values[..count].sort_by(f64::total_cmp);
            let mid = count / 2;
            Some(if count % 2 == 1 {
                values[mid]
            } else {
                0.5 * (values[mid - 1] + values[mid])
            })
        };
        let left = side_median(&self.stride_history[0]);
        let right = side_median(&self.stride_history[1]);
        match (left, right) {
            (Some(a), Some(b)) => Some(0.5 * (a + b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }
    /// Effort is unknown without a calibrated bilateral stance reference.
    pub fn gait_effort(&self) -> Option<sprint_classifier::GaitEffort> {
        self.sprint_classifier_state.effort
    }

    pub fn contact_score(&self) -> Option<f64> {
        self.contact_score
    }
    pub fn cadence_hz(&self) -> f64 {
        self.calibration_cadence.hz
    }
    // A short interval of measured bilateral optical absence can occur
    // between slides. Suppress output while quiet, but keep the bounded
    // classifier history. A planted stop or reversal must release it.
    fn between_slides(&self, sample: &Sample) -> bool {
        !self.sprint_reversed
            && !sample.gl
            && !sample.gr
            && self
                .last_usable_motion
                .is_some_and(|at| sample.time.saturating_duration_since(at) <= MOTION_RESET_GAP)
    }

    pub(crate) fn classifier_sample(&self, sample: &Sample) -> FeaturePoint {
        let mut point =
            self.classifier_features(sample.fresh_left && sample.fresh_right, sample.time);
        if sample.fresh_left
            && sample.fresh_right
            && self.sprint_inhibited
            && !self.between_slides(sample)
        {
            point.fresh = true;
            point.moving = false;
        }
        point
    }

    pub fn classifier_features(&self, fresh: bool, time: Instant) -> FeaturePoint {
        // Use the smoothed cadence estimate: the newest single-step interval
        // jitters with report loss and can dip into the running band during a
        // brisk walking transfer. The 0.65 update keeps onset within one step.
        let cadence = self.calibration_cadence.hz;
        let cadence =
            (self.fit_cadence > 0.0 && heading::valid_cadence(cadence)).then_some(cadence);
        // Per-foot median of recent stance travel. The optical shoe vector
        // is integrated over each contact cycle, so this is relative slide
        // travel on the plate; it is not an absolute length in centimetres.
        let stride_length = self.stride_displacement();
        // Sensor freshness is kept separate from movement inhibition so an
        // explicit stop or reversal clears sprint immediately, while missing
        // shoe reports can use the classifier's bounded stale hold.
        let reversed = self.sprint_inhibited && !self.sprint_sensor_stale && self.moving;
        FeaturePoint {
            interrupted: self
                .classifier_support
                .each_ref()
                .map(|foot| foot.uncertain || foot.retained.is_some() || foot.interrupted),
            t: time,
            cycle_duty: self
                .classifier_support
                .each_ref()
                .map(|foot| foot.recent(time).and_then(|v| v.2)),
            stance: self
                .classifier_support
                .each_ref()
                .map(|foot| foot.recent(time).map(|(t, d, _)| (t, d))),
            peak: self
                .gait_peaks
                .front()
                .filter(|(at, _)| time.saturating_duration_since(*at) < GAIT_PEAK_WINDOW)
                .map_or(0., |(_, peak)| *peak),
            x: [
                Some(self.sprint_peak.unwrap_or_else(|| {
                    self.sprint_speed.map_or(self.out_speed, |(_, speed)| speed)
                })),
                cadence,
                self.classifier_support[0]
                    .duty
                    .zip(self.classifier_support[1].duty)
                    .and_then(|_| self.classifier_contact.map(|(_, value)| value)),
                stride_length,
            ],
            moving: self.moving && !reversed,
            fresh: fresh && !self.sprint_inhibited,
        }
    }
    pub fn recenter(&mut self, hmd: Option<f64>) {
        self.cal_heading = self.heading;
        self.cal_hmd = hmd;
        self.recenter_seq = self.recenter_seq.wrapping_add(1);
    }

    /// Debug accessor: current smoothed steering offset (degrees). Used by the
    /// compare harness to localise turn-tracking errors. Not part of the game API.
    pub fn debug_move_offset(&self) -> f64 {
        self.move_offset
    }

    /// Debug accessor: (output_direction_offset, movement_angle_deg, turn_factor)
    /// from the most recent apply_directional_gain. Diagnostic only.
    pub fn debug_direction_gain(&self) -> (f64, f64, f64) {
        self.debug_direction_gain
    }

    /// Debug accessor: current body heading and steering direction (degrees).
    /// Diagnostic only; `direction` is pub(super) and not reachable from the
    /// compare harness.
    pub fn debug_heading_direction(&self) -> (f64, f64) {
        (self.heading, self.direction)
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
            if self.sprint_inhibited && cache.classifier.is_none() && !self.sprint_sensor_stale {
                reference.clear_sprint();
            }
            if let Some(classifier) = cache.classifier {
                let point = reference.classifier_sample(sample);
                self.sprinting = self.sprint_classifier_state.update(&point, &classifier);
            } else {
                self.sprinting = reference.sprinting;
            }
        }
        if self.sprint_inhibited {
            // Complete sensor loss, a confirmed stop or a sharp reversal still
            // clears sprint state immediately. A single stale shoe can hold an
            // already active sprint for the bounded stale interval, so the
            // manual reference state owns that case and the live state mirrors
            // it without an extra clear.
            if cache.classifier.is_some() && !self.sprint_sensor_stale {
                self.clear_sprint();
                if !self.between_slides(sample) {
                    self.sprint_classifier_state.clear_and_hold(sample.time);
                }
            }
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

        let report_gap_seconds = self
            .last_update
            .map_or(0.02, |t| now.saturating_duration_since(t).as_secs_f64());
        // Scale the C2 response from its nominal 11 ms sensor cadence. Keep
        // the real gap for stale/cadence handling, but do not let a missing
        // report block make a single resumed sample advance low-pass filters
        // by the whole gap. Contact and stride use the real gap below.
        let legacy_steps = self.last_update.map_or(1.0, |_| report_gap_seconds / 0.011);
        self.last_update = Some(now);
        let elapsed_seconds = report_gap_seconds.min(0.05);
        let gain_at = |gain: f64| 1.0 - (1.0 - gain.clamp(0.0, 1.0)).powf(legacy_steps);

        // End the old gait before classifying this report. A returning nonzero
        // shoe sample must not renew an already expired episode.
        if gait_mode
            && self
                .last_motion
                .is_some_and(|at| now.saturating_duration_since(at) >= self.gait_motion_expiry())
        {
            self.expire_gait_motion();
            self.calibration_cadence.end_episode();
            self.clear_stride_evidence();
            self.clear_sprint();
            self.sprint_classifier_state = ClassifierState::default();
        }
        if sample.fresh_left && sample.fresh_right && left_grounded != right_grounded {
            self.contact_alternation = true;
        }

        let sensor_heading = quaternion_heading(quaternion);

        let fresh = [sample.fresh_left, sample.fresh_right];
        let grounded = [left_grounded, right_grounded];
        self.legacy_cadence.resync(fresh, grounded);
        self.calibration_cadence.resync(fresh, grounded);
        self.legacy_cadence
            .update(now, left_grounded, right_grounded, legacy_steps, false);
        self.cadence = self.legacy_cadence.hz;
        if sample.fresh_left && sample.fresh_right {
            self.calibration_cadence
                .update(now, left_grounded, right_grounded, legacy_steps, true);
        } else {
            self.calibration_cadence
                .stale(now, left_grounded, right_grounded);
        }

        // During running flight, or a brief contact-report dropout, neither
        // flag is set while the shoes still report valid sliding motion. Use
        // the fresh reports rather than injecting a zero-speed gap. With one
        // grounded shoe, trust only the grounded shoe.
        let neither_grounded =
            !(left_grounded && sample.fresh_left || right_grounded && sample.fresh_right);
        let left_motion = if (left_grounded || neither_grounded) && sample.fresh_left {
            left.unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        let right_motion = if (right_grounded || neither_grounded) && sample.fresh_right {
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

        // Bilateral pace evidence: summing both grounded shoe magnitudes is
        // substantially steadier across a stride than taking only the stronger
        // shoe, because the load handed from one foot to the other is retained.
        // The compensation keeps the historical output scale for manual users.
        let left_magnitude = f64::from(left_motion.0).hypot(f64::from(left_motion.1));
        let right_magnitude = f64::from(right_motion.0).hypot(f64::from(right_motion.1));
        let deadzone = f64::from(params.deadzone);
        let left_amplitude = if left_magnitude >= deadzone {
            left_magnitude
        } else {
            0.0
        };
        let right_amplitude = if right_magnitude >= deadzone {
            right_magnitude
        } else {
            0.0
        };
        let mut bilateral_amplitude = if sample.fresh_left && sample.fresh_right {
            let fused = 0.9 * (left_amplitude + right_amplitude);
            self.bilateral_hold = Some((now, fused));
            fused
        } else if (sample.fresh_left || sample.fresh_right)
            && self.bilateral_hold.is_some_and(|(at, _)| {
                now.saturating_duration_since(at) <= BILATERAL_ACTIVITY_WINDOW
            })
        {
            // One sensor dropped out: keep the last fused bilateral pace for
            // up to one stride instead of letting the remaining shoe's
            // alternating support halve the estimated speed.
            self.bilateral_hold
                .map_or(magnitude, |(_, held)| held.max(magnitude))
        } else {
            // Fall back to the available shoe at its original single-foot
            // scale rather than letting bilateral fusion drop a sustained run.
            magnitude
        };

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

        // Shared quiet-input hold for all movement modes (Classic, Gait,
        // Responsive). Genuine dual-sensor loss stays an immediate stop.
        let usable_motion = left_active || right_active;
        let both_stale = !sample.fresh_left && !sample.fresh_right;
        let mut quiet_holding = false;
        if both_stale {
            self.last_usable_motion = None;
            self.planted_since = None;
            self.quiet_planted = false;
            self.quiet_stopped = true;
            self.quiet_sprint_stale = false;
            self.quiet_latch_pending = false;
            self.quiet_sensor_gap = false;
            self.amp = 0.0;
            self.energy = 0.0;
            self.slide.clear();
            self.short.clear();
            self.quiet_amp = 0.;
            self.bilateral_hold = None;
            self.gait_peaks.clear();
            self.clear_speed_and_cruise();
        } else if usable_motion {
            self.last_usable_motion = Some(now);
            self.planted_since = None;
            self.quiet_planted = false;
            self.quiet_stopped = false;
            self.quiet_sprint_stale = false;
            self.quiet_latch_pending = true;
            self.quiet_sensor_gap = false;
        } else {
            if self.quiet_latch_pending {
                self.quiet_latch_pending = false;
                // Latch whether the last usable motion was a decelerating
                // running/sprint effort. If the quiet interval has no sensor
                // dropout, the shorter running hold applies; a dropout falls
                // back to the normal hold so a short sensor loss cannot stop a
                // runner. Fit profiles can raise the sprint threshold, so the
                // latch also accepts the deceleration evidence when the fitted
                // classifier did not keep sprint engaged.
                let recent_sprint = self.sprinting
                    || self.last_sprint.is_some_and(|at| {
                        now.saturating_duration_since(at) <= SPRINT_RECENT_QUIET_WINDOW
                    });
                // A fitted classifier uses its own amplitude floor; the manual
                // threshold is only its unused fallback and can sit far above
                // the fitted pace scale. Do not let that fallback lengthen the
                // stop hold after running.
                let pace_gate = if params.sprint_classifier_enabled != 0.0
                    && params.sprint_classifier_floor > 0.0
                {
                    params.sprint_classifier_floor
                } else {
                    params.sprint_threshold
                };
                let decelerating = match (self.sprint_fast_speed, self.sprint_speed) {
                    (Some((_, fast)), Some((_, slow))) => {
                        fast < slow * SPRINT_QUIET_DECEL_RATIO
                            && self.last_raw_sprint_speed
                                > f64::from(pace_gate) * SPRINT_QUIET_MIN_PACE_RATIO
                    }
                    _ => false,
                };
                // A fitted classifier can release before the final braking
                // frame even when the preceding gait was running. The
                // deceleration itself is then evidence for the shorter stop
                // hold; do not wait for a sprint latch that already ended.
                let running_stop =
                    recent_sprint || (params.sprint_classifier_enabled != 0.0 && decelerating);
                self.quiet_sprint_stale = running_stop && decelerating;
            }
            if !sample.fresh_left || !sample.fresh_right {
                self.quiet_sensor_gap = true;
            }
            // Both-planted stop confirmation needs both contacts to stay
            // planted continuously. A brief both-contact flicker during a
            // normal stride gap does not trigger the shorter planted hold.
            if left_grounded && right_grounded {
                self.planted_since.get_or_insert(now);
            } else {
                self.planted_since = None;
            }
            let planted_hold = self
                .planted_since
                .is_some_and(|since| now.saturating_duration_since(since) >= QUIET_HOLD_PLANTED);
            self.quiet_planted = planted_hold;
            let quiet_elapsed = self
                .last_usable_motion
                .map(|last| now.saturating_duration_since(last));
            let stale_sprint_hold = self.quiet_sprint_stale
                && !self.quiet_sensor_gap
                && quiet_elapsed.is_some_and(|elapsed| elapsed >= QUIET_HOLD_STALE_SPRINT);
            quiet_holding = !self.quiet_stopped
                && quiet_elapsed.is_some_and(|elapsed| {
                    elapsed < QUIET_HOLD_NORMAL && !planted_hold && !stale_sprint_hold
                });
            if !quiet_holding && quiet_elapsed.is_some() {
                // Hold has ended: declare the stop and release all retained
                // mode speed immediately so no decay tail remains. Latch the
                // stop until usable motion returns so a planted stop cannot
                // re-enter the normal hold after its shorter window.
                self.quiet_stopped = true;
                self.quiet_planted = true;
                self.quiet_sprint_stale = false;
                self.quiet_latch_pending = false;
                self.quiet_sensor_gap = false;
                self.amp = 0.0;
                self.energy = 0.0;
                self.quiet_amp = 0.0;
                self.bilateral_hold = None;
                self.slide.clear();
                self.short.clear();
                self.clear_speed_and_cruise();
            }
        }

        // Gait episode evidence (recent shoe activity and coarse steps) stays
        // valid until the episode reset boundary; otherwise a returning small
        // step after a quiet stop would be classified before the episode resets.
        let evidence_window = if gait_mode {
            self.gait_motion_expiry()
        } else {
            BILATERAL_ACTIVITY_WINDOW
        };
        let recent = |last: Option<Instant>| {
            last.is_some_and(|t| now.saturating_duration_since(t) <= evidence_window)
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

        let starting_gait = self
            .last_motion
            .is_none_or(|last| now.saturating_duration_since(last) >= GAIT_MOTION_EXPIRY);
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
                self.pair_bias = None;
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
            // Speed initiation can respond to a light precision pulse, but
            // steering needs enough motion for its angle to be meaningful.
            // Near the deadzone, single-shoe noise can point nearly backward.
            let significant_turn =
                angle_delta(angle.to_degrees(), self.move_offset).abs() >= REVERSAL_ANGLE_DEGREES;
            let threshold_multiplier =
                if (single_foot || precision || weak_gait) && (starting_gait || significant_turn) {
                    1.5
                } else if single_foot || precision || weak_gait {
                    2.5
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

                // During precision steps, average the two current shoe
                // directions equally when both move strongly and agree. This
                // cancels opposing yaw bias without retaining a stale shoe.
                let current_pair = if precision && !single_foot {
                    let unit = |motion: (i16, i16)| {
                        let (x, y) = (-f64::from(motion.0), f64::from(motion.1));
                        let magnitude = x.hypot(y);
                        (magnitude >= deadzone).then_some((x / magnitude, y / magnitude))
                    };
                    match (unit(left_motion), unit(right_motion)) {
                        (Some(left), Some(right))
                            if angle_delta(
                                left.0.atan2(left.1).to_degrees(),
                                right.0.atan2(right.1).to_degrees(),
                            )
                            .abs()
                                < PAIR_DIRECTION_LIMIT =>
                        {
                            Some((left.0 + right.0).atan2(left.1 + right.1).to_degrees())
                        }
                        _ => None,
                    }
                } else {
                    None
                };

                let measured_direction = if let Some(direction) = current_pair {
                    direction
                } else if calibrated && biases != [[0.0; 2]; 2] {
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

                // Persistent paired directions require both shoes to support
                // normal gait. Precision steps use current measured motion so a
                // shoe that is not moving cannot hold a stale steering angle.
                // A rejected stance-edge sample must not corroborate its
                // own prior direction. Use the normal unpaired response
                // until the moving shoe supplies a new reliable direction.
                let rejected = [left_active, right_active]
                    .into_iter()
                    .zip(self.foot_directions)
                    .any(|(active, foot)| active && foot.is_some_and(|f| f.at != now));
                let paired_estimate = if calibrated && !rejected {
                    let feet = self.foot_directions;
                    let mut context = PairContext {
                        biases,
                        forward_weight,
                        bias: &mut self.pair_bias,
                        elapsed_seconds,
                        turning: self.last_turn_rate.abs() > PAIR_TURN_RATE_LIMIT,
                    };
                    paired_direction(
                        &feet,
                        now,
                        measured_direction,
                        self.move_offset,
                        &mut context,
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

                // Use a paired estimate only when both retained shoe directions
                // are current and agree. A stale early shoe direction must not
                // steer precision movement. Otherwise use the current measured
                // direction of the active shoes.
                let next_direction = paired_estimate.unwrap_or(measured_direction);
                let direction_change =
                    (next_direction - self.move_offset + 180.0).rem_euclid(360.0) - 180.0;
                // Reject weak opposing slips during strong gait; allow strong reversals and precise
                // lateral steps. Compare with the recent stride peak envelope, not
                // the pace-smoothed energy, so direction acceptance does not
                // change when acceleration or accuracy smoothing changes.
                let peak = self.recent_gait_peak(now);
                let strong_enough =
                    peak <= 0.0 || magnitude * f64::from(params.base_scale) >= 0.5 * peak;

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
                // Strong opposing shoes with no net motion (for example a
                // stationary pivot) clear movement immediately. Weak opposing
                // noise at a stance transfer is a stride trough instead: keep
                // the previous pace/direction state so the trough bridge does
                // not turn a foot change into a stop and restart.
                let recent_peak = self.recent_gait_peak(now);
                let weak_transfer = recent_peak > 0.0
                    && magnitude * f64::from(params.base_scale) < 0.5 * recent_peak;
                magnitude = 0.0;
                bilateral_amplitude = 0.0;
                if !weak_transfer {
                    self.energy = 0.0;
                    self.gait_peaks.clear();
                    self.speed = 0.0;
                    self.last_motion = None;
                }
            }
        }

        let direction_snap = gait_direction.is_some_and(|(_, direction_change)| {
            starting_gait
                || single_foot
                || direction_change.abs() >= REVERSAL_ANGLE_DEGREES
                || !self.moving
        });

        if self.quiet_stopped {
            // Stop already confirmed: stay at zero until usable motion returns.
        } else if quiet_holding && !gait_mode {
            // Classic/Responsive hold their last pace state through the quiet
            // interval; Gait uses its stride-trough bridge so a real slow-down
            // can still settle while normal stride gaps stay continuous.
        } else if responsive_mode {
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
                bilateral_amplitude,
                elapsed_seconds,
                single_foot || precision,
                gait_direction,
            );
        } else {
            let amplitude_gain = 0.10 + 0.40 * (params.accuracy as f64).clamp(0.0, 1.0);
            self.amp += gain_at(amplitude_gain) * (magnitude * params.base_scale as f64 - self.amp);
        }

        if usable_motion {
            self.quiet_amp = self.amp;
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
        let cadence_expired = self
            .last_motion
            .is_none_or(|at| now.saturating_duration_since(at) >= self.gait_motion_expiry());
        if gait_mode && !self.moving && cadence_expired {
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
            let reset_speed = gait_direction.is_some_and(|(_, direction_change)| {
                starting_gait || direction_change.abs() >= REVERSAL_ANGLE_DEGREES
            });
            self.update_gait_speed(
                sample,
                params,
                target_speed,
                elapsed_seconds,
                single_foot || precision,
                reset_speed,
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
                if direction_snap {
                    // First motion after a confirmed stop starts in the measured
                    // direction. A strong corroborated reversal also responds
                    // immediately; every other change is filtered so a noisy
                    // stance-edge report cannot reverse steering.
                    self.move_offset = next_direction;
                } else {
                    // Respond faster to measured steering changes; smooth small alternating-shoe
                    // variations. Precision steps also average direction noise briefly.
                    let base_time_constant = DIRECTION_RESPONSE_TAU
                        / (1.0 + 5.0 * (direction_change.abs() / 90.0).min(1.0));
                    let paired_response = if params.paired_steering >= 0.5 {
                        response.time_factor(direction_change, direction_corroborated)
                    } else {
                        1.0
                    };
                    // A weak single-shoe pulse must not receive the fast turn gain
                    // during established gait. Retain deliberate strong/corroborated
                    // turns and all immediate precision/reversal paths.
                    let time_constant = if single_foot || precision {
                        base_time_constant.min(0.06)
                    } else if params.paired_steering >= 0.5
                        && response.corroborated_only
                        && !direction_corroborated
                        && !direction_strong
                    {
                        DIRECTION_RESPONSE_TAU.max(WEAK_UNCORROBORATED_TURN_TAU)
                    } else if params.paired_steering >= 0.5
                        && !direction_corroborated
                        && direction_strong
                    {
                        // A strong deliberate single-shoe turn (tight-space pivot)
                        // earns the same fast steering gain as a corroborated turn.
                        // strong_enough already rejects weak slips, so noise wobble
                        // is not reintroduced.
                        base_time_constant * response.time_factor(direction_change, true)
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

        // Estimate body heading from bilateral gait; still and single-shoe samples
        // pass raw heading. Once alternating contacts establish cadence, keep the
        // estimator running through normal single-support swing and low-amplitude
        // gait instead of resetting every step. Lateral single-shoe steps stay bypassed.
        let gait_cadence = self.calibration_cadence.phase_hz(now);
        let cadence_ready = crate::runtime::movement::heading::valid_cadence(gait_cadence);
        let moving_recent = self
            .last_motion
            .is_some_and(|at| now.saturating_duration_since(at) <= BILATERAL_ACTIVITY_WINDOW);
        // Filter harness sway whenever bilateral alternating cadence is
        // established, including low-amplitude precision and shuffle steps.
        // Lateral single-shoe steps still pass raw heading.
        let sway_cadence = (gait_mode
            && (self.moving || moving_recent)
            && !single_foot
            && sample.fresh_left
            && sample.fresh_right
            && cadence_ready)
            .then_some(gait_cadence);
        let previous_heading = self.heading;
        self.heading = self.heading_sway.update(now, -sensor_heading, sway_cadence);
        let turn_rate = self.update_turn_rate(now, previous_heading, gait_mode, params);
        self.last_turn_rate = turn_rate;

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

        self.classifier_support[0].track(sample.fresh_left, left_grounded, report_gap_seconds, now);
        self.classifier_support[1].track(
            sample.fresh_right,
            right_grounded,
            report_gap_seconds,
            now,
        );
        if self
            .classifier_support
            .iter()
            .any(|shoe| shoe.duty.is_none())
        {
            self.classifier_contact = None;
        }
        if let (Some(left), Some(right)) = (
            self.classifier_support[0].duty,
            self.classifier_support[1].duty,
        ) {
            let contact = left + right;
            self.classifier_contact = Some(match self.classifier_contact {
                Some((at, previous)) => {
                    let dt = now.saturating_duration_since(at).as_secs_f64();
                    if !sample.fresh_left || !sample.fresh_right || dt > REPORT_GAP {
                        (now, previous)
                    } else if dt > 0.0 {
                        let alpha = -(-dt / 0.5).exp_m1();
                        (now, previous + alpha * (contact - previous))
                    } else {
                        (now, contact)
                    }
                }
                None => (now, contact),
            });
        }
        if sample.fresh_left && sample.fresh_right {
            // Contact is a slowly varying gait-state estimate. A missing-report
            // stall must not jump it across the gap to the first recovered
            // sample; hold the previous estimate until normal reports resume.
            if report_gap_seconds <= REPORT_GAP {
                let contact = f64::from(u8::from(left_grounded) + u8::from(right_grounded));
                let alpha = -(-report_gap_seconds / 0.35).exp_m1();
                let old = self.contact_score.unwrap_or(contact);
                self.contact_score = Some(old + alpha * (contact - old));
            } else if self.contact_score.is_none() {
                self.contact_score = Some(f64::from(
                    u8::from(left_grounded) + u8::from(right_grounded),
                ));
            }
        } else {
            self.contact_score = None;
        }
        for (i, motion) in [left_motion, right_motion].into_iter().enumerate() {
            let fresh = [sample.fresh_left, sample.fresh_right][i];
            let contact = [left_grounded, right_grounded][i];
            let vector = [-f64::from(motion.0), f64::from(motion.1)];
            // A stance owns its contact interval, including slow low-amplitude
            // travel. Keep the amplitude pulse path when the shoe is outside
            // contact, so older captures and the simulator remain supported.
            let active = contact || vector[0].hypot(vector[1]) >= 40.0;
            if !fresh || report_gap_seconds > STRIDE_REPORT_GAP {
                self.stride_start[i] = None;
                self.stride_integral[i] = [0.0; 2];
                self.stride_prev[i] = [0.0; 2];
                self.stride_complete[i] = None;
                self.stride_pending_end[i] = None;
            } else if active {
                self.stride_pending_end[i] = None;
                if self.stride_start[i].is_none() {
                    self.stride_start[i] = Some(now);
                    self.stride_integral[i] = [0.0; 2];
                    self.stride_prev[i] = [0.0; 2];
                } else {
                    for axis in 0..2 {
                        self.stride_integral[i][axis] +=
                            0.5 * (self.stride_prev[i][axis] + vector[axis]) * elapsed_seconds;
                    }
                }
                self.stride_prev[i] = vector;
            } else {
                // Debounce optical contact flicker. The stance closes only after
                // a short continuous absence; a long stride keeps its full travel.
                self.stride_prev[i] = [0.0; 2];
                if let Some(start) = self.stride_start[i] {
                    let end = *self.stride_pending_end[i].get_or_insert(now);
                    if now.saturating_duration_since(end) >= STANCE_GAP {
                        let duration = end.saturating_duration_since(start).as_secs_f64();
                        let displacement =
                            self.stride_integral[i][0].hypot(self.stride_integral[i][1]);
                        if (0.08..=2.5).contains(&duration) && displacement > 1.0 {
                            self.stride_complete[i] = Some((end, displacement));
                            let history = &mut self.stride_history[i];
                            history.push_back((end, displacement));
                            while history.len() > 6 {
                                history.pop_front();
                            }
                        }
                        self.stride_start[i] = None;
                        self.stride_pending_end[i] = None;
                        self.stride_integral[i] = [0.0; 2];
                    }
                }
            }
        }
        if !sample.fresh_left || !sample.fresh_right {
            // Never mix completed displacement from opposite sides of a loss.
            self.stride_complete = [None; 2];
        }
        if (!self.moving && !both_stale)
            || (gait_mode
                && gait_direction.is_some_and(|(_, delta)| delta.abs() >= REVERSAL_ANGLE_DEGREES))
        {
            // A completed stride belongs to its direction episode. Neither
            // live nor calibration scoring may reuse it across a reversal.
            // Brief stale shoe reports only end the partial pulse; recent
            // completed steps remain useful after the shoe returns.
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
        self.sprint_sensor_stale = gait_mode && (!sample.fresh_left || !sample.fresh_right);
        self.sprint_reversed = gait_mode
            && gait_direction.is_some_and(|(_, delta)| delta.abs() >= REVERSAL_ANGLE_DEGREES);
        self.sprint_inhibited =
            gait_mode && (self.sprint_sensor_stale || !self.moving || self.sprint_reversed);
        // Sprint onset must not wait for the slow stride-energy and speed
        // filters that stabilise continuous movement. Use a fast-smoothed raw
        // pace estimate for the sprint feature; the asymmetric EMA inside
        // update_sprint removes stride ripple while responding within ~0.1 s.
        let raw_sprint_speed = if gait_mode && params.walk_speed_type < 0.5 {
            // Keep the pace feature continuous through a shared quiet hold;
            // do not feed the stride gap as a fake zero to the pace evidence.
            let pace_amplitude = if quiet_holding {
                self.amp / f64::from(params.base_scale).max(1e-6)
            } else {
                bilateral_amplitude
            };
            pace_amplitude
                * f64::from(params.base_scale)
                * f64::from(params.speed_scale)
                * f64::from(params.speed_multiplier)
        } else {
            self.out_speed
        };
        // Stale sensor reports must not drag the rolling pace evidence down.
        // The classifier's own stale hold bridges the gap, and a median built
        // from fresh frames only still ages out when the user truly slows.
        let sprint_fresh = sample.fresh_left && sample.fresh_right;
        self.update_sprint_pace(now, gait_mode, params, raw_sprint_speed, sprint_fresh);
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
        self.debug_direction_gain = (
            output_direction_offset,
            movement_angle.to_degrees(),
            turn_factor,
        );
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
        reset_speed: bool,
    ) {
        // Scale symmetric smoothing to the actual report interval while preserving nominal 50
        // Hz settings.
        let response = if target_speed > self.speed {
            params.accel_up
        } else {
            params.accel_down
        };
        let stop_confirmed = target_speed == 0.0
            && self.last_motion.is_some_and(|last| {
                sample.time.saturating_duration_since(last) >= self.stop_confirm_duration()
            });
        let time_constant = if precision_step {
            response_tau(response) * 0.25
        } else if stop_confirmed {
            // Confirmed zero motion releases residual speed faster than a
            // normal pace decrease so stopping stays prompt and leaves no
            // lingering joystick travel.
            response_tau(response) * 0.25
        } else {
            response_tau(response)
        };

        if (precision_step && reset_speed) || stop_confirmed {
            // A precision step that starts a new gait episode, and a confirmed
            // zero-motion stop, must respond on the first report instead of
            // ramping through a trough or leaving residual joystick travel.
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

    fn gait_motion_expiry(&self) -> Duration {
        GAIT_MOTION_EXPIRY
    }

    fn stop_confirm_duration(&self) -> Duration {
        if self.quiet_planted {
            QUIET_HOLD_PLANTED
        } else {
            QUIET_HOLD_NORMAL
        }
    }

    fn expire_gait_motion(&mut self) {
        self.contact_alternation = false;
        self.slide.clear();
        self.short.clear();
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
        self.gait_pace_ready = false;
        self.gait_fast_since = None;
        self.gait_low_since = None;
        self.bilateral_hold = None;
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
        // Precision steps get an immediate response when they start a new
        // episode. During continuous low-amplitude gait (fine, shuffle or a
        // low-count shoe), the stride window must still smooth the pulses so
        // a trough between pushes does not cut the output.
        let had_recent_motion = self
            .last_motion
            .is_some_and(|t| now.saturating_duration_since(t) < self.stop_confirm_duration());
        let direct_precision = precision_step && !had_recent_motion;

        if magnitude > 0.0 {
            self.last_motion = Some(now);
        }

        let expired = self
            .last_motion
            .is_none_or(|t| now.saturating_duration_since(t) >= self.gait_motion_expiry())
            || (!sample.fresh_left && !sample.fresh_right);

        let in_trough = input <= 0.0 && self.last_motion.is_some() && !expired;
        let stopped = input <= 0.0
            && self.last_motion.is_some_and(|last| {
                now.saturating_duration_since(last) >= self.stop_confirm_duration()
            });

        if expired
            || stopped
            || (direct_precision && !in_trough)
            || !sample.fresh_left
            || !sample.fresh_right
        {
            self.slide.clear();
            self.short.clear();
        } else if gait_direction.is_some_and(|(_, delta)| delta.abs() >= REVERSAL_ANGLE_DEGREES) {
            self.short.clear();
        }
        if expired {
            self.expire_gait_motion();
        } else if stopped {
            // No shoe has reported usable motion for a confirmed stop window:
            // release gait speed immediately instead of holding old stride energy
            // until the full episode expiry.
            self.amp = 0.0;
            self.energy = 0.0;
            self.gait_peaks.clear();
            self.gait_pace_ready = false;
            self.gait_fast_since = None;
            self.gait_low_since = None;
        } else if in_trough {
            // Hold the completed-stride pace through the dead time between
            // pushes. A confirmed stop releases the windows; feeding zeros
            // into a normal stride gap would collapse the first returning push.
            self.amp = self.quiet_amp;
            self.energy = self.amp * self.amp;
            self.gait_low_since = None;
        } else if direct_precision {
            // Bypass gait-energy smoothing for a precision step that starts a
            // new episode.
            self.amp = input;
            self.energy = input * input;
            self.gait_peaks.clear();
        } else {
            // Follow rising stride peaks quickly while keeping the steady-gait smoothing
            // band; deceleration uses the configured release response.
            let steady_tau = 0.24 - 0.12 * f64::from(params.accuracy).clamp(0.0, 1.0);
            // A sustained higher pace (for example walking into a run) raises
            // the stride peak well above the recent peak envelope. Re-enable
            // the fast attack for that new pace only; ordinary stride ripple
            // and fatigue stay inside the steady smoothing band.
            let peak = self.recent_gait_peak(now);
            if peak > 0.0 && input > peak * GAIT_NEW_PACE_RATIO {
                self.gait_pace_ready = false;
                self.gait_fast_since = Some(now);
            }
            if !self.gait_pace_ready {
                let since = *self.gait_fast_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= GAIT_NEW_PACE_ATTACK {
                    self.gait_pace_ready = true;
                    self.gait_fast_since = None;
                }
            }
            let attack_tau = if !self.gait_pace_ready {
                response_tau(params.accel_up).min(steady_tau)
            } else {
                steady_tau
            };
            self.update_gait_peaks(now, magnitude, input);

            // A sustained drop below the current gait energy means the user
            // actually slowed; a single stride trough does not last. Release
            // quickly after a short confirmation instead of waiting for the
            // old peak to expire from the peak envelope.
            let amp = self.energy.max(0.0).sqrt();
            if input > 0.0 && amp > 0.0 && input < amp * 0.78 {
                let since = *self.gait_low_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= Duration::from_millis(70) {
                    self.gait_pace_ready = false;
                    self.gait_fast_since = None;
                }
            } else {
                self.gait_low_since = None;
            }
            let release = self.gait_peaks.front().is_some_and(|(_, peak)| *peak < amp)
                || (self.gait_low_since.is_some()
                    && now.saturating_duration_since(self.gait_low_since.unwrap())
                        >= Duration::from_millis(70));
            let time_constant = if release {
                response_tau(params.accel_down)
            } else {
                attack_tau
            };

            if let Some((_, direction_change)) = gait_direction
                && direction_change.abs() >= REVERSAL_ANGLE_DEGREES
            {
                // Limit retained gait energy and speed when direction reverses.
                self.energy = self.energy.min(input * input);
                self.gait_peaks.clear();
                self.gait_pace_ready = false;
                self.gait_fast_since = None;
                self.speed = self.speed.min(
                    input * f64::from(params.speed_scale) * f64::from(params.speed_multiplier),
                );
            }
            self.energy +=
                (-(-elapsed_seconds / time_constant).exp_m1()) * (input * input - self.energy);
            self.amp = self.energy.max(0.0).sqrt();
            // Continuous pace comes from the average over one recent stride
            // (or a fallback stride window before cadence is established).
            // This rejects the per-step pulse shape while still following a
            // genuine slow-down within one stride and letting a confirmed
            // stop release promptly.
            let cadence = self.calibration_cadence.phase_hz(now);
            let period = if heading::valid_cadence(cadence) {
                (1.0 / cadence).clamp(0.2, 0.67)
            } else {
                GAIT_TROUGH_WINDOW_SECONDS
            };
            let mean = self.slide.push(now, input, period);
            let short = self.short.push(now, input, period * 2.0);
            let mean = if precision_step || !heading::valid_cadence(cadence) {
                mean
            } else {
                let delta = short - mean;
                let agreement = (1. - delta.abs() / mean.max(1e-6)).max(0.);
                let confidence = agreement.powi(2);
                mean + 0.5 * delta * confidence
            };
            if sample.fresh_left && sample.fresh_right && mean.is_finite() {
                // Smooth a falling stride estimate only in established gait.
                let floor = if !precision_step
                    && self.slide.samples.front().is_some_and(|(at, _)| {
                        now.saturating_duration_since(*at).as_secs_f64() >= period
                    }) {
                    // Only the low end of a stride needs protection. Let
                    // a drop from a run to a walk through without delay.
                    self.quiet_amp.min(TRANSFER_RETENTION_MAX) * (-elapsed_seconds / period).exp()
                } else {
                    0.
                };
                self.amp = mean.max(floor);
                if gait_direction.is_some_and(|(_, delta)| delta.abs() >= REVERSAL_ANGLE_DEGREES) {
                    self.amp = self.amp.min(input);
                }
                self.energy = self.amp * self.amp;
            }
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

    // Steering runs before the amplitude update. An expired maximum must
    // expose the next peak on this report, including during a shoe transfer.
    fn recent_gait_peak(&mut self, now: Instant) -> f64 {
        while self
            .gait_peaks
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) >= GAIT_PEAK_WINDOW)
        {
            self.gait_peaks.pop_front();
        }
        self.gait_peaks.front().map_or(0.0, |(_, peak)| *peak)
    }

    fn update_gait_peaks(&mut self, now: Instant, magnitude: f64, input: f64) {
        // Keep a rolling maximum to distinguish footfall troughs from a sustained pace
        // drop.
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
        self.sprint_fast_low_since = None;
        self.sprint_release_peak = None;
        self.sprint_peak_low_since = None;
        self.sprint_stale_since = None;
    }

    // The threshold is applied before joystick smoothing and clipping. Replay
    // must use this same signal for both fitting and held-out separation.
    pub(crate) fn manual_sprint_speed(&self) -> f64 {
        self.sprint_decision
            .unwrap_or_else(|| self.sprint_speed.map_or(self.out_speed, |(_, speed)| speed))
    }

    #[cfg(test)]
    fn update_sprint(&mut self, now: Instant, gait_mode: bool, params: &Params) {
        let speed = self.manual_sprint_speed();
        self.update_sprint_state(now, gait_mode, params, speed);
    }

    /// Sprint state machine over an already smoothed/robust pace decision.
    /// Kept separate from pace evidence so manual and calibrated paths share
    /// the same engagement, release grace and reversal handling.
    fn update_sprint_state(
        &mut self,
        now: Instant,
        gait_mode: bool,
        params: &Params,
        decision_speed: f64,
    ) {
        let sprint_threshold = params.sprint_threshold as f64;
        if gait_mode {
            if !self.moving
                || self.sprint_reversed
                || (self.sprint_inhibited && !self.sprint_sensor_stale)
            {
                self.clear_sprint();
            } else if self.sprint_inhibited {
                // Only a stale shoe report inhibits here. Keep an already
                // active sprint through a bounded receiver stall; stale
                // evidence can never start a new sprint.
                if self.sprinting {
                    let since = *self.sprint_stale_since.get_or_insert(now);
                    if now.saturating_duration_since(since) > SPRINT_STALE_HOLD {
                        self.clear_sprint();
                    }
                } else {
                    self.clear_sprint();
                }
            } else if self.sprinting {
                self.sprint_stale_since = None;
                let fast = self.sprint_fast_speed.map(|(_, fast)| fast);
                let slow = self.sprint_speed.map(|(_, slow)| slow);
                let below_level = match (fast, slow) {
                    (Some(fast), Some(slow)) => {
                        fast < sprint_threshold * SPRINT_FAST_RELEASE_RATIO
                            && slow < sprint_threshold * SPRINT_FAST_SLOW_CONFIRM_RATIO
                    }
                    _ => false,
                };
                let dropped_from_peak = match (fast, slow, self.sprint_release_peak) {
                    (Some(fast), Some(slow), Some(peak)) => {
                        peak > sprint_threshold * SPRINT_PEAK_DROP_MIN_RATIO
                            && fast < peak * SPRINT_PEAK_DROP_RATIO
                            && slow < peak * SPRINT_PEAK_DROP_SLOW_RATIO
                    }
                    _ => false,
                };
                let level_release = if below_level {
                    let below = *self.sprint_fast_low_since.get_or_insert(now);
                    now.saturating_duration_since(below) >= SPRINT_FAST_RELEASE_GRACE
                } else {
                    self.sprint_fast_low_since = None;
                    false
                };
                let peak_release = if dropped_from_peak {
                    let below = *self.sprint_peak_low_since.get_or_insert(now);
                    now.saturating_duration_since(below) >= SPRINT_PEAK_DROP_GRACE
                } else {
                    self.sprint_peak_low_since = None;
                    false
                };
                if level_release || peak_release {
                    self.clear_sprint();
                } else {
                    if decision_speed < sprint_threshold * SPRINT_HARD_RELEASE_RATIO {
                        self.clear_sprint();
                    } else if decision_speed < sprint_threshold * SPRINT_RELEASE_RATIO {
                        let below = *self.sprint_below_since.get_or_insert(now);
                        if now.saturating_duration_since(below) >= SPRINT_RELEASE_GRACE {
                            self.clear_sprint();
                        }
                    } else {
                        self.sprint_below_since = None;
                    }
                }
            } else if decision_speed >= sprint_threshold {
                let since = *self.sprint_since.get_or_insert(now);
                self.sprint_below_since = None;
                self.sprinting = now.saturating_duration_since(since) >= SPRINT_ENGAGE_TIME;
            } else if self.sprint_since.is_some() {
                // A brief stride trough must not erase progress toward
                // engagement. Use the same grace as an active sprint release.
                let below = *self.sprint_below_since.get_or_insert(now);
                if now.saturating_duration_since(below) >= SPRINT_RELEASE_GRACE {
                    self.sprint_since = None;
                    self.sprint_below_since = None;
                }
            } else {
                self.sprint_below_since = None;
            }
        } else {
            self.sprinting = self.moving && decision_speed >= sprint_threshold;
        }
        if self.sprinting {
            self.last_sprint = Some(now);
            let peak = self.sprint_speed.map_or(decision_speed, |(_, slow)| slow);
            self.sprint_release_peak = Some(self.sprint_release_peak.map_or(peak, |p| p.max(peak)));
        }
    }

    fn update_sprint_pace(
        &mut self,
        now: Instant,
        gait_mode: bool,
        params: &Params,
        raw_speed: f64,
        fresh: bool,
    ) {
        if gait_mode && self.moving {
            if fresh {
                self.sprint_speed = Some(match self.sprint_speed {
                    Some((previous_at, previous)) => {
                        let dt = now.saturating_duration_since(previous_at).as_secs_f64();
                        // Rise quickly into running, but hold evidence through slow
                        // harness load sway and stride troughs. Explicit stops,
                        // reversals and missing reports still clear sprint directly.
                        let tau = if raw_speed > previous { 0.10 } else { 0.30 };
                        let alpha = -(-dt / tau).exp_m1();
                        (now, previous + alpha * (raw_speed - previous))
                    }
                    None => (now, raw_speed),
                });
                // Keep a sorted multiset alongside the FIFO. This avoids
                // re-copying and partitioning a whole stride on every report.
                self.sprint_window.push_back((now, raw_speed));
                let index = self
                    .sprint_values
                    .partition_point(|v| v.total_cmp(&raw_speed).is_lt());
                self.sprint_values.insert(index, raw_speed);
            }
            // Cover one complete stride cycle with the rolling median so a
            // stride-phase amplitude hump cannot cross the classifier threshold.
            // At walking cadence the cap bounds the lag; at running cadence the
            // window tracks the actual stride period.
            let cadence = self.calibration_cadence.hz;
            let window_seconds = if cadence > 0.8 {
                (2.0 / cadence).clamp(0.5, 0.95)
            } else {
                0.55
            };
            while self.sprint_window.front().is_some_and(|(at, _)| {
                now.saturating_duration_since(*at).as_secs_f64() > window_seconds
            }) {
                let (_, expired) = self.sprint_window.pop_front().unwrap();
                let index = self
                    .sprint_values
                    .binary_search_by(|v| v.total_cmp(&expired))
                    .expect("rolling sprint sample");
                self.sprint_values.remove(index);
            }
            let mid = self.sprint_values.len() / 2;
            let median = if self.sprint_values.is_empty() {
                self.sprint_speed.map_or(self.out_speed, |(_, speed)| speed)
            } else if self.sprint_values.len() % 2 == 1 {
                self.sprint_values[mid]
            } else {
                0.5 * (self.sprint_values[mid - 1] + self.sprint_values[mid])
            };
            self.sprint_peak = Some(median);
        } else {
            self.sprint_speed = None;
            self.sprint_window.clear();
            self.sprint_values.clear();
            self.sprint_peak = None;
        }
        // Fast-release evidence: follow genuine deceleration on a short time
        // constant. Rising pace reuses the faster engagement tau.
        if gait_mode && self.moving && fresh {
            self.last_raw_sprint_speed = raw_speed;
            self.sprint_fast_speed = Some(match self.sprint_fast_speed {
                Some((previous_at, previous)) => {
                    let dt = now.saturating_duration_since(previous_at).as_secs_f64();
                    let tau = if raw_speed > previous {
                        0.08
                    } else {
                        SPRINT_FAST_DECAY_TAU
                    };
                    let alpha = -(-dt / tau).exp_m1();
                    (now, previous + alpha * (raw_speed - previous))
                }
                None => (now, raw_speed),
            });
        } else if !gait_mode || !self.moving {
            self.sprint_fast_speed = None;
            self.last_raw_sprint_speed = 0.0;
            self.sprint_fast_low_since = None;
        }
        self.sprint_decision = None;
        if gait_mode
            && self.moving
            && !self.sprint_inhibited
            && fresh
            && params.walk_speed_type < 0.5
            && params.cruise_enabled < 0.5
        {
            // Both slides contribute to a stride. Weight by elapsed time so
            // several receiver reports of one slide do not outvote the other.
            let pace = self.manual_sprint_speed();
            let cadence = self.calibration_cadence.hz;
            let (step, support_gain) = if heading::valid_cadence(cadence) {
                // One supporting shoe plus ~20% overlap is the crossover
                // observed between brisk slides and running. Limit the
                // correction to the single-support to half-overlap range.
                let support = self.contact_score.unwrap_or(1.2).clamp(1.0, 1.5);
                ((1.0 / cadence).clamp(0.2, 0.5), 1.2 / support)
            } else {
                (0.35, 1.)
            };
            let stride = self.sprint_stride.push(now, pace * support_gain, 2. * step);
            // A hard slowdown over the latest step must override older
            // stride evidence. Neither window changes joystick velocity.
            let recent = self.sprint_step.push(now, pace, step);
            // During acceleration, only advance the estimate early when both
            // the fast signal and the step agree on the higher pace. Use the
            // same hard-release margin for both bounds.
            let rising = pace.min(recent) * SPRINT_HARD_RELEASE_RATIO;
            self.sprint_decision = Some(stride.max(rising).min(recent / SPRINT_HARD_RELEASE_RATIO));
        } else {
            self.sprint_stride.clear();
            self.sprint_step.clear();
        }
        let decision_speed = self.manual_sprint_speed();
        self.update_sprint_state(now, gait_mode, params, decision_speed);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod calibrated_tests;

#[test]
fn classifier_distinguishes_slide_gaps_from_stops_and_missing_reports() {
    let start = Instant::now();
    let mut model = Model {
        sprint_inhibited: true,
        last_usable_motion: Some(start),
        ..Model::default()
    };
    let mut s = Sample {
        time: start + Duration::from_millis(180),
        q: [1., 0., 0., 0.],
        left: None,
        right: None,
        gl: false,
        gr: false,
        fresh_left: true,
        fresh_right: true,
    };
    assert!(!model.classifier_sample(&s).fresh);
    s.gl = true;
    let stop = model.classifier_sample(&s);
    assert!(stop.fresh && !stop.moving);
    s.fresh_right = false;
    assert!(!model.classifier_sample(&s).fresh);
    s.fresh_right = true;
    s.gl = false;
    model.sprint_reversed = true;
    assert!(model.classifier_sample(&s).fresh);
    model.sprint_reversed = false;
    s.time = start + MOTION_RESET_GAP + Duration::from_millis(1);
    assert!(model.classifier_sample(&s).fresh);
}
