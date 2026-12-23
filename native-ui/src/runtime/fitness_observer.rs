//! Independent C2 optical fitness tracking. The per-report ground hysteresis
//! is established by static inspection of the C2-family native driver.
//! The additional native output-stage filtering and physical parity are not
//! established. Movement and step counts remain explicitly local estimates.
use crate::fitness_journal::FitnessSink;
use crate::sensors::{OpticalReading, Role};
use crate::session::protocol::{ABI_VERSION, DeviceIdentity, HardwareIdentity, TelemetryFrame};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const OPTICAL_SCALE: f64 = 59055.1171875;
const STATIC_DISPLACEMENT: f64 = 1e-5;
const STEP_SPEED_PROXY: f64 = 0.015;

#[derive(Clone, Debug, Default, Serialize)]
pub struct FitnessTelemetry {
    #[serde(skip)]
    pub identity: Option<DeviceIdentity>,
    pub fitness_supported: bool,
    pub fitness_ready: bool,
    pub fitness_grounded: [bool; 2],
    pub fitness_static: [bool; 2],
    pub fitness_candidate_transitions: [u64; 2],
    pub fitness_active_ms: u64,
    pub fitness_generation: u64,
    #[serde(rename = "fitness_epoch")]
    pub fitness_reader_epoch_ms: u64,
    pub fitness_sample_epoch_ms: u64,
}

#[derive(Default)]
struct Shoe {
    last: Option<Instant>,
    score: i8,
    grounded: bool,
    stationary: bool,
    armed: bool,
    speed: f64,
}

impl Shoe {
    fn fresh(&self, at: Instant, freshness: Duration) -> bool {
        self.last.is_some_and(|last| {
            at.checked_duration_since(last)
                .is_some_and(|d| d <= freshness)
        })
    }

    fn observe(
        &mut self,
        reading: Option<OpticalReading>,
        at: Instant,
        freshness: Duration,
        optical_quality_supported: bool,
    ) -> bool {
        if !self.fresh(at, freshness) {
            *self = Self::default();
        }
        let Some(reading) = reading else {
            *self = Self::default();
            return false;
        };
        let elapsed = self
            .last
            .map(|last| at.duration_since(last).as_secs_f64().max(0.004));
        self.last = Some(at);
        let good = crate::sensors::optical_admitted(Some(reading), optical_quality_supported);
        self.score = (self.score + if good { -1 } else { 1 }).clamp(-5, 6);
        let previous_ground = self.grounded;
        self.grounded = self.score < 0;
        let displacement = f64::from(reading.displacement.0)
            .hypot(f64::from(reading.displacement.1))
            / OPTICAL_SCALE;
        self.stationary = displacement < STATIC_DISPLACEMENT;
        self.speed = if self.grounded && good && !self.stationary {
            elapsed.map_or(0.0, |dt| displacement / dt)
        } else {
            0.0
        };
        if !self.grounded && self.stationary {
            self.armed = true;
        }
        let landing = self.grounded && !previous_ground && self.armed;
        if self.grounded {
            self.armed = false;
        }
        landing
    }
}

pub(super) struct Observation {
    pub at: Instant,
    pub body_ready: bool,
    pub shoe_freshness: [Duration; 2],
    pub charges: [Option<bool>; 2],
    pub heading: Option<f64>,
}

#[derive(Clone, Copy)]
struct Point {
    epoch_ms: u64,
    counts: [u32; 2],
    monotonic_ns: u64,
    heading: Option<f64>,
    ground: u32,
    ready: bool,
    moving: bool,
    freshness: Duration,
}

/// Local observation capability, not cryptographic device attestation.
#[derive(Debug)]
pub struct VerifiedHidFrame {
    telemetry: TelemetryFrame,
    identity: Arc<HardwareIdentity>,
    start_ms: u64,
    end_ms: u64,
    active_ms: u64,
}
impl VerifiedHidFrame {
    pub fn telemetry(&self) -> &TelemetryFrame {
        &self.telemetry
    }
    pub fn identity(&self) -> &HardwareIdentity {
        &self.identity
    }
    pub fn interval(&self) -> (u64, u64, u64, u64) {
        (
            self.start_ms,
            self.end_ms,
            u64::from(self.telemetry.left_step_delta) + u64::from(self.telemetry.right_step_delta),
            self.active_ms,
        )
    }
    #[cfg(test)]
    pub fn with_fixture_identity(mut self, identity: HardwareIdentity) -> Self {
        self.identity = Arc::new(identity);
        self
    }
    #[cfg(test)]
    pub fn fixture(start_ms: u64, end_ms: u64, count: u32, active_ms: u64) -> Self {
        Self {
            telemetry: TelemetryFrame {
                struct_size: std::mem::size_of::<TelemetryFrame>() as u32,
                abi_version: ABI_VERSION,
                monotonic_ns: start_ms * 1_000_000,
                left_step_delta: count,
                right_step_delta: 0,
                gait_state: 0,
                heading_degrees: 0.0,
                ground_contact_flags: 0,
                known_fields: 0,
            },
            identity: Arc::new(
                DeviceIdentity::from_receiver(0x2f37, "test-only")
                    .snapshot()
                    .unwrap(),
            ),
            start_ms,
            end_ms,
            active_ms,
        }
    }
}
struct ReceiverSession {
    shoes: [Shoe; 2],
    history: VecDeque<bool>,
    point: Option<Point>,
    identity: DeviceIdentity,
    hardware_identity: Option<Arc<HardwareIdentity>>,
    optical_quality_supported: bool,
    stopped: bool,
}

pub(super) struct FitnessObserver {
    session: Option<ReceiverSession>,
    telemetry: FitnessTelemetry,
    clock_start: Instant,
}

impl Default for FitnessObserver {
    fn default() -> Self {
        let clock_start = Instant::now();
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .unwrap_or(0);
        Self {
            session: None,
            telemetry: FitnessTelemetry {
                fitness_reader_epoch_ms: epoch,
                ..Default::default()
            },
            clock_start,
        }
    }
}

impl FitnessObserver {
    /// Start a new receiver session and replace any previous tracking state.
    pub(super) fn begin_receiver(&mut self, pid: u16, serial: &str) {
        let fitness_supported = matches!(pid, 0x2f37 | 0x3f37 | 0x3f12);
        let optical_quality_supported = pid == 0x2f37;
        self.reset_observations();
        self.telemetry.fitness_supported = fitness_supported;
        self.session = fitness_supported.then(|| {
            let identity = DeviceIdentity::from_receiver(pid, serial);
            let hardware_identity = match identity.snapshot() {
                Ok(snapshot) => Some(Arc::new(snapshot)),
                Err(error) => {
                    eprintln!("Hardware identity unavailable: {error}");
                    None
                }
            };
            ReceiverSession {
                shoes: Default::default(),
                history: VecDeque::with_capacity(15),
                point: None,
                identity,
                hardware_identity,
                optical_quality_supported,
                stopped: false,
            }
        });
    }

    pub(super) fn end_receiver(&mut self, sink: Option<&FitnessSink>) {
        self.finish(sink);
        self.telemetry.fitness_supported = false;
        self.session = None;
    }

    pub(super) fn optical_quality_supported(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.optical_quality_supported)
    }

    fn reset_observations(&mut self) {
        if let Some(session) = &mut self.session {
            session.shoes = Default::default();
            session.history.clear();
            if let Some(point) = &mut session.point {
                point.ready = false;
                point.moving = false;
            }
        }
        self.telemetry.fitness_ready = false;
        self.telemetry.fitness_grounded = [false; 2];
        self.telemetry.fitness_static = [false; 2];
        self.telemetry.fitness_generation = self.telemetry.fitness_generation.saturating_add(1);
    }

    pub(super) fn telemetry(&self) -> FitnessTelemetry {
        let mut result = self.telemetry.clone();
        result.identity = self.session.as_ref().map(|session| session.identity);
        result
    }

    // The producer clock is monotonic, anchored to wall time at reader start.
    // No elapsed time is manufactured across a stale/missing observation.
    fn stop_session(session: &mut ReceiverSession, sink: Option<&FitnessSink>, message: &str) {
        session.stopped = true;
        session.point = None;
        if let Some(sink) = sink {
            sink.fail(message);
        }
    }

    pub(super) fn observe(
        &mut self,
        foot: Option<(Role, Option<OpticalReading>)>,
        observation: Observation,
        sink: Option<&FitnessSink>,
    ) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.stopped {
            return;
        }
        let at = observation.at;
        let Some(elapsed) = at.checked_duration_since(self.clock_start) else {
            Self::stop_session(session, sink, "Retrograde observer clock");
            return;
        };
        let Ok(monotonic_ns) = u64::try_from(elapsed.as_nanos()) else {
            Self::stop_session(session, sink, "Observer clock overflow");
            return;
        };
        if self.telemetry.fitness_reader_epoch_ms == 0 {
            return;
        }
        let epoch_ms = self.telemetry.fitness_reader_epoch_ms.saturating_add(
            u64::try_from(at.saturating_duration_since(self.clock_start).as_millis())
                .unwrap_or(u64::MAX),
        );
        let mut landing = None;
        if let Some((role, reading)) = foot {
            let index = match role {
                Role::Left => 0,
                Role::Right => 1,
                Role::Direction => return,
            };
            if session.shoes[index].observe(
                reading,
                at,
                observation.shoe_freshness[index],
                session.optical_quality_supported,
            ) {
                landing = Some(index);
            }
        }
        for (shoe, freshness) in session.shoes.iter_mut().zip(observation.shoe_freshness) {
            if !shoe.fresh(at, freshness) {
                *shoe = Shoe::default();
            }
        }
        let ready = observation.body_ready
            && observation.charges == [Some(false); 2]
            && session.shoes.iter().all(|shoe| shoe.last.is_some());
        let speed = session
            .shoes
            .iter()
            .map(|shoe| shoe.speed)
            .fold(0.0_f64, f64::max);
        // This is an optical motion proxy, not the official processed moveSpeed.
        let moving = ready && speed > 0.0;
        if ready {
            if foot.is_some() {
                if session.history.len() == 15 {
                    session.history.pop_front();
                }
                session.history.push_back(speed > STEP_SPEED_PROXY);
            }
        } else {
            session.history.clear();
            if observation.charges.contains(&Some(true)) {
                session.shoes = Default::default();
            }
        }
        let accepted = landing
            .filter(|_| ready && (speed > STEP_SPEED_PROXY || session.history.iter().any(|&v| v)));
        if let Some(index) = accepted {
            self.telemetry.fitness_candidate_transitions[index] =
                self.telemetry.fitness_candidate_transitions[index].saturating_add(1);
        }
        self.telemetry.fitness_ready = ready;
        self.telemetry.fitness_sample_epoch_ms = epoch_ms;
        self.telemetry.fitness_grounded = std::array::from_fn(|i| session.shoes[i].grounded);
        self.telemetry.fitness_static = std::array::from_fn(|i| session.shoes[i].stationary);
        let next = Point {
            epoch_ms,
            counts: std::array::from_fn(|i| u32::from(accepted == Some(i))),
            monotonic_ns,
            heading: observation.heading,
            ground: u32::from(session.shoes[0].grounded)
                | (u32::from(session.shoes[1].grounded) << 1),
            ready,
            moving,
            freshness: observation
                .shoe_freshness
                .into_iter()
                .min()
                .unwrap_or_default(),
        };
        session.identity.connections(
            u32::from(session.shoes[0].last.is_some())
                | (u32::from(session.shoes[1].last.is_some()) << 1)
                | (u32::from(observation.body_ready) << 2),
        );
        self.advance(next, sink);
    }

    fn advance(&mut self, mut next: Point, sink: Option<&FitnessSink>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.stopped {
            return;
        }
        let mut emit = None;
        if let Some(previous) = session.point.take() {
            if previous.epoch_ms == next.epoch_ms {
                for i in 0..2 {
                    let Some(count) = next.counts[i].checked_add(previous.counts[i]) else {
                        Self::stop_session(session, sink, "Observer step overflow");
                        return;
                    };
                    next.counts[i] = count;
                }
            } else if next.epoch_ms > previous.epoch_ms {
                let gap = next.epoch_ms - previous.epoch_ms;
                let active = if previous.ready
                    && next.ready
                    && previous.moving
                    && next.moving
                    && Duration::from_millis(gap) <= previous.freshness.min(next.freshness)
                {
                    gap
                } else {
                    0
                };
                emit = Some((previous, active));
            } else {
                Self::stop_session(
                    session,
                    sink,
                    "Fitness timestamps moved backwards; tracking stopped.",
                );
                return;
            }
        }
        session.point = Some(next);
        if let Some((previous, active)) = emit {
            self.emit(previous, active, sink);
        }
    }

    fn emit(&mut self, point: Point, active_ms: u64, sink: Option<&FitnessSink>) {
        if point.counts == [0; 2] && active_ms == 0 {
            return;
        }
        self.telemetry.fitness_active_ms =
            self.telemetry.fitness_active_ms.saturating_add(active_ms);
        if let Some(sink) = sink {
            let Some(identity) = self
                .session
                .as_ref()
                .and_then(|session| session.hardware_identity.as_ref())
            else {
                sink.fail("Fitness observation has no verified USB identity");
                return;
            };
            sink.push(VerifiedHidFrame {
                identity: Arc::clone(identity),
                telemetry: TelemetryFrame {
                    struct_size: std::mem::size_of::<TelemetryFrame>() as u32,
                    abi_version: ABI_VERSION,
                    monotonic_ns: point.monotonic_ns,
                    left_step_delta: point.counts[0],
                    right_step_delta: point.counts[1],
                    gait_state: 0, // Hardware walking/running classification is not established.
                    heading_degrees: point.heading.unwrap_or_default() as f32,
                    ground_contact_flags: if point.ready { point.ground } else { 0 },
                    known_fields: u32::from(point.heading.is_some())
                        | (u32::from(point.ready) << 1),
                },
                start_ms: point.epoch_ms,
                end_ms: point.epoch_ms.saturating_add(active_ms.max(1)),
                active_ms,
            });
        }
    }

    pub(super) fn finish(&mut self, sink: Option<&FitnessSink>) {
        let point = self.session.as_mut().and_then(|session| {
            let point = session.point.take();
            if session.stopped { None } else { point }
        });
        if let Some(point) = point {
            self.emit(point, 0, sink);
        }
        if let Some(sink) = sink {
            sink.finish();
        }
        self.reset_observations();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    const FRESH: Duration = Duration::from_millis(50);

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn shoe_hysteresis_matches_model_invariants(
            events in prop::collection::vec(
                (any::<bool>(), -200i16..200, -200i16..200, 0u64..80),
                1..32,
            ),
        ) {
            let mut shoe = Shoe::default();
            let mut at = Instant::now();
            for (good, x, y, step_ms) in events {
                at += Duration::from_millis(step_ms);
                let was_fresh = shoe.fresh(at, FRESH);
                let was_grounded = was_fresh && shoe.grounded;
                let was_armed = was_fresh && shoe.armed;
                let reading = OpticalReading {
                    displacement: (x, y),
                    metadata: if good { 0x1234 } else { 0x4e20 },
                    quality: 40,
                };
                let landing = shoe.observe(Some(reading), at, FRESH, true);
                prop_assert_eq!(shoe.grounded, shoe.score < 0);
                prop_assert!(shoe.score >= -5 && shoe.score <= 6);
                if landing {
                    prop_assert!(shoe.grounded && !was_grounded && was_armed);
                }
                if shoe.grounded {
                    prop_assert!(!shoe.armed);
                }
            }
        }

        #[test]
        fn active_time_matches_continuous_gap_rule(
            steps in prop::collection::vec(
                (1u64..10, any::<bool>(), any::<bool>(), 0u64..15),
                1..16,
            ),
        ) {
            let mut observer = FitnessObserver::default();
            observer.begin_receiver(0x2f37, "test-only");
            let mut epoch = 1000u64;
            let mut previous: Option<(bool, bool, Duration)> = None;
            let mut expected_active = 0u64;
            for (gap, ready, moving, fresh_ms) in steps {
                let freshness = Duration::from_millis(fresh_ms);
                if let Some((previous_ready, previous_moving, previous_freshness)) = previous
                    && previous_ready
                    && ready
                    && previous_moving
                    && moving
                    && Duration::from_millis(gap) <= previous_freshness.min(freshness)
                {
                    expected_active += gap;
                }
                epoch += gap;
                observer.advance(
                    Point {
                        epoch_ms: epoch,
                        counts: [0; 2],
                        monotonic_ns: epoch * 1_000_000,
                        heading: None,
                        ground: 0,
                        ready,
                        moving,
                        freshness,
                    },
                    None,
                );
                prop_assert_eq!(observer.telemetry.fitness_active_ms, expected_active);
                previous = Some((ready, moving, freshness));
            }
        }
    }

    fn reading(good: bool, displacement: (i16, i16)) -> OpticalReading {
        OpticalReading {
            displacement,
            metadata: if good { 0x1234 } else { 0x4e20 },
            quality: 40,
        }
    }

    #[test]
    fn native_surface_hysteresis_and_metadata_endian() {
        let mut shoe = Shoe::default();
        let t = Instant::now();
        for i in 0..10 {
            assert!(!shoe.observe(
                Some(reading(false, (0, 0))),
                t + Duration::from_millis(i * 10),
                FRESH,
                true
            ));
        }
        assert_eq!(shoe.score, 6);
        for i in 10..16 {
            assert!(!shoe.observe(
                Some(reading(true, (100, 0))),
                t + Duration::from_millis(i * 10),
                FRESH,
                true
            ));
        }
        assert_eq!(shoe.score, 0);
        assert!(shoe.observe(
            Some(reading(true, (100, 0))),
            t + Duration::from_millis(160),
            FRESH,
            true
        ));
        assert!(shoe.grounded);
        for i in 17..30 {
            assert!(!shoe.observe(
                Some(reading(true, (100, 0))),
                t + Duration::from_millis(i * 10),
                FRESH,
                true
            ));
        }
        assert_eq!(shoe.score, -5);
        let low_quality = OpticalReading {
            metadata: 0x204e,
            quality: 24,
            displacement: (0, 0),
        };
        for i in 30..35 {
            shoe.observe(
                Some(low_quality),
                t + Duration::from_millis(i * 10),
                FRESH,
                true,
            );
        }
        assert_eq!(shoe.score, 0);
        assert!(!shoe.grounded);
        let little_endian = OpticalReading {
            metadata: 0x204e,
            quality: 25,
            displacement: (0, 0),
        };
        assert!(shoe.observe(
            Some(little_endian),
            t + Duration::from_millis(350),
            FRESH,
            true
        ));
        assert!(shoe.stationary);
    }

    #[test]
    fn optical_quality_gate_follows_receiver_capability() {
        let t = Instant::now();
        let low_quality = OpticalReading {
            metadata: 0,
            quality: crate::sensors::OPTICAL_MIN_QUALITY - 1,
            displacement: (0, 0),
        };
        let mut gated = Shoe::default();
        gated.observe(Some(low_quality), t, FRESH, true);
        assert!(!gated.grounded);

        let mut legacy = Shoe::default();
        legacy.observe(Some(low_quality), t, FRESH, false);
        assert!(legacy.grounded);
    }

    #[test]
    fn no_first_or_reacquired_contact_and_no_stale_time() {
        let mut shoe = Shoe::default();
        let t = Instant::now();
        assert!(!shoe.observe(Some(reading(true, (100, 0))), t, FRESH, true));
        shoe.observe(
            Some(reading(false, (0, 0))),
            t + Duration::from_millis(10),
            FRESH,
            true,
        );
        assert!(!shoe.observe(
            Some(reading(true, (100, 0))),
            t + Duration::from_millis(100),
            FRESH,
            true
        ));
        assert!(!shoe.observe(None, t + Duration::from_millis(110), FRESH, true));
        assert!(!shoe.observe(
            Some(reading(true, (100, 0))),
            t + Duration::from_millis(120),
            FRESH,
            true
        ));
        let mut observer = FitnessObserver::default();
        observer.begin_receiver(0x2f37, "test-only");
        let point = |ms, count, moving| Point {
            epoch_ms: ms,
            counts: [count, 0],
            monotonic_ns: ms * 1_000_000,
            heading: None,
            ground: 0,
            ready: true,
            moving,
            freshness: FRESH,
        };
        observer.advance(point(1000, 1, true), None);
        observer.advance(point(1000, 1, true), None);
        assert_eq!(
            observer.session.as_ref().unwrap().point.unwrap().counts,
            [2, 0]
        );
        observer.advance(point(1010, 0, true), None);
        assert_eq!(observer.telemetry.fitness_active_ms, 10);
        observer.advance(point(2000, 0, true), None);
        assert_eq!(observer.telemetry.fitness_active_ms, 10);
        observer.advance(point(2010, 0, false), None);
        assert_eq!(observer.telemetry.fitness_active_ms, 10);
    }

    #[test]
    fn backwards_epoch_and_retrograde_clock_latch_fault_and_stop_tracking() {
        let sink = FitnessSink::detached();
        let mut observer = FitnessObserver::default();
        observer.begin_receiver(0x2f37, "test-only");
        let point = |ms| Point {
            epoch_ms: ms,
            counts: [0; 2],
            monotonic_ns: ms * 1_000_000,
            heading: None,
            ground: 0,
            ready: true,
            moving: true,
            freshness: FRESH,
        };
        observer.advance(point(1000), Some(&sink));
        observer.advance(point(1010), Some(&sink));
        let active_before = observer.telemetry.fitness_active_ms;
        observer.advance(point(1005), Some(&sink));
        assert!(
            sink.fault_message()
                .as_deref()
                .unwrap_or_default()
                .contains("backwards")
        );
        let stopped = observer.session.as_ref().unwrap();
        assert!(stopped.stopped);
        assert!(stopped.point.is_none());
        let queued = sink.queued_events();
        observer.advance(point(1020), Some(&sink));
        observer.advance(point(1030), Some(&sink));
        observer.finish(Some(&sink));
        assert_eq!(observer.telemetry.fitness_active_ms, active_before);
        assert!(observer.session.as_ref().unwrap().point.is_none());
        assert_eq!(sink.queued_events(), queued);

        // A new receiver session replaces the faulted observer.
        observer.begin_receiver(0x2f37, "replacement");
        assert!(!observer.session.as_ref().unwrap().stopped);
        observer.advance(point(1040), Some(&sink));
        observer.advance(point(1050), Some(&sink));
        assert_eq!(observer.telemetry.fitness_active_ms, active_before + 10);

        let clock_sink = FitnessSink::detached();
        let base = Instant::now();
        let mut clock_observer = FitnessObserver {
            clock_start: base + Duration::from_secs(1),
            ..Default::default()
        };
        clock_observer.begin_receiver(0x2f37, "test-only");
        clock_observer.observe(
            None,
            Observation {
                at: base,
                body_ready: false,
                shoe_freshness: [FRESH; 2],
                charges: [None; 2],
                heading: None,
            },
            Some(&clock_sink),
        );
        assert!(
            clock_sink
                .fault_message()
                .as_deref()
                .unwrap_or_default()
                .contains("Retrograde")
        );
        assert!(clock_observer.session.as_ref().unwrap().stopped);
        clock_observer.observe(
            None,
            Observation {
                at: base + Duration::from_secs(5),
                body_ready: true,
                shoe_freshness: [FRESH; 2],
                charges: [Some(false); 2],
                heading: Some(0.0),
            },
            Some(&clock_sink),
        );
        assert_eq!(clock_observer.telemetry.fitness_active_ms, 0);
        assert_eq!(clock_sink.queued_events(), 0);
    }
}
