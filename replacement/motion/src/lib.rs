#![forbid(unsafe_code)]

//! Device-independent motion intent. See README.md for units and integration rules.

use std::time::Duration;

/// Right and forward components, each in normalized intent units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector2 {
    pub right: f64,
    pub forward: f64,
}

impl Vector2 {
    pub const ZERO: Self = Self {
        right: 0.0,
        forward: 0.0,
    };

    pub fn magnitude(self) -> f64 {
        self.right.hypot(self.forward)
    }

    fn scaled(self, factor: f64) -> Self {
        Self {
            right: self.right * factor,
            forward: self.forward * factor,
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            right: self.right + other.right,
            forward: self.forward + other.forward,
        }
    }

    fn limited(self) -> Self {
        let magnitude = self.magnitude();
        if magnitude > 1.0 {
            self.scaled(1.0 / magnitude)
        } else {
            self
        }
    }

    // Positive yaw turns forward toward right.
    fn rotated(self, yaw: f64) -> Self {
        let (sin, cos) = yaw.sin_cos();
        Self {
            right: cos * self.right + sin * self.forward,
            forward: cos * self.forward - sin * self.right,
        }
    }

    fn valid_sample(self) -> bool {
        (-1.0..=1.0).contains(&self.right) && (-1.0..=1.0).contains(&self.forward)
    }
}

/// Quaternion (x, y, z, w) rotating local axes into the tracking frame.
/// The frame uses +Y up, +X right and -Z forward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quaternion {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

impl Quaternion {
    fn yaw(self) -> Option<f64> {
        let components = [self.x, self.y, self.z, self.w];
        if !components.iter().all(|value| value.is_finite()) {
            return None;
        }
        let scale = components.iter().fold(0.0_f64, |max, v| max.max(v.abs()));
        if scale == 0.0 {
            return None;
        }
        // Scaling first avoids overflow/underflow for finite non-unit inputs.
        let [x, y, z, w] = components.map(|v| v / scale);
        let norm = (x * x + y * y + z * z + w * w).sqrt();
        let (x, y, z, w) = (x / norm, y / norm, z / norm, w / norm);
        let right = -2.0 * (x * z + y * w);
        let forward = 1.0 - 2.0 * (x * x + y * y);
        // Forward nearly parallel to vertical has no reliable horizontal yaw.
        if right.hypot(forward) <= 1e-9 {
            return None;
        }
        Some(right.atan2(forward))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timed<T> {
    /// Time since an arbitrary shared monotonic origin.
    pub at: Duration,
    pub value: T,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShoeSample {
    /// Signed desired movement, not raw sensor counts or foot velocity.
    pub intent: Vector2,
    /// Contact state supplied by the upstream adapter.
    pub contact: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    pub left: Option<Timed<ShoeSample>>,
    pub right: Option<Timed<ShoeSample>>,
    pub direction: Option<Timed<Quaternion>>,
    pub headset: Option<Timed<Quaternion>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub deadzone: f64,
    pub gain: f64,
    /// Normalized intent units per second.
    pub acceleration: f64,
    /// Normalized intent units per second.
    pub deceleration: f64,
    pub max_sample_age: Duration,
    pub max_step_interval: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    Deadzone,
    Gain,
    Acceleration,
    Deceleration,
    SampleAge,
    StepInterval,
}

impl Config {
    fn validate(self) -> Result<(), ConfigError> {
        if !(0.0..1.0).contains(&self.deadzone) {
            return Err(ConfigError::Deadzone);
        }
        if !self.gain.is_finite() || self.gain < 0.0 {
            return Err(ConfigError::Gain);
        }
        if !self.acceleration.is_finite() || self.acceleration <= 0.0 {
            return Err(ConfigError::Acceleration);
        }
        if !self.deceleration.is_finite() || self.deceleration <= 0.0 {
            return Err(ConfigError::Deceleration);
        }
        if self.max_sample_age.is_zero() {
            return Err(ConfigError::SampleAge);
        }
        if self.max_step_interval.is_zero() {
            return Err(ConfigError::StepInterval);
        }
        Ok(())
    }
}

/// How a nonzero, deadzone-adjusted input magnitude becomes movement intent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PaceMode {
    Proportional,
    /// A configured normalized walking magnitude before gain and saturation.
    Fixed {
        walking_intent: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SprintConfig {
    /// Deadzone-adjusted input magnitude in (0, 1], before gain.
    pub threshold: f64,
    /// Minimum normalized sprint magnitude in (0, 1], before gain.
    pub intent: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CruiseConfig {
    /// Minimum deadzone-adjusted input magnitude in (0, 1], before gain.
    pub engage_threshold: f64,
    pub engagement_duration: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaceConfig {
    pub mode: PaceMode,
    pub sprint: Option<SprintConfig>,
    pub cruise: Option<CruiseConfig>,
}

impl PaceConfig {
    /// The original motion mapping, with no sprint or cruise behavior.
    pub const PROPORTIONAL: Self = Self {
        mode: PaceMode::Proportional,
        sprint: None,
        cruise: None,
    };

    fn validate(self) -> Result<(), PaceConfigError> {
        fn positive_unit(value: f64) -> bool {
            value > 0.0 && value <= 1.0
        }
        if let PaceMode::Fixed { walking_intent } = self.mode {
            if !positive_unit(walking_intent) {
                return Err(PaceConfigError::WalkingIntent);
            }
        }
        if let Some(sprint) = self.sprint {
            if !positive_unit(sprint.threshold) {
                return Err(PaceConfigError::SprintThreshold);
            }
            if !positive_unit(sprint.intent) {
                return Err(PaceConfigError::SprintIntent);
            }
        }
        if let Some(cruise) = self.cruise {
            if !positive_unit(cruise.engage_threshold) {
                return Err(PaceConfigError::CruiseThreshold);
            }
            if cruise.engagement_duration.is_zero() {
                return Err(PaceConfigError::CruiseDuration);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaceConfigError {
    WalkingIntent,
    SprintThreshold,
    SprintIntent,
    CruiseThreshold,
    CruiseDuration,
    CruiseUnavailable,
}

/// Cruise is deliberately one-shot: stopping or losing valid input disarms it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CruiseState {
    Disabled,
    Armed,
    Qualifying {
        since: Duration,
    },
    /// Held normalized magnitude after gain and saturation.
    Engaged {
        intent: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    Missing,
    FutureSample,
    Stale,
    NonMonotonicClock,
    NonMonotonicSample,
    ChangedSample,
    InvalidShoe,
    InvalidOrientation,
    Uncalibrated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Neutral(InputError),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Output {
    /// In tracking-frame horizontal axes (+X, -Z).
    pub world: Vector2,
    /// In the current headset's horizontal right/forward axes.
    pub headset: Vector2,
    /// Observed alternating contact events per minute; not physical speed.
    pub cadence: Option<f64>,
    pub status: Status,
}

impl Output {
    fn neutral(error: InputError) -> Self {
        Self {
            world: Vector2::ZERO,
            headset: Vector2::ZERO,
            cadence: None,
            status: Status::Neutral(error),
        }
    }
}

#[derive(Clone, Copy)]
struct Snapshot {
    left: Timed<ShoeSample>,
    right: Timed<ShoeSample>,
    direction: Timed<Quaternion>,
    headset: Timed<Quaternion>,
}

impl Snapshot {
    fn oldest(self) -> Duration {
        self.left
            .at
            .min(self.right.at)
            .min(self.direction.at)
            .min(self.headset.at)
    }
}

fn checked_sample<T: Copy + PartialEq>(
    sample: Option<Timed<T>>,
    previous: Option<Timed<T>>,
    now: Duration,
    max_age: Duration,
) -> Result<Timed<T>, InputError> {
    let sample = sample.ok_or(InputError::Missing)?;
    let age = now.checked_sub(sample.at).ok_or(InputError::FutureSample)?;
    if age > max_age {
        return Err(InputError::Stale);
    }
    if let Some(previous) = previous {
        if sample.at < previous.at {
            return Err(InputError::NonMonotonicSample);
        }
        if sample.at == previous.at && sample != previous {
            return Err(InputError::ChangedSample);
        }
    }
    Ok(sample)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Foot {
    Left,
    Right,
}

#[derive(Default)]
struct Cadence {
    last: Option<(Duration, Foot)>,
    estimate: Option<f64>,
}

impl Cadence {
    fn observe(&mut self, old: Snapshot, new: Snapshot, now: Duration, timeout: Duration) {
        let left = (!old.left.value.contact && new.left.value.contact)
            .then_some((new.left.at, Foot::Left));
        let right = (!old.right.value.contact && new.right.value.contact)
            .then_some((new.right.at, Foot::Right));
        match (left, right) {
            (Some(a), Some(b)) if a.0 == b.0 => *self = Self::default(),
            (Some(a), Some(b)) => {
                let (first, second) = if a.0 < b.0 { (a, b) } else { (b, a) };
                self.contact(first, timeout);
                self.contact(second, timeout);
            }
            (Some(event), None) | (None, Some(event)) => self.contact(event, timeout),
            (None, None) => {}
        }
        if self.last.is_some_and(|(at, _)| now - at > timeout) {
            *self = Self::default();
        }
    }

    fn contact(&mut self, event: (Duration, Foot), timeout: Duration) {
        self.estimate = match self.last {
            Some((at, foot)) if event.0 > at && event.1 != foot && event.0 - at <= timeout => {
                Some(60.0 / (event.0 - at).as_secs_f64())
            }
            _ => None,
        };
        if self.last.is_some_and(|(at, _)| event.0 <= at) {
            // Late or ambiguous cross-foot ordering cannot establish an interval.
            *self = Self::default();
        } else {
            self.last = Some(event);
        }
    }
}

pub struct Motion {
    config: Config,
    pace: PaceConfig,
    cruise: CruiseState,
    last_tick: Option<Duration>,
    last_samples: Option<Snapshot>,
    last_direction: Option<Timed<Quaternion>>,
    last_headset: Option<Timed<Quaternion>>,
    calibration: Option<f64>,
    world: Vector2,
    active: bool,
    cadence: Cadence,
}

impl Motion {
    pub fn new(config: Config) -> Result<Self, ConfigError> {
        config.validate()?;
        Ok(Self {
            config,
            pace: PaceConfig::PROPORTIONAL,
            cruise: CruiseState::Disabled,
            last_tick: None,
            last_samples: None,
            last_direction: None,
            last_headset: None,
            calibration: None,
            world: Vector2::ZERO,
            active: false,
            cadence: Cadence::default(),
        })
    }

    pub fn pace(&self) -> PaceConfig {
        self.pace
    }

    /// Replace the optional pace mapping. A successful change clears motion
    /// and disarms cruise; rejected configuration leaves the state unchanged.
    pub fn set_pace(&mut self, pace: PaceConfig) -> Result<(), PaceConfigError> {
        pace.validate()?;
        self.pace = pace;
        self.clear_motion();
        Ok(())
    }

    pub fn cruise_state(&self) -> CruiseState {
        self.cruise
    }

    /// Explicitly arm a configured cruise. Repeated enables do not restart it.
    pub fn enable_cruise(&mut self) -> Result<(), PaceConfigError> {
        if self.pace.cruise.is_none() {
            return Err(PaceConfigError::CruiseUnavailable);
        }
        if self.cruise == CruiseState::Disabled {
            self.cruise = CruiseState::Armed;
        }
        Ok(())
    }

    /// Release the held pace; subsequent valid updates use the live mapping.
    pub fn cancel_cruise(&mut self) {
        self.cruise = CruiseState::Disabled;
    }

    /// Clear motion and cruise immediately. The next valid update starts at
    /// zero; the caller must separately inhibit output if a persistent stop
    /// is required, and send neutral to the downstream consumer now.
    pub fn stop(&mut self) {
        self.clear_motion();
    }

    /// Align body direction to current headset yaw. The caller must face
    /// straight ahead relative to the body sensor during this operation.
    /// A failed attempt leaves motion uncalibrated.
    pub fn calibrate(
        &mut self,
        now: Duration,
        direction: Timed<Quaternion>,
        headset: Timed<Quaternion>,
    ) -> Result<(), InputError> {
        self.calibration = None;
        self.clear_motion();
        self.advance_clock(now)?;
        let (direction, headset, body_yaw, head_yaw) =
            self.orientations(now, Some(direction), Some(headset))?;
        self.last_direction = Some(direction);
        self.last_headset = Some(headset);
        self.calibration = Some(head_yaw - body_yaw);
        Ok(())
    }

    /// Evaluate a complete input snapshot at the caller's monotonic time.
    /// Invalid data clears motion immediately; the next valid tick starts at zero.
    pub fn update(&mut self, now: Duration, input: Input) -> Output {
        match self.evaluate(now, input) {
            Ok(output) => output,
            Err(error) => {
                self.clear_motion();
                Output::neutral(error)
            }
        }
    }

    fn advance_clock(&mut self, now: Duration) -> Result<Duration, InputError> {
        let elapsed = match self.last_tick {
            Some(last) => now.checked_sub(last).ok_or(InputError::NonMonotonicClock)?,
            None => Duration::ZERO,
        };
        self.last_tick = Some(now);
        Ok(elapsed)
    }

    fn orientations(
        &self,
        now: Duration,
        direction: Option<Timed<Quaternion>>,
        headset: Option<Timed<Quaternion>>,
    ) -> Result<(Timed<Quaternion>, Timed<Quaternion>, f64, f64), InputError> {
        let direction = checked_sample(
            direction,
            self.last_direction,
            now,
            self.config.max_sample_age,
        )?;
        let headset = checked_sample(headset, self.last_headset, now, self.config.max_sample_age)?;
        let body_yaw = direction
            .value
            .yaw()
            .ok_or(InputError::InvalidOrientation)?;
        let head_yaw = headset.value.yaw().ok_or(InputError::InvalidOrientation)?;
        Ok((direction, headset, body_yaw, head_yaw))
    }

    fn evaluate(&mut self, now: Duration, input: Input) -> Result<Output, InputError> {
        let elapsed = self.advance_clock(now)?;
        let calibration = self.calibration.ok_or(InputError::Uncalibrated)?;
        let previous = self.last_samples;
        let left = checked_sample(
            input.left,
            previous.map(|s| s.left),
            now,
            self.config.max_sample_age,
        )?;
        let right = checked_sample(
            input.right,
            previous.map(|s| s.right),
            now,
            self.config.max_sample_age,
        )?;
        if !left.value.intent.valid_sample() || !right.value.intent.valid_sample() {
            return Err(InputError::InvalidShoe);
        }
        let (direction, headset, body_yaw, head_yaw) =
            self.orientations(now, input.direction, input.headset)?;
        let snapshot = Snapshot {
            left,
            right,
            direction,
            headset,
        };

        // Do not interpolate through an interval where continuity cannot be established.
        if previous.is_some_and(|old| now - old.oldest() > self.config.max_sample_age) {
            self.clear_motion();
        }
        if self.active {
            if let Some(old) = previous {
                self.cadence
                    .observe(old, snapshot, now, self.config.max_step_interval);
            }
        }
        let target = self
            .target(now, left.value.intent, right.value.intent)
            .rotated(body_yaw + calibration);
        if self.active {
            self.world = self.approach(target, elapsed);
        }
        self.last_samples = Some(snapshot);
        self.last_direction = Some(direction);
        self.last_headset = Some(headset);
        self.active = true;
        Ok(Output {
            world: self.world,
            headset: self.world.rotated(-head_yaw).limited(),
            cadence: self.cadence.estimate,
            status: Status::Active,
        })
    }

    fn target(&mut self, now: Duration, left: Vector2, right: Vector2) -> Vector2 {
        let mean = left.plus(right).scaled(0.5);
        let magnitude = mean.magnitude();
        if magnitude <= self.config.deadzone {
            self.cancel_cruise();
            return Vector2::ZERO;
        }
        let usable = (magnitude.min(1.0) - self.config.deadzone) / (1.0 - self.config.deadzone);
        let mapped = match self.pace.mode {
            PaceMode::Proportional => usable,
            PaceMode::Fixed { walking_intent } => walking_intent,
        };
        let mapped = match self.pace.sprint {
            Some(sprint) if usable >= sprint.threshold => mapped.max(sprint.intent),
            _ => mapped,
        };
        let live = (mapped * self.config.gain).min(1.0);
        let output = self.cruise_target(now, usable, live);
        Vector2 {
            right: mean.right / magnitude,
            forward: mean.forward / magnitude,
        }
        .scaled(output)
        .limited()
    }

    fn cruise_target(&mut self, now: Duration, usable: f64, live: f64) -> f64 {
        if live == 0.0 {
            self.cancel_cruise();
            return 0.0;
        }
        let Some(config) = self.pace.cruise else {
            return live;
        };
        self.cruise = match self.cruise {
            CruiseState::Disabled => CruiseState::Disabled,
            engaged @ CruiseState::Engaged { .. } => engaged,
            _ if usable < config.engage_threshold => CruiseState::Armed,
            CruiseState::Armed => CruiseState::Qualifying { since: now },
            CruiseState::Qualifying { since } if now - since >= config.engagement_duration => {
                CruiseState::Engaged { intent: live }
            }
            qualifying => qualifying,
        };
        match self.cruise {
            CruiseState::Engaged { intent } => intent,
            _ => live,
        }
    }

    fn approach(&self, target: Vector2, elapsed: Duration) -> Vector2 {
        let delta = target.plus(self.world.scaled(-1.0));
        let distance = delta.magnitude();
        if distance == 0.0 {
            return target.limited();
        }
        // Along the straight path to the target, speed decreases until the
        // point nearest the origin, then increases. Split the elapsed time
        // there so a reversal uses both rates even within a single tick.
        let direction = Vector2 {
            right: delta.right / distance,
            forward: delta.forward / distance,
        };
        let projection =
            self.world.right * direction.right + self.world.forward * direction.forward;
        let braking_distance = (-projection).clamp(0.0, distance);
        let braking_time = braking_distance / self.config.deceleration;
        let seconds = elapsed.as_secs_f64();
        let step = if seconds <= braking_time {
            self.config.deceleration * seconds
        } else {
            braking_distance + self.config.acceleration * (seconds - braking_time)
        };
        if distance <= step {
            target.limited()
        } else {
            self.world.plus(delta.scaled(step / distance)).limited()
        }
    }

    fn clear_motion(&mut self) {
        self.world = Vector2::ZERO;
        self.active = false;
        self.cadence = Cadence::default();
        self.cancel_cruise();
    }
}
