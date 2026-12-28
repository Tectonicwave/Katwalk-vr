pub mod fitness_observer;
mod output;
mod pose;
pub mod replay;
#[cfg(test)]
use output::OutputMailbox;
use output::{MotionOutput, MotionTarget, StickOutput};
pub mod movement;
use movement::Model;

use crate::backend::{self, ActiveCustom, BackendDecision, OutputMode, OutputSelection};
use crate::calibration::{Capture, Sample};
use crate::haptics::{self, WalkingHaptics};
use crate::secure_fs::{create_shared_dir, owned_regular_file};
use crate::sensors::{Decoder, Frame, HID_PAYLOAD_BYTES, HID_REPORT_BYTES, Role, valid_quaternion};
use crate::steam::{self, Game};
use crate::store::{Params, Store};
use pose::{PoseReadout, VrPoseReaders};
use serde::Serialize;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::ops::ControlFlow;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicU16;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

type SharedGames = Arc<RwLock<Vec<Game>>>;

const UI_SNAPSHOT_PERIOD: Duration = Duration::from_millis(8);

const POSE_OPENXR_PATH: &str = "/tmp/katwalk/poses";
const POSE_OPENVR_PATH: &str = "/tmp/katwalk/poses_openvr";

pub fn start(
    store: Arc<RwLock<Store>>,
    games: SharedGames,
    custom_game: Arc<RwLock<Option<ActiveCustom>>>,
    calibration: Arc<Mutex<Capture>>,
    fitness: crate::fitness_journal::FitnessSink,
) -> (
    Arc<RwLock<LiveState>>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    thread::JoinHandle<()>,
) {
    let initial_params = store.read().map(|s| s.defaults()).unwrap_or_default();
    let state = Arc::new(RwLock::new(LiveState {
        params: initial_params,
        ..LiveState::default()
    }));
    let recenter = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let state_thread = state.clone();
    let recenter_thread = recenter.clone();
    let stop_thread = stop.clone();
    let custom_game_thread = custom_game.clone();
    let handle = thread::Builder::new()
        .name("katwalk-reader".into())
        .spawn(move || {
            run(
                state_thread,
                recenter_thread,
                stop_thread,
                store,
                games,
                custom_game_thread,
                (calibration, fitness),
            );
        })
        .expect("start sensor reader thread");

    (state, recenter, stop, handle)
}

fn run(
    state: Arc<RwLock<LiveState>>,
    recenter: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<Store>>,
    games: SharedGames,
    custom_game: Arc<RwLock<Option<ActiveCustom>>>,
    fitness_services: (Arc<Mutex<Capture>>, crate::fitness_journal::FitnessSink),
) {
    let (calibration, fitness) = fitness_services;
    #[cfg(test)]
    let binding_report = backend::bindings::BindingReport::disabled(
        "Automatic binding synchronization is disabled in unit tests.",
    );
    #[cfg(not(test))]
    let binding_report = {
        let installed = games.read().unwrap_or_else(|p| p.into_inner());
        backend::bindings::sync_installed(&installed)
    };
    for error in binding_report.errors() {
        eprintln!("Automatic bindings: {error}");
    }
    let initial_binding = binding_report.status_for(None);
    eprintln!("{initial_binding}");
    let initial_tiers = binding_report.tiers();
    let mut last_binding_generation = binding_report.generation();
    let binding_report = Arc::new(Mutex::new(binding_report));
    let mut reader = None;
    let last_scan = Instant::now() - Duration::from_secs(10);
    let game_scan = GameScan::new(Arc::clone(&games), custom_game, Arc::clone(&binding_report));
    let mut sensors = SensorSession::new();
    let last_poll = Instant::now();
    let output = StickOutput::new();
    let publisher = StatePublisher::new(PathBuf::from("/tmp/katwalk/state.json"));
    let recorder = std::env::var_os("KATWALK_REPLAY_RECORD").and_then(|path| {
        replay::ReplayRecorder::open(Path::new(&path))
            .map_err(|error| eprintln!("Replay recording unavailable: {error}"))
            .ok()
    });

    if let Ok(mut live) = state.write() {
        live.input_binding = initial_binding.to_string();
        live.compatibility_tiers = initial_tiers;
        publisher.submit(&live, true);
    }

    let mut connection = ReceiverConnection {
        last_scan,
        last_poll,
        seat: None,
        last_seat: Instant::now(),
    };
    let services = RuntimeServices {
        state: &state,
        recenter: &recenter,
        store: &store,
        calibration: &calibration,
        output: &output,
        publisher: Some(&publisher),
        fitness: Some(&fitness),
        recorder: recorder.as_ref(),
    };

    while !stop.load(Ordering::Acquire) {
        let detected_game = game_scan.current();
        let decision = game_scan.decision();
        let game_name = game_scan.game_name();
        output.select_backend(decision.route);
        let (binding_status, binding_tiers) = {
            let report = binding_report.lock().unwrap_or_else(|p| p.into_inner());
            let status = report.status_for(detected_game.as_deref());
            let tiers = if report.generation() != last_binding_generation {
                last_binding_generation = report.generation();
                Some(report.tiers())
            } else {
                None
            };
            (status, tiers)
        };
        sensors.update_game(
            detected_game,
            &decision,
            &binding_status,
            binding_tiers.as_ref(),
            &game_name,
            &services,
        );

        if reader.is_none()
            && connection.last_scan.elapsed() > Duration::from_secs(2)
            && connection
                .connect(&mut reader, &mut sensors, &services, &stop)
                .is_break()
        {
            continue;
        }

        let Some(file) = reader.as_mut() else {
            thread::sleep(Duration::from_millis(100));

            continue;
        };

        let now = Instant::now();
        sensors.walking_haptics.tick(file, now);
        let mut processed_report = false;
        let report = if sensors.decoder.is_some() {
            connection.wait_for_report(file, now).and_then(|readable| {
                if !readable {
                    return Ok(ControlFlow::Continue(()));
                }
                drain_receiver_reports(file, &stop, |file, bytes| {
                    processed_report = true;
                    if services.recorder.is_some() {
                        services.record(
                            Instant::now(),
                            replay::InputEvent::Hid {
                                bytes: bytes
                                    .iter()
                                    .map(|byte| format!("{byte:02x}"))
                                    .collect::<Vec<_>>()
                                    .join(" "),
                            },
                        );
                    }
                    // Decode and consume each report before reading the next one.
                    // In particular, channel assignment can change during a burst.
                    if let Some(frame) = sensors.decoder.as_mut().and_then(|d| d.parse(bytes))
                        && sensors
                            .process_frame(file, frame, Instant::now(), &services)
                            .is_break()
                    {
                        return ControlFlow::Break(());
                    }
                    sensors.finish_iteration(file, &services);
                    ControlFlow::Continue(())
                })
                .map_err(|error| format!("receiver read failed: {error}"))
            })
        } else {
            Err("Receiver decoder unavailable".into())
        };
        match report {
            Ok(ControlFlow::Break(())) => continue,
            Ok(ControlFlow::Continue(())) => {}
            Err(reason) => {
                services.record(
                    Instant::now(),
                    replay::InputEvent::Disconnect {
                        reason: reason.clone(),
                    },
                );
                sensors.disconnect(file, &reason, Instant::now(), &services);
                reader = None;
                connection.seat = None;
                sensors.phase = ReceiverPhase::Reconnecting;
                connection.last_scan = Instant::now() - Duration::from_secs(2);

                continue;
            }
        }

        if sensors.take_stream_restart_request() {
            let now = Instant::now();
            let previous_rates = sensors.sensor_rates.snapshot(now);
            sensors.begin_stream_restart(file, now, &services);
            eprintln!(
                "Receiver stream restart {}: marker rates {:?} stayed below {} Hz",
                sensors.receiver_restarts, previous_rates, SENSOR_RATE_LOW_HZ
            );
            let init = send_init_commands(file, || thread::sleep(Duration::from_millis(50)));
            let completed = wait_or_stop(&stop, Duration::from_millis(3500));
            if let Err(error) = init {
                let reason = format!("receiver stream restart failed: {error}");
                services.record(
                    Instant::now(),
                    replay::InputEvent::Disconnect {
                        reason: reason.clone(),
                    },
                );
                sensors.disconnect(file, &reason, Instant::now(), &services);
                reader = None;
                connection.seat = None;
                sensors.phase = ReceiverPhase::Reconnecting;
                connection.last_scan = Instant::now() - Duration::from_secs(2);
            } else if completed {
                // Force the next loop iteration to send POLL immediately.
                connection.last_poll = Instant::now() - RECEIVER_POLL_PERIOD;
            }

            continue;
        }

        if !processed_report {
            sensors.finish_iteration(file, &services);
            services.record(Instant::now(), replay::InputEvent::Tick);
        }
    }

    services.record(Instant::now(), replay::InputEvent::Shutdown);
    sensors.shutdown(reader.as_mut(), Instant::now(), thread::sleep, &services);
}

fn motion_expiry(
    sensor_rates: &SensorRates,
    sample_now: Instant,
    last_body: Instant,
    shoes: [(bool, Option<Instant>); 2],
) -> Instant {
    let mut expires =
        last_body + sensor_rates.freshness_window(Role::Direction.index(), sample_now);

    for (role, (ready, last)) in [Role::Left, Role::Right].into_iter().zip(shoes) {
        if let (true, Some(last)) = (ready, last) {
            expires = expires.min(last + sensor_rates.freshness_window(role.index(), sample_now));
        }
    }

    expires
}

fn sync_haptics(live: &mut LiveState, haptics: &WalkingHaptics) -> bool {
    let supported = haptics.supported();
    let level = haptics.active_level();
    let fault = haptics.fault();

    if live.haptics_supported == supported
        && live.haptics_level == level
        && live.haptics_error.as_deref() == fault
    {
        return false;
    }
    live.haptics_supported = supported;
    live.haptics_level = level;
    live.haptics_error = fault.map(str::to_owned);

    true
}

struct MotionDisplayFlags {
    ready: [bool; 2],
    moving: bool,
    sprinting: bool,
    neutral: bool,
    hmd_available: bool,
}

impl MotionDisplayFlags {
    fn changed(&self, live: &LiveState) -> bool {
        !live.connected
            || self.ready != [live.left_ready, live.right_ready]
            || self.moving != live.moving
            || self.sprinting != live.sprinting
            || self.neutral != (live.stick == [0.0, 0.0])
            || self.hmd_available != live.hmd_yaw.is_some()
    }
}

fn display_due(last: Option<Instant>, now: Instant, urgent: bool) -> bool {
    urgent || last.is_none_or(|last| now.saturating_duration_since(last) >= UI_SNAPSHOT_PERIOD)
}

/// Consume the OpenXR recenter notification.
#[cfg(test)]
mod legacy_process_visibility_tests;
#[cfg(test)]
mod perf_tests;
#[cfg(test)]
mod receiver_io_safety_tests;
#[cfg(test)]
mod recenter_tests;
#[cfg(test)]
mod sensor_rate_tests;
#[cfg(test)]
mod shared_input_write_safety_tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReceiverPhase {
    #[default]
    Searching,
    Identifying,
    Streaming,
    Waiting,
    InvalidOrientation,
    Reconnecting,
    Stopped,
}

macro_rules! live_state_clone_field {
    (String, $dst:expr, $src:expr) => {{
        $dst.clear();
        $dst.push_str($src);
    }};
    (Option<String>, $dst:expr, $src:expr) => {
        match ($dst, $src) {
            (Some(dst), Some(src)) => {
                dst.clear();
                dst.push_str(src);
            }
            (dst, src) => *dst = src.clone(),
        }
    };
    ($ty:ty, $dst:expr, $src:expr) => {
        $dst.clone_from($src);
    };
}

macro_rules! live_state {
    ($( $(#[$meta:meta])* $vis:vis $field:ident : $ty:ty ),* $(,)?) => {
        #[derive(Debug, Serialize)]
        pub struct LiveState {
            $( $(#[$meta])* $vis $field : $ty, )*
        }

        impl Clone for LiveState {
            fn clone(&self) -> Self {
                Self { $( $field: self.$field.clone(), )* }
            }

            fn clone_from(&mut self, source: &Self) {
                $( live_state_clone_field!($ty, &mut self.$field, &source.$field); )*
            }
        }
    };
}

live_state! {
    pub connected: bool,
    pub status: String,
    #[serde(skip)]
    pub phase: ReceiverPhase,
    pub speed: f64,
    pub heading: f64,
    pub direction: f64,
    pub cadence_spm: u32,
    /// Diagnostic-only raw shoe activation candidates, [left, right], since
    /// reader start. Not the Gateway SDK ground flags or physical step counts.
    #[serde(flatten)]
    pub fitness: fitness_observer::FitnessTelemetry,
    pub sensor_rate_hz: [u16; 3],
    /// Rate of fused locomotion updates.
    pub motion_rate_hz: u16,
    /// Rate of successful movement writes, including software refreshes.
    pub output_rate_hz: u16,
    /// Non-neutral output deadlines missed since startup.
    pub movement_expiries: u64,
    /// In-place receiver stream restarts after sustained slow sensor links.
    pub receiver_restarts: u32,
    pub moving: bool,
    pub sprinting: bool,
    #[serde(rename = "footL")]
    pub foot_l: [i16; 2],
    #[serde(rename = "footR")]
    pub foot_r: [i16; 2],
    #[serde(rename = "groundedL")]
    pub grounded_l: bool,
    #[serde(rename = "groundedR")]
    pub grounded_r: bool,
    // Direction sensor battery, under the existing serialized field name.
    pub battery: Option<u8>,
    pub fw: Option<u8>,
    pub left_battery: Option<u8>,
    pub right_battery: Option<u8>,
    pub battery_estimates: [crate::battery::Estimate; 3],
    pub left_ready: bool,
    pub right_ready: bool,
    pub hr: Option<u8>,
    pub hmd_yaw: Option<f32>,
    pub stick: [f32; 2],
    pub recenter_seq: u32,
    pub cal_offset: f64,
    pub cal_hmd_offset: Option<f64>,
    pub haptics_supported: bool,
    pub haptics_level: u8,
    pub haptics_error: Option<String>,
    pub game_appid: Option<String>,
    pub game_name: Option<String>,
    pub output_backend: String,
    pub output_selection: String,
    pub backend_reason: String,
    pub input_binding: String,
    #[serde(skip)]
    pub compatibility_tiers: std::collections::HashMap<String, backend::compatibility::CompatibilityTier>,
    pub params: Params,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            connected: false,
            status: "Looking for KAT Walk receiver".into(),
            phase: ReceiverPhase::Searching,
            speed: 0.0,
            heading: 0.0,
            direction: 0.0,
            cadence_spm: 0,
            fitness: Default::default(),
            sensor_rate_hz: [0; 3],
            motion_rate_hz: 0,
            output_rate_hz: 0,
            movement_expiries: 0,
            receiver_restarts: 0,
            moving: false,
            sprinting: false,
            foot_l: [0, 0],
            foot_r: [0, 0],
            grounded_l: false,
            grounded_r: false,
            battery: None,
            fw: None,
            left_battery: None,
            right_battery: None,
            battery_estimates: [crate::battery::Estimate::default(); 3],
            left_ready: false,
            right_ready: false,
            hr: None,
            hmd_yaw: None,
            stick: [0.0, 0.0],
            recenter_seq: 0,
            cal_offset: 0.0,
            cal_hmd_offset: None,
            haptics_supported: false,
            haptics_level: 0,
            haptics_error: None,
            game_appid: None,
            game_name: None,
            output_backend: OutputMode::Vr.label().to_owned(),
            output_selection: OutputSelection::Automatic.label().to_owned(),
            backend_reason: String::new(),
            input_binding: String::new(),
            compatibility_tiers: Default::default(),
            params: Params::default(),
        }
    }
}

impl LiveState {
    pub(super) fn clear_motion_display(&mut self) {
        self.speed = 0.0;
        self.moving = false;
        self.sprinting = false;
        self.stick = [0.0, 0.0];
    }

    pub(super) fn clear_sensor_display(
        &mut self,
        phase: ReceiverPhase,
        status: &str,
        fitness: fitness_observer::FitnessTelemetry,
    ) {
        self.connected = false;
        self.phase = phase;
        self.status = status.into();
        self.left_ready = false;
        self.right_ready = false;
        self.foot_l = [0, 0];
        self.foot_r = [0, 0];
        self.grounded_l = false;
        self.grounded_r = false;
        self.fitness = fitness;
        self.sensor_rate_hz = [0; 3];
        self.motion_rate_hz = 0;
        self.output_rate_hz = 0;
        self.clear_motion_display();
    }

    pub fn body_relative(&self) -> Option<f64> {
        self.connected
            .then(|| signed_angle(self.heading - self.cal_offset))
    }

    pub fn headset_relative(&self) -> Option<f64> {
        if !self.connected {
            return None;
        }

        let yaw = self.hmd_yaw? as f64;
        let offset = if self.recenter_seq == 0 {
            0.0
        } else {
            self.cal_hmd_offset?
        };

        Some(signed_angle(yaw - offset))
    }
}

pub(super) const RATE_WINDOW: Duration = Duration::from_secs(1);
pub(super) const RATE_STALE_AFTER: Duration = Duration::from_millis(250);
pub(super) const RATE_MIN_OBSERVATION_SECONDS: f64 = 0.05;
pub(super) const SENSOR_FRESHNESS_DEFAULT: Duration = Duration::from_millis(50);
pub(super) const SENSOR_FRESHNESS_MIN: Duration = Duration::from_millis(20);
pub(super) const SENSOR_FRESHNESS_MAX: Duration = Duration::from_millis(250);
pub(super) const SENSOR_FRESHNESS_REPORT_PERIODS: f64 = 4.0;
pub(super) const CONTACT_CONFIRM_REPORTS: u8 = 2;
/// Normal C2 sensor links run near 88 Hz (11.25 ms BLE interval). Sustained
/// rates below this indicate a slower BLE connection interval, not USB load.
pub(super) const SENSOR_RATE_LOW_HZ: u16 = 76;
pub(super) const SENSOR_RATE_LOW_HOLD: Duration = Duration::from_secs(8);
pub(super) const SENSOR_RATE_REARM_HOLD: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct LowRateRecovery {
    low_since: Option<Instant>,
    healthy_since: Option<Instant>,
    attempted: bool,
}

impl LowRateRecovery {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn after_recovery(&mut self) {
        self.low_since = None;
        self.healthy_since = None;
        self.attempted = true;
    }

    /// True when all active sensor channels have run below the normal BLE
    /// interval for the hold duration, and no restart has been attempted for
    /// this degraded episode. A restart is retried only after active channels
    /// recover to normal rate for the rearm duration.
    pub(super) fn observe(&mut self, rates: [u16; 3], now: Instant) -> bool {
        let active = rates.iter().copied().filter(|&rate| rate > 0).count();
        let slow = rates
            .iter()
            .copied()
            .filter(|&rate| rate > 0 && rate < SENSOR_RATE_LOW_HZ)
            .count();
        let body_slow = rates[0] > 0 && rates[0] < SENSOR_RATE_LOW_HZ;
        let degraded = active >= 2 && slow == active && body_slow;

        if self.attempted {
            let healthy = active >= 2
                && rates[0] >= SENSOR_RATE_LOW_HZ
                && rates
                    .iter()
                    .copied()
                    .filter(|&rate| rate > 0)
                    .all(|rate| rate >= SENSOR_RATE_LOW_HZ);
            if healthy {
                let since = *self.healthy_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= SENSOR_RATE_REARM_HOLD {
                    self.attempted = false;
                    self.healthy_since = None;
                    self.low_since = None;
                }
            } else {
                self.healthy_since = None;
            }
            return false;
        }

        if !degraded {
            self.low_since = None;
            return false;
        }
        let since = *self.low_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= SENSOR_RATE_LOW_HOLD {
            self.attempted = true;
            self.low_since = None;
            return true;
        }
        false
    }
}

#[derive(Default)]
pub(super) struct RateMeter {
    pub(super) samples: VecDeque<Instant>,
}

impl RateMeter {
    pub(super) fn observe(&mut self, at: Instant) {
        while self
            .samples
            .front()
            .is_some_and(|first| at.saturating_duration_since(*first) > RATE_WINDOW)
        {
            self.samples.pop_front();
        }
        self.samples.push_back(at);
    }

    pub(super) fn hz(&self, now: Instant) -> u16 {
        let (Some(first), Some(last)) = (self.samples.front(), self.samples.back()) else {
            return 0;
        };
        if now.saturating_duration_since(*last) > RATE_STALE_AFTER {
            return 0;
        }

        let elapsed = last.saturating_duration_since(*first).as_secs_f64();

        if self.samples.len() < 2 || elapsed < RATE_MIN_OBSERVATION_SECONDS {
            return 0;
        }

        (((self.samples.len() - 1) as f64 / elapsed).round()).clamp(0.0, u16::MAX as f64) as u16
    }
}

#[derive(Default)]
pub(super) struct SensorRates {
    channels: [RateMeter; 3],
}

impl SensorRates {
    pub(super) fn observe(&mut self, channel: usize, at: Instant) {
        if let Some(rate) = self.channels.get_mut(channel) {
            rate.observe(at);
        }
    }

    pub(super) fn snapshot(&self, now: Instant) -> [u16; 3] {
        std::array::from_fn(|index| self.channels[index].hz(now))
    }

    pub(super) fn freshness_window(&self, channel: usize, now: Instant) -> Duration {
        let hz = self.channels[channel].hz(now);

        // Allow four expected report periods for occasional dropped packets while limiting stale
        // motion.
        if hz == 0 {
            SENSOR_FRESHNESS_DEFAULT
        } else {
            Duration::from_secs_f64(SENSOR_FRESHNESS_REPORT_PERIODS / f64::from(hz))
                .clamp(SENSOR_FRESHNESS_MIN, SENSOR_FRESHNESS_MAX)
        }
    }
}

#[derive(Default)]
pub(super) struct ShoeReading {
    pub(super) position: Option<(i16, i16)>,
    pub(super) last_report: Option<Instant>,
    pub(super) grounded: bool,
    pub(super) confidence: f64,
    pub(super) contact_reports: u8,
}

impl ShoeReading {
    pub(super) fn observe(
        &mut self,
        position: Option<(i16, i16)>,
        idle: bool,
        now: Instant,
        rates: &SensorRates,
        channel: usize,
    ) {
        if self.last_report.is_none_or(|previous| {
            now.saturating_duration_since(previous) > rates.freshness_window(channel, now)
        }) {
            // A report arriving after a gap may reach us before sample_at
            // expires the previous observation. Never inherit its contact
            // confidence when reacquiring the shoe.
            self.expire_measurement();
        }

        self.contact_reports = next_contact(self.contact_reports, position.is_some() && !idle);

        if let Some(position) = position {
            self.position = Some(position);
            self.last_report = Some(now);
            self.confidence += 0.2 * ((if idle { 0.0 } else { 1.0 }) - self.confidence);
            self.grounded = !idle && self.confidence > 0.65;
        } else {
            self.position = None;
            self.last_report = None;
            self.grounded = false;
            self.confidence = 0.0;
        }
    }

    pub(super) fn expire_measurement(&mut self) {
        // Keep the timestamp for the next report's freshness check.
        self.position = None;
        self.grounded = false;
        self.confidence = 0.0;
        self.contact_reports = 0;
    }
}

pub(super) fn optical_contact_idle(
    idle: bool,
    optical: Option<crate::sensors::OpticalReading>,
    quality_supported: bool,
) -> bool {
    idle || !crate::sensors::optical_admitted(optical, quality_supported)
}

pub(super) fn next_contact(previous: u8, valid_non_idle: bool) -> u8 {
    if valid_non_idle {
        previous.saturating_add(1)
    } else {
        0
    }
}

pub(super) fn signed_angle(angle: f64) -> f64 {
    (angle + 180.0).rem_euclid(360.0) - 180.0
}

pub(super) const INIT: [[u8; 6]; 4] = [
    [0x1f, 0x55, 0xaa, 0, 0, 0x31],
    [0x1f, 0x55, 0xaa, 0, 0, 0x05],
    [0x1f, 0x55, 0xaa, 0, 0, 0x21],
    [0x1f, 0x55, 0xaa, 0, 0, 0x31],
];
pub(super) const POLL: [u8; 6] = [0x1f, 0x55, 0xaa, 0, 0, 0x30];
pub(super) const STOP: [u8; 6] = [0x1f, 0x55, 0xaa, 0, 0, 0x31];
pub(super) const SLEEP: [u8; 6] = [0x1f, 0x55, 0xaa, 0, 0, 0xa0];

#[derive(Clone)]
pub(super) struct HidDevice {
    pub(super) path: PathBuf,
    pub(super) pid: String,
    pub(super) name: String,
    pub(super) serial: String,
    pub(super) role: Option<&'static str>,
}

pub(super) fn retired_daemon_running() -> std::io::Result<bool> {
    retired_daemon_running_at(
        Path::new("/proc/mounts"),
        Path::new("/proc"),
        std::process::id(),
    )
}

pub(super) fn retired_daemon_running_at(
    mounts_path: &Path,
    proc_root: &Path,
    self_pid: u32,
) -> std::io::Result<bool> {
    let mounts = fs::read_to_string(mounts_path)?;
    let mut proc_mount_found = false;

    for line in mounts.lines() {
        let mut fields = line.split_whitespace();

        let (_source, Some(mountpoint), Some(filesystem), Some(options)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if mountpoint != "/proc" || filesystem != "proc" {
            continue;
        }

        proc_mount_found = true;
        for option in options.split(',') {
            if option == "hidepid"
                || option
                    .strip_prefix("hidepid=")
                    .is_some_and(|value| value != "0")
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "procfs hides other processes; cannot verify legacy device ownership",
                ));
            }
        }
    }
    if !proc_mount_found {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "could not verify a fully visible procfs mount",
        ));
    }

    // Check for older daemons using the mounted procfs view; ui.lock covers this application.
    // Reading PID 1's namespace requires ptrace permission, so validate the current PID instead.
    // Unreadable command lines must fail the scan.
    let status = fs::read_to_string(proc_root.join("self/status"))?;
    let mut nspid_lines = status.lines().filter(|line| line.starts_with("NSpid:"));
    let nspid = nspid_lines.next().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "proc status has no NSpid entry",
        )
    })?;

    if nspid_lines.next().is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "proc status has duplicate NSpid entries",
        ));
    }

    let mut nspid_values = nspid[6..].split_whitespace();
    let parsed_nspid = nspid_values
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| *value > 0);

    if parsed_nspid != Some(self_pid) || nspid_values.next().is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "nested or mismatched PID view; cannot check for older KatWalk processes",
        ));
    }

    let entries = fs::read_dir(proc_root)?;
    let mut self_seen = false;

    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();

        let Some(name) = name.to_str() else {
            continue;
        };
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }

        let pid = name.parse::<u32>().map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "malformed numeric PID entry",
            )
        })?;

        if pid == self_pid {
            self_seen = true;

            continue;
        }

        let process_path = entry.path();
        let command = match fs::read(process_path.join("cmdline")) {
            Ok(command) => command,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && matches!(fs::metadata(&process_path), Err(ref metadata_error)
                        if metadata_error.kind() == std::io::ErrorKind::NotFound) =>
            {
                continue; // process exited between enumeration and cmdline read
            }
            Err(error) => return Err(error),
        };

        if command.split(|&byte| byte == 0).any(|arg| {
            arg == b"katwalk.daemon"
                || arg.ends_with(b"/katwalk/daemon.py")
                || arg == b"katwalk/daemon.py"
        }) {
            return Ok(true);
        }
    }
    if !self_seen {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "proc enumeration did not include this process; refusing incomplete ownership result",
        ));
    }

    Ok(false)
}

pub(super) fn scan_devices() -> Vec<HidDevice> {
    let Ok(entries) = fs::read_dir("/sys/class/hidraw") else {
        return Vec::new();
    };

    let mut devices = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let uevent_path = entry.path().join("device/uevent");

        let Ok(text) = fs::read_to_string(uevent_path) else {
            continue;
        };

        let values: std::collections::HashMap<_, _> = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        let hid_id = values
            .get("HID_ID")
            .copied()
            .unwrap_or("")
            .to_ascii_uppercase();

        if hid_id.split(':').nth(1) != Some("0000C4F4") {
            continue;
        }

        let pid = hid_id
            .rsplit(':')
            .next()
            .unwrap_or("")
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let hid_name = values.get("HID_NAME").copied().unwrap_or("").to_owned();
        let low = hid_name.to_lowercase();
        let role = if low.contains("receiver") {
            Some("receiver")
        } else if low.contains("position") {
            Some("seat")
        } else if low.contains("armband") {
            Some("armband")
        } else {
            None
        };
        devices.push(HidDevice {
            path: PathBuf::from("/dev").join(name),
            pid,
            name: hid_name,
            serial: values.get("HID_UNIQ").copied().unwrap_or("").to_owned(),
            role,
        });
    }

    devices.sort_by(|a, b| a.path.cmp(&b.path));

    devices
}

pub(super) fn unsupported_receiver_status(pid: u16) -> String {
    if pid == 0x3f58 {
        "Unsupported receiver (PID 0x3F58). KAT Walk Core 3 isn't supported yet.".into()
    } else {
        format!("Unsupported receiver PID {pid:04X} · refusing access")
    }
}

pub(super) fn resolve_unpinned(devices: &[HidDevice], role: &str) -> Option<HidDevice> {
    if role == "receiver" {
        let supported = |d: &&HidDevice| {
            u16::from_str_radix(&d.pid, 16)
                .ok()
                .is_some_and(Decoder::supports_receiver)
        };
        return devices
            .iter()
            .filter(supported)
            .find(|d| d.role == Some(role))
            .cloned()
            .or_else(|| devices.iter().find(supported).cloned())
            // Identify unsupported Core 3 by PID even with a generic HID name.
            .or_else(|| {
                devices
                    .iter()
                    .find(|d| d.pid.eq_ignore_ascii_case("3F58"))
                    .cloned()
            })
            .or_else(|| devices.iter().find(|d| d.role == Some(role)).cloned());
    }
    devices
        .iter()
        .find(|d| d.role == Some(role))
        .cloned()
        .or_else(|| {
            let pid = match role {
                "seat" => "BF12",
                "armband" => "BF13",
                _ => return None,
            };

            devices.iter().find(|d| d.pid == pid).cloned()
        })
}

pub(super) fn resolve_from_config(
    devices: &[HidDevice],
    role: &str,
    root: &serde_json::Value,
) -> Result<Option<HidDevice>, String> {
    if !root.is_object() {
        return Err("device configuration root must be an object".into());
    }
    let Some(role_config) = root.get(role) else {
        return Ok(resolve_unpinned(devices, role));
    };
    let Some(role_object) = role_config.as_object() else {
        return Err(format!(
            "device configuration entry '{role}' must be an object"
        ));
    };
    let Some(serial_value) = role_object.get("serial") else {
        return Err(format!(
            "device configuration entry '{role}' is missing its serial field"
        ));
    };
    let Some(serial) = serial_value.as_str() else {
        return Err(format!(
            "device configuration entry '{role}'.serial must be a string"
        ));
    };
    if serial.is_empty() {
        return Ok(resolve_unpinned(devices, role));
    }

    let mut matches = devices.iter().filter(|device| device.serial == serial);
    let first = matches.next();

    if matches.next().is_some() {
        return Err(format!("ambiguous configured device identity for {role}"));
    }

    Ok(first.cloned())
}

pub(super) fn resolve(devices: &[HidDevice], role: &str) -> Result<Option<HidDevice>, String> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("katwalk/device.json");

    resolve_at(devices, role, &config)
}

pub(super) fn resolve_at(
    devices: &[HidDevice],
    role: &str,
    config: &Path,
) -> Result<Option<HidDevice>, String> {
    let root = match fs::read(config) {
        Ok(data) => serde_json::from_slice::<serde_json::Value>(&data)
            .map_err(|error| format!("{} is not valid JSON: {error}", config.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(error) => {
            return Err(format!("cannot read {}: {error}", config.display()));
        }
    };

    resolve_from_config(devices, role, &root)
}

// Linux hidraw_devinfo and HIDIOCGRAWINFO/HIDIOCGRAWNAME/HIDIOCGRAWUNIQ
// from linux/hidraw.h, using the x86_64 Linux _IOC layout.
#[repr(C)]
struct HidRawInfo {
    bustype: u32,
    vendor: u16,
    product: u16,
}

pub(super) fn hid_read_ioctl(nr: u8, size: usize) -> libc::c_ulong {
    ((2u64 << 30) | ((size as u64) << 16) | (u64::from(b'H') << 8) | u64::from(nr)) as libc::c_ulong
}

pub(super) fn open_verified_hid(device: &HidDevice) -> std::io::Result<File> {
    if !u16::from_str_radix(&device.pid, 16)
        .ok()
        .is_some_and(|pid| Decoder::supports_receiver(pid) || pid == 0xbf12)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Unsupported HID product; refusing access",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(&device.path)?;
    let path = fs::metadata(&device.path)?;
    let opened = file.metadata()?;
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "HID descriptor identity mismatch",
        )
    };

    if !opened.file_type().is_char_device()
        || !path.file_type().is_char_device()
        || opened.rdev() != path.rdev()
    {
        return Err(invalid());
    }
    let mut info = HidRawInfo {
        bustype: 0,
        vendor: 0,
        product: 0,
    };

    // SAFETY: ioctl writes a HidRawInfo matching the requested HIDIOCGRAWINFO size.
    if unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            hid_read_ioctl(3, std::mem::size_of::<HidRawInfo>()),
            &mut info,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // Linux BUS_USB. A matching vendor/product on another bus is not this device.
    if info.bustype != 0x03
        || info.vendor != 0xc4f4
        || u16::from_str_radix(&device.pid, 16).ok() != Some(info.product)
    {
        return Err(invalid());
    }

    let query = |nr| -> std::io::Result<String> {
        let mut bytes = [0u8; 256];

        // SAFETY: ioctl writes at most bytes.len() bytes to the stack buffer above.
        if unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                hid_read_ioctl(nr, bytes.len()),
                bytes.as_mut_ptr(),
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());

        String::from_utf8(bytes[..end].to_vec()).map_err(|_| invalid())
    };

    if query(4)? != device.name {
        return Err(invalid());
    }
    match query(8) {
        Ok(serial) if serial == device.serial => {}
        Err(_) if device.serial.is_empty() => {}
        _ => return Err(invalid()),
    }

    Ok(file)
}

pub(super) fn write_hid_report_once(
    writer: &mut impl Write,
    report: &[u8; HID_REPORT_BYTES],
) -> std::io::Result<()> {
    let written = writer.write(report)?;

    if written != report.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WriteZero,
            format!("short HID report write: {written}/{} bytes", report.len()),
        ));
    }

    Ok(())
}

pub(super) fn send_command<W: Write>(writer: &mut W, command: &[u8]) -> std::io::Result<()> {
    if command.is_empty() || command.len() > HID_PAYLOAD_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "HID command must contain between 1 and 32 bytes",
        ));
    }

    let mut report = [0u8; HID_REPORT_BYTES];
    report[1..1 + command.len()].copy_from_slice(command);

    write_hid_report_once(writer, &report)
}

pub(super) fn send_init_commands<W: Write, F: FnMut()>(
    writer: &mut W,
    mut between_commands: F,
) -> std::io::Result<()> {
    for command in INIT {
        send_command(writer, &command)?;
        between_commands();
    }

    Ok(())
}

pub(super) fn send_shutdown_commands<W: Write, F: FnOnce()>(
    writer: &mut W,
    between_commands: F,
) -> (std::io::Result<()>, std::io::Result<()>) {
    let sleep_result = send_command(writer, &SLEEP);
    between_commands();
    // STOP is attempted even when SLEEP failed; it is an independent safety command.
    let stop_result = send_command(writer, &STOP);

    (sleep_result, stop_result)
}

pub(super) fn shutdown_status(
    sleep_result: &std::io::Result<()>,
    stop_result: &std::io::Result<()>,
) -> String {
    if sleep_result.is_ok() && stop_result.is_ok() {
        return "Stopped · SLEEP and STOP reports sent".into();
    }

    let mut failures = Vec::new();

    if let Err(error) = sleep_result {
        failures.push(format!("SLEEP: {error}"));
    }
    if let Err(error) = stop_result {
        failures.push(format!("STOP: {error}"));
    }

    format!("Shutdown incomplete · {}", failures.join("; "))
}

pub(super) fn receiver_poll_readable(
    ready: i32,
    revents: libc::c_short,
    poll_error: Option<std::io::Error>,
) -> std::io::Result<bool> {
    if ready < 0 {
        if poll_error
            .as_ref()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::Interrupted)
        {
            return Ok(false);
        }
        return Err(
            poll_error.unwrap_or_else(|| std::io::Error::other("poll failed without an OS error"))
        );
    }
    if ready > 0 && revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            format!("poll reported receiver error flags 0x{:x}", revents),
        ));
    }

    Ok(ready > 0 && revents & libc::POLLIN != 0)
}

pub(super) fn receiver_read_count(result: std::io::Result<usize>) -> std::io::Result<usize> {
    match result {
        Ok(0) => Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "receiver HID stream closed",
        )),
        other => other,
    }
}

/// Read the nonblocking HID descriptor until drained or the work budget is
/// exhausted. Each successful read is a single report; never concatenate reads.
pub(super) fn drain_receiver_reports<R: Read>(
    reader: &mut R,
    stop: &AtomicBool,
    mut consume: impl FnMut(&mut R, &[u8]) -> ControlFlow<()>,
) -> std::io::Result<ControlFlow<()>> {
    use std::io::ErrorKind;

    let mut buf = [0u8; 64];
    for _ in 0..RECEIVER_DRAIN_ATTEMPTS {
        if stop.load(Ordering::Acquire) {
            break;
        }
        match receiver_read_count(reader.read(&mut buf)) {
            Ok(n) => {
                if consume(reader, &buf[..n]).is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(ControlFlow::Continue(()))
}

struct BoundedJsonWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl std::io::Write for BoundedJsonWriter<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let end = self
            .len
            .checked_add(data.len())
            .filter(|&end| end <= self.buf.len())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "state snapshot exceeds stack buffer",
                )
            })?;
        self.buf[self.len..end].copy_from_slice(data);
        self.len = end;
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn temp_state_path<'a>(path: &Path, sequence: u64, buf: &'a mut [u8]) -> std::io::Result<&'a Path> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "state path has no parent")
    })?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "state path has invalid name",
        )
    })?;
    let base = parent.as_os_str().as_bytes();
    let mut len = 0usize;
    {
        let mut push = |bytes: &[u8]| -> std::io::Result<()> {
            let end = len
                .checked_add(bytes.len())
                .filter(|&e| e <= buf.len())
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "state temp path too long",
                    )
                })?;
            buf[len..end].copy_from_slice(bytes);
            len = end;
            Ok(())
        };
        push(base)?;
        if !base.ends_with(b"/") {
            push(b"/")?;
        }
        push(name.as_bytes())?;
        push(b".tmp.")?;
        let pid = u64::from(std::process::id());
        let mut digits = [0u8; 20];
        for (index, value) in [pid, sequence].into_iter().enumerate() {
            let mut n = value;
            let mut i = digits.len();
            loop {
                i -= 1;
                digits[i] = b'0' + (n % 10) as u8;
                n /= 10;
                if n == 0 {
                    break;
                }
            }
            push(&digits[i..])?;
            if index == 0 {
                push(b".")?;
            }
        }
    }
    let os = std::ffi::OsStr::from_bytes(&buf[..len]);
    Ok(Path::new(os))
}

pub(super) fn publish_state(path: &Path, live: &LiveState) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "state path has no parent")
    })?;
    create_shared_dir(parent)?;
    let mut stack = [0u8; 4096];
    let (serialized, stack_len) = {
        let mut writer = BoundedJsonWriter {
            buf: &mut stack,
            len: 0,
        };
        let result = serde_json::to_writer(&mut writer, live);
        (result, writer.len)
    };
    let heap;
    let bytes = match serialized {
        Ok(()) => &stack[..stack_len],
        Err(_) => {
            heap = serde_json::to_vec(live).map_err(std::io::Error::other)?;
            &heap[..]
        }
    };
    static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(0);
    let sequence = NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed);
    let mut temp_buf = [0u8; 1024];
    let temp = temp_state_path(path, sequence, &mut temp_buf)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temp)?;
    let result = (|| {
        file.write_all(bytes)?;
        drop(file);

        fs::rename(temp, path)
    })();

    if result.is_err() {
        let _ = fs::remove_file(temp);
    }

    result
}

// Keep only the latest display snapshot so slow filesystem writes cannot queue stale state or block
// the HID reader.
const STATE_DISPLAY_PERIOD: Duration = Duration::from_millis(16);

#[derive(Default)]
pub(super) struct PendingState {
    latest: Option<LiveState>,
    urgent: bool,
    stopping: bool,
}

pub(super) struct StatePublisher {
    queue: Arc<(Mutex<PendingState>, Condvar)>,
    worker: Option<thread::JoinHandle<()>>,
}

impl StatePublisher {
    pub(super) fn new(path: PathBuf) -> Self {
        let queue = Arc::new((Mutex::new(PendingState::default()), Condvar::new()));
        let worker_queue = Arc::clone(&queue);
        let worker = thread::Builder::new()
            .name("katwalk-state".into())
            .spawn(move || {
                let (lock, wake) = &*worker_queue;
                let mut next = Instant::now();
                let mut fault = false;
                let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());

                loop {
                    if pending.latest.is_some()
                        && (pending.urgent || pending.stopping || Instant::now() >= next)
                    {
                        let live = pending.latest.take().unwrap();
                        pending.urgent = false;
                        drop(pending);

                        match publish_state(&path, &live) {
                            Ok(()) => {
                                if fault {
                                    eprintln!("Display state publication recovered");
                                }

                                fault = false;
                            }
                            Err(error) => {
                                if !fault {
                                    eprintln!("Display state publication failed: {error}");
                                }

                                fault = true;
                            }
                        }

                        next = Instant::now() + STATE_DISPLAY_PERIOD;
                        pending = lock.lock().unwrap_or_else(|p| p.into_inner());
                    } else if pending.stopping {
                        break;
                    } else if pending.latest.is_some() {
                        let wait = next.saturating_duration_since(Instant::now());
                        pending = wake
                            .wait_timeout(pending, wait)
                            .unwrap_or_else(|p| p.into_inner())
                            .0;
                    } else {
                        pending = wake.wait(pending).unwrap_or_else(|p| p.into_inner());
                    }
                }
            })
            .expect("start display state publisher");

        Self {
            queue,
            worker: Some(worker),
        }
    }

    pub(super) fn submit(&self, live: &LiveState, urgent: bool) {
        let (lock, wake) = &*self.queue;
        let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
        let waiting_first_snapshot = pending.latest.is_none();
        match &mut pending.latest {
            Some(latest) => latest.clone_from(live),
            None => pending.latest = Some(live.clone()),
        }
        pending.urgent |= urgent;
        if urgent || waiting_first_snapshot {
            wake.notify_one();
        }
    }
}

impl Drop for StatePublisher {
    fn drop(&mut self) {
        let (lock, wake) = &*self.queue;
        {
            let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
            pending.stopping = true;
            wake.notify_one();
        }
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("Display state publisher failed");
        }
    }
}

pub(super) struct GameScanState {
    appid: Option<String>,
    game_name: Arc<str>,
    decision: BackendDecision,
    stopping: bool,
}

pub(super) struct GameScan {
    shared: Arc<(Mutex<GameScanState>, Condvar)>,
    worker: Option<thread::JoinHandle<()>>,
}

fn inventory_changed(a: &[Game], b: &[Game]) -> bool {
    a.len() != b.len()
        || a.iter().zip(b).any(|(old, new)| {
            old.appid != new.appid
                || old.name != new.name
                || old.install_dir != new.install_dir
                || old.library != new.library
                || old.revision != new.revision
        })
}

fn refresh_bindings(games: &[Game], report: &Arc<Mutex<backend::bindings::BindingReport>>) {
    #[cfg(test)]
    {
        let _ = (games, report);
    }
    #[cfg(not(test))]
    {
        let updated = backend::bindings::sync_installed(games);
        for error in updated.errors() {
            eprintln!("Automatic bindings: {error}");
        }
        eprintln!("{}", updated.status_for(None));
        *report.lock().unwrap_or_else(|p| p.into_inner()) = updated;
    }
}

impl GameScan {
    pub(super) fn new(
        games: SharedGames,
        custom: Arc<RwLock<Option<ActiveCustom>>>,
        bindings: Arc<Mutex<backend::bindings::BindingReport>>,
    ) -> Self {
        let selection = OutputSelection::from_env().unwrap_or(OutputSelection::Automatic);
        let shared = Arc::new((
            Mutex::new(GameScanState {
                appid: None,
                game_name: Arc::from(""),
                decision: BackendDecision::idle(selection),
                stopping: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let worker_custom = custom;
        let worker_games = Arc::clone(&games);
        let worker_bindings = Arc::clone(&bindings);
        let worker = thread::Builder::new()
            .name("katwalk-games".into())
            .spawn(move || {
                let (lock, wake) = &*worker_shared;
                let mut current_games = worker_games
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                let mut last_inventory = Instant::now();
                let mut last_appid: Option<String> = None;

                loop {
                    // Inventory hashing/scanning is periodic; process detection
                    // stays responsive without holding the shared state lock.
                    let mut refresh_needed = false;
                    if last_inventory.elapsed() >= Duration::from_secs(10) {
                        let fresh = steam::scan();
                        if inventory_changed(&current_games, &fresh) {
                            current_games = fresh;
                            *worker_games.write().unwrap_or_else(|p| p.into_inner()) =
                                current_games.clone();
                            refresh_needed = true;
                        } else {
                            current_games = fresh;
                        }
                        last_inventory = Instant::now();
                    }

                    let appid = steam::detect_running(&current_games);
                    let custom = worker_custom.read().ok().and_then(|game| game.clone());
                    let custom = if appid.is_none() { custom } else { None };
                    let (detected, game_name): (Option<String>, Arc<str>) =
                        if let Some(appid) = appid.clone() {
                            let name = current_games
                                .iter()
                                .find(|game| game.appid == appid)
                                .map(|game| game.name.clone())
                                .unwrap_or_else(|| appid.clone());
                            (Some(appid), Arc::from(name))
                        } else if let Some(custom) = &custom {
                            (Some(custom.id.clone()), Arc::from(custom.name.as_str()))
                        } else {
                            (None, Arc::from(""))
                        };
                    if appid.is_some() && appid != last_appid {
                        refresh_needed = true;
                    }
                    last_appid = appid.clone();
                    let decision = backend::decide(
                        selection,
                        backend::observe(detected.as_deref(), custom.as_ref(), &current_games),
                    );
                    {
                        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
                        state.appid = detected;
                        state.game_name = game_name;
                        state.decision = decision;
                    }
                    // Publish routing first, then perform potentially slower
                    // manifest analysis/binding writes outside the state lock.
                    if refresh_needed {
                        refresh_bindings(&current_games, &worker_bindings);
                    }
                    let state = lock.lock().unwrap_or_else(|p| p.into_inner());
                    let result = wake
                        .wait_timeout_while(state, Duration::from_secs(2), |s| !s.stopping)
                        .unwrap_or_else(|p| p.into_inner());

                    if result.0.stopping {
                        break;
                    }
                }
            })
            .expect("start game detection worker");
        Self {
            shared,
            worker: Some(worker),
        }
    }

    pub(super) fn current(&self) -> Option<String> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .appid
            .clone()
    }

    pub(super) fn game_name(&self) -> Arc<str> {
        Arc::clone(
            &self
                .shared
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .game_name,
        )
    }

    pub(super) fn decision(&self) -> BackendDecision {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .decision
            .clone()
    }
}

impl Drop for GameScan {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        {
            let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
            state.stopping = true;
            wake.notify_one();
        }
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("Game detection worker failed");
        }
    }
}

pub(super) const RECEIVER_POLL_PERIOD: Duration = Duration::from_secs(1);
pub(super) const SEAT_KEEPALIVE_PERIOD: Duration = Duration::from_millis(300);
// Bound both report work and interrupted read attempts before returning to
// the outer loop (stop, game selection and receiver maintenance).
pub(super) const RECEIVER_DRAIN_ATTEMPTS: usize = 16;
/// Sleep in bounded slices so shutdown does not wait out protocol setup delays.
pub(super) fn wait_or_stop(stop: &AtomicBool, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(25)));
    }
}

pub(super) struct ReceiverConnection {
    pub(super) last_scan: Instant,
    pub(super) last_poll: Instant,
    pub(super) seat: Option<File>,
    pub(super) last_seat: Instant,
}

impl ReceiverConnection {
    pub(super) fn connect(
        &mut self,
        reader: &mut Option<File>,
        sensors: &mut SensorSession,
        services: &RuntimeServices,
        stop: &AtomicBool,
    ) -> ControlFlow<()> {
        self.last_scan = Instant::now();
        let incompatible_owner = match retired_daemon_running() {
            Ok(running) => running,
            Err(error) => {
                if let Ok(mut live) = services.state.write() {
                    live.connected = false;
                    live.phase = ReceiverPhase::Searching;
                    live.status = format!(
                        "Cannot check for older KatWalk processes · refusing receiver access: {error}"
                    );
                    services.publish(&live, true);
                }

                wait_or_stop(stop, Duration::from_millis(250));

                return ControlFlow::Break(());
            }
        };

        if incompatible_owner {
            if let Ok(mut live) = services.state.write() {
                live.connected = false;
                live.phase = ReceiverPhase::Searching;
                live.status =
                    "An older KatWalk daemon is running · stop it before opening the native app"
                        .into();
                services.publish(&live, true);
            }

            wait_or_stop(stop, Duration::from_millis(250));

            return ControlFlow::Break(());
        }

        let devices = scan_devices();
        let receiver = match resolve(&devices, "receiver") {
            Ok(device) => device,
            Err(error) => {
                if let Ok(mut live) = services.state.write() {
                    live.connected = false;
                    live.phase = ReceiverPhase::Searching;
                    live.status = format!("Device configuration error · {error}");
                    services.publish(&live, true);
                }

                return ControlFlow::Continue(());
            }
        };

        if let Some(device) = receiver {
            let Some(pid) = u16::from_str_radix(&device.pid, 16).ok() else {
                return ControlFlow::Break(());
            };
            if Decoder::for_receiver(pid).is_none() {
                if let Ok(mut live) = services.state.write() {
                    live.connected = false;
                    live.phase = ReceiverPhase::Searching;
                    live.status = unsupported_receiver_status(pid);
                    services.publish(&live, true);
                }
                return ControlFlow::Break(());
            }
            match open_verified_hid(&device) {
                Ok(mut file) => {
                    let init_error = send_init_commands(&mut file, || {
                        thread::sleep(Duration::from_millis(50));
                    })
                    .err();

                    if let Some(error) = init_error {
                        services.output.neutral();

                        sensors.model.reset_motion();

                        if let Ok(mut live) = services.state.write() {
                            live.connected = false;
                            live.clear_motion_display();
                            live.phase = ReceiverPhase::Searching;
                            live.status = format!("Receiver INIT write failed · retrying: {error}");
                            services.publish(&live, true);
                        }

                        self.last_scan = Instant::now();

                        return ControlFlow::Break(());
                    }

                    if !wait_or_stop(stop, Duration::from_millis(3500)) {
                        *reader = Some(file);

                        return ControlFlow::Break(());
                    }
                    let devices = scan_devices();

                    if let Some(seat_device) = resolve(&devices, "seat")
                        .map_err(|error| eprintln!("Seat configuration error: {error}"))
                        .unwrap_or(None)
                    {
                        if seat_device.path != device.path && seat_device.pid == "BF12" {
                            match open_verified_hid(&seat_device) {
                                Ok(file) => self.seat = Some(file),
                                Err(error) => eprintln!("Seat device unavailable: {error}"),
                            }
                        } else {
                            eprintln!("Unsupported or duplicate receiver/seat mapping rejected");
                        }
                    }
                    if let Ok(mut live) = services.state.write() {
                        live.connected = false;
                        live.phase = ReceiverPhase::Identifying;
                        live.status = format!("Identifying sensors · {}", device.name);
                        services.publish(&live, true);
                    }
                    if device.serial.is_empty()
                        || sensors.battery_receiver.as_deref() != Some(&device.serial)
                    {
                        sensors.battery_trackers = std::array::from_fn(|_| Default::default());
                    }
                    sensors.attach_receiver(pid, &device.serial, &mut file, Instant::now());
                    self.last_poll = Instant::now();
                    *reader = Some(file);
                    services.record(Instant::now(), replay::InputEvent::Connect);
                }
                Err(error) => {
                    if let Ok(mut live) = services.state.write() {
                        live.phase = ReceiverPhase::Searching;
                        live.status = format!("{} · cannot open hidraw: {error}", device.name);
                        services.publish(&live, true);
                    }
                }
            }
        } else if let Ok(mut live) = services.state.write() {
            live.connected = false;
            live.phase = ReceiverPhase::Searching;
            live.status = "No KATVR receiver found · check USB and device permissions".into();
            services.publish(&live, true);
        }
        ControlFlow::Continue(())
    }

    pub(super) fn wait_for_report(
        &mut self,
        file: &mut File,
        now: Instant,
    ) -> Result<bool, String> {
        let poll_command = if now.duration_since(self.last_poll) >= RECEIVER_POLL_PERIOD {
            send_command(file, &POLL)
                .map(|()| self.last_poll = now)
                .map_err(|error| format!("POLL report write failed: {error}"))
        } else {
            Ok(())
        };

        if self
            .seat
            .as_ref()
            .is_some_and(|_| now.duration_since(self.last_seat) >= SEAT_KEEPALIVE_PERIOD)
        {
            let seat_error = self.seat.as_mut().and_then(|seat_file| {
                write_hid_report_once(seat_file, &[0; HID_REPORT_BYTES]).err()
            });

            if let Some(error) = seat_error {
                eprintln!("Seat keepalive failed; releasing optional seat interface: {error}");
                self.seat = None;
            }

            self.last_seat = now;
        }

        poll_command?;

        let mut pollfd = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll reads and writes the single initialized pollfd in this frame.
        let ready = unsafe { libc::poll(&mut pollfd, 1, 50) };
        let poll_error = (ready < 0).then(std::io::Error::last_os_error);
        receiver_poll_readable(ready, pollfd.revents, poll_error)
            .map_err(|error| format!("receiver poll failed: {error}"))
    }
}

pub(super) struct RuntimeServices<'a> {
    pub(super) state: &'a RwLock<LiveState>,
    pub(super) recenter: &'a AtomicBool,
    pub(super) store: &'a RwLock<Store>,
    pub(super) calibration: &'a Mutex<Capture>,
    output: &'a dyn MotionOutput,
    pub(super) publisher: Option<&'a StatePublisher>,
    pub(super) fitness: Option<&'a crate::fitness_journal::FitnessSink>,
    pub(super) recorder: Option<&'a replay::ReplayRecorder>,
}

impl RuntimeServices<'_> {
    pub(super) fn publish(&self, live: &LiveState, urgent: bool) {
        if let Some(publisher) = self.publisher {
            publisher.submit(live, urgent);
        }
    }

    pub(super) fn record(&self, now: Instant, event: replay::InputEvent) {
        if let Some(recorder) = self.recorder {
            recorder.record(now, event);
        }
    }
}

/// Buffer recenter events until they can be applied.
#[derive(Default)]
struct RecenterRequests {
    pending: bool,
}

impl RecenterRequests {
    fn observe(&mut self, recenter: bool) {
        self.pending |= recenter;
    }

    fn take_if_allowed(&mut self, muted: bool, hmd: Option<f32>) -> bool {
        if muted || hmd.is_none() {
            return false;
        }
        std::mem::take(&mut self.pending)
    }

    fn clear(&mut self) {
        self.pending = false;
    }
}

pub(super) struct SensorSession {
    pub(super) walking_haptics: WalkingHaptics,
    pub(super) active_game: Option<String>,
    active_game_name: String,
    active_backend: Option<BackendDecision>,
    active_binding: String,
    pub(super) model: Model,
    hmd_reader: VrPoseReaders,
    recenter_requests: RecenterRequests,
    pub(super) left_shoe: ShoeReading,
    pub(super) right_shoe: ShoeReading,
    fitness_observer: fitness_observer::FitnessObserver,
    pub(super) fitness_charges: [Option<bool>; 2],
    pub(super) batteries: [Option<u8>; 3],
    pub(super) battery_trackers: [crate::battery::Tracker; 3],
    pub(super) battery_estimates: [crate::battery::Estimate; 3],
    pub(super) battery_receiver: Option<String>,
    pub(super) direction_firmware: Option<u8>,
    pub(super) decoder: Option<Decoder>,
    pub(super) last_body: Instant,
    pub(super) phase: ReceiverPhase,
    pub(super) sensor_rates: SensorRates,
    pub(super) motion_rate: RateMeter,
    pub(super) low_rate_recovery: LowRateRecovery,
    pub(super) restart_requested: bool,
    pub(super) receiver_pid: Option<u16>,
    pub(super) receiver_restarts: u32,
    pub(super) body_quat: Option<[f64; 4]>,
    pub(super) last_display: Option<Instant>,
    pub(super) calibration_muted: bool,
    pub(super) replay_hmd: Option<Option<f32>>,
    pub(super) replay_xr_recenter: bool,
    pub(super) replay_mode: bool,
    pub(super) recorded_hmd: Option<Option<f32>>,
}

impl SensorSession {
    pub(super) fn new() -> Self {
        Self {
            walking_haptics: WalkingHaptics::default(),
            active_game: None,
            active_game_name: String::new(),
            active_backend: None,
            active_binding: String::new(),
            model: Model::default(),
            hmd_reader: VrPoseReaders::default(),
            recenter_requests: RecenterRequests::default(),
            left_shoe: ShoeReading::default(),
            right_shoe: ShoeReading::default(),
            fitness_observer: fitness_observer::FitnessObserver::default(),
            fitness_charges: [None; 2],
            batteries: [None; 3],
            battery_trackers: std::array::from_fn(|_| Default::default()),
            battery_estimates: [crate::battery::Estimate::default(); 3],
            battery_receiver: None,
            direction_firmware: None,
            decoder: None,
            last_body: Instant::now(),
            phase: ReceiverPhase::Searching,
            sensor_rates: SensorRates::default(),
            motion_rate: RateMeter::default(),
            low_rate_recovery: LowRateRecovery::default(),
            restart_requested: false,
            receiver_pid: None,
            receiver_restarts: 0,
            body_quat: None,
            last_display: None,
            calibration_muted: false,
            replay_hmd: None,
            replay_xr_recenter: false,
            replay_mode: false,
            recorded_hmd: None,
        }
    }

    pub(super) fn attach_receiver<W: Write>(
        &mut self,
        pid: u16,
        serial: &str,
        writer: &mut W,
        now: Instant,
    ) {
        self.battery_receiver = Some(serial.to_owned());
        self.receiver_pid = Some(pid);
        self.low_rate_recovery.reset();
        self.restart_requested = false;
        self.fitness_observer.begin_receiver(pid, serial);
        self.fitness_charges = [None; 2];
        self.walking_haptics = WalkingHaptics::new(&format!("{pid:04X}"), writer, now);
        self.last_body = now;
        self.decoder = Decoder::for_receiver(pid);
        self.phase = ReceiverPhase::Identifying;
    }

    pub(super) fn update_game(
        &mut self,
        detected_game: Option<String>,
        decision: &BackendDecision,
        binding: &str,
        binding_tiers: Option<
            &std::collections::HashMap<String, backend::compatibility::CompatibilityTier>,
        >,
        game_name: &str,
        services: &RuntimeServices,
    ) {
        let game_changed = detected_game != self.active_game;
        let backend_changed = self.active_backend.as_ref() != Some(decision);
        let binding_changed = self.active_binding != binding;
        let name_changed = self.active_game_name != game_name;
        let tiers_changed = binding_tiers.is_some();
        if game_changed || backend_changed || binding_changed || name_changed || tiers_changed {
            self.active_game = detected_game;
            self.active_game_name.clear();
            self.active_game_name.push_str(game_name);
            self.active_backend = Some(decision.clone());
            self.active_binding.clear();
            self.active_binding.push_str(binding);
            if let Ok(mut live) = services.state.write() {
                live.game_appid = self.active_game.clone();
                live.game_name =
                    (!self.active_game_name.is_empty()).then(|| self.active_game_name.clone());
                live.input_binding = binding.to_owned();
                if let Some(tiers) = binding_tiers {
                    live.compatibility_tiers = tiers.clone();
                }
                live.output_backend = decision.route.label().to_owned();
                live.output_selection = decision.selection.label().to_owned();
                live.backend_reason = decision.reason.to_owned();
                if game_changed {
                    live.params = services
                        .store
                        .read()
                        .map(|s| s.effective(self.active_game.as_deref()))
                        .unwrap_or_default();
                }
                services.publish(&live, true);
            }
        }
    }

    pub(super) fn process_frame<W: Write>(
        &mut self,
        file: &mut W,
        frame: Frame,
        sample_now: Instant,
        services: &RuntimeServices,
    ) -> ControlFlow<()> {
        // A report can arrive after the adaptive direction deadline but
        // before the poll loop notices it. End the old epoch before accepting
        // this report, especially before a body packet renews last_body.
        if self.body_quat.is_some() {
            self.expire_direction_if_due(file, sample_now, services);
        }
        let motion = match frame {
            Frame::Foot {
                role,
                pos,
                idle,
                optical,
            } => {
                let channel = role.index();
                self.sensor_rates.observe(
                    if role == Role::Left {
                        Role::Left.index()
                    } else {
                        Role::Right.index()
                    },
                    sample_now,
                );
                self.observe_fitness(
                    Some((role, optical.filter(|_| pos.is_some() && !idle))),
                    sample_now,
                    services,
                );
                let optical_quality_supported = self.fitness_observer.optical_quality_supported();
                let shoe = if role == Role::Left {
                    &mut self.left_shoe
                } else {
                    &mut self.right_shoe
                };

                shoe.observe(
                    pos,
                    optical_contact_idle(idle, optical, optical_quality_supported),
                    sample_now,
                    &self.sensor_rates,
                    channel,
                );

                if pos.is_none() {
                    self.walking_haptics.suspend(file, sample_now);
                }

                // Publish shoe movement immediately without waiting for a direction
                // packet.
                self.body_quat
                    .filter(|_| {
                        sample_now.saturating_duration_since(self.last_body)
                            <= self
                                .sensor_rates
                                .freshness_window(Role::Direction.index(), sample_now)
                    })
                    .map(|quat| (quat, false))
            }
            Frame::Status {
                role,
                battery,
                firmware,
                charging,
                changed,
            } => {
                self.batteries[role.index()] = battery;
                self.battery_estimates[role.index()] =
                    self.battery_trackers[role.index()].observe(sample_now, battery);

                if role == Role::Direction {
                    self.direction_firmware = Some(firmware);
                }
                if changed {
                    self.reset_channel_assignment(file, sample_now, services);
                }
                if let Some(index) = match role {
                    Role::Left => Some(0),
                    Role::Right => Some(1),
                    Role::Direction => None,
                } {
                    let previous = self.fitness_charges[index].replace(charging);
                    if charging && previous != Some(true) {
                        self.fitness_observer.finish(services.fitness);
                    }
                }
                self.observe_fitness(None, sample_now, services);
                if let Ok(mut live) = services.state.write() {
                    live.battery = self.batteries[0];
                    live.fw = self.direction_firmware;
                    live.left_battery = self.batteries[1];
                    live.right_battery = self.batteries[2];
                    live.battery_estimates = self.battery_estimates;
                    if changed {
                        live.connected = false;
                        live.phase = ReceiverPhase::Identifying;
                        live.status = "Identifying sensor channels".into();
                        live.left_ready = false;
                        live.right_ready = false;
                        live.foot_l = [0, 0];
                        live.foot_r = [0, 0];
                        live.grounded_l = false;
                        live.grounded_r = false;
                        live.sensor_rate_hz = [0; 3];
                        live.motion_rate_hz = 0;
                        live.output_rate_hz = 0;
                        live.clear_motion_display();
                    }

                    services.publish(&live, changed);
                }

                None
            }
            Frame::Body {
                quat,
                recenter: physical_recenter,
            } => {
                if valid_quaternion(quat) {
                    self.sensor_rates
                        .observe(Role::Direction.index(), sample_now);
                    self.last_body = sample_now;
                    self.phase = ReceiverPhase::Streaming;
                    self.body_quat = Some(quat);
                } else {
                    self.body_quat = None;
                    self.sensor_rates = SensorRates::default();
                    self.motion_rate = RateMeter::default();
                }

                self.observe_fitness(None, sample_now, services);
                Some((quat, physical_recenter))
            }
            Frame::Other => None,
        };

        if let Some((quat, physical_recenter)) = motion {
            return self.process_motion(file, sample_now, quat, physical_recenter, services);
        }

        ControlFlow::Continue(())
    }

    pub(super) fn observe_fitness(
        &mut self,
        foot: Option<(Role, Option<crate::sensors::OpticalReading>)>,
        at: Instant,
        services: &RuntimeServices,
    ) {
        let body_ready = self.body_quat.is_some()
            && at.saturating_duration_since(self.last_body)
                <= self
                    .sensor_rates
                    .freshness_window(Role::Direction.index(), at);
        self.fitness_observer.observe(
            foot,
            fitness_observer::Observation {
                at,
                body_ready,
                shoe_freshness: [
                    self.sensor_rates.freshness_window(Role::Left.index(), at),
                    self.sensor_rates.freshness_window(Role::Right.index(), at),
                ],
                charges: self.fitness_charges,
                heading: self
                    .body_quat
                    .filter(|_| body_ready)
                    .map(movement::quaternion_heading),
            },
            services.fitness,
        );
        if let Ok(mut live) = services.state.write() {
            live.fitness = self.fitness_observer.telemetry();
        }
    }

    pub(super) fn reset_motion_epoch<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.fitness_observer.finish(services.fitness);
        self.sensor_rates = SensorRates::default();
        self.motion_rate = RateMeter::default();
        self.body_quat = None;
        self.left_shoe = ShoeReading::default();
        self.right_shoe = ShoeReading::default();
        self.walking_haptics.suspend(file, now);
        self.model.reset_motion();
        services.output.neutral();
    }

    pub(super) fn reset_channel_assignment<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.reset_motion_epoch(file, now, services);
        self.low_rate_recovery.reset();
        self.restart_requested = false;

        if let Ok(mut c) = services.calibration.lock() {
            c.invalidate("Sensor channel assignment changed during calibration. Retry once all sensors are ready.");
        }

        self.phase = ReceiverPhase::Identifying;
    }

    pub(super) fn take_stream_restart_request(&mut self) -> bool {
        std::mem::take(&mut self.restart_requested)
    }

    /// Stop the degraded BLE sensor stream, neutralize motion and invalidate
    /// only an in-progress calibration. The reader then replays the receiver
    /// INIT sequence and restarts streaming so sensors reconnect at their
    /// normal connection interval. Saved personal calibration is untouched.
    pub(super) fn begin_stream_restart<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.reset_motion_epoch(file, now, services);
        self.restart_requested = false;
        if let Ok(mut c) = services.calibration.lock() {
            c.invalidate(
                "Receiver stream restarted to recover slow sensor links. Retry once all sensors are ready.",
            );
        }
        self.receiver_restarts = self.receiver_restarts.saturating_add(1);
        self.decoder = self.receiver_pid.and_then(Decoder::for_receiver);
        self.phase = ReceiverPhase::Identifying;
        self.last_body = now;
        self.low_rate_recovery.after_recovery();
        if let Ok(mut live) = services.state.write() {
            let fitness = self.fitness_observer.telemetry();
            live.clear_sensor_display(
                ReceiverPhase::Identifying,
                "Restoring sensor link · slow reports",
                fitness,
            );
            live.receiver_restarts = self.receiver_restarts;
            services.publish(&live, true);
        }
    }

    pub(super) fn sample_at(&mut self, sample_now: Instant, quat: [f64; 4]) -> Sample {
        let fresh = |last: Option<Instant>, channel| {
            last.is_some_and(|t| {
                sample_now.saturating_duration_since(t)
                    <= self.sensor_rates.freshness_window(channel, sample_now)
            })
        };
        // An expired reading retains its report timestamp for reacquisition
        // accounting, but it cannot become ready without a new position.
        let left_ready = self.left_shoe.position.is_some()
            && fresh(self.left_shoe.last_report, Role::Left.index());
        let right_ready = self.right_shoe.position.is_some()
            && fresh(self.right_shoe.last_report, Role::Right.index());

        if !left_ready {
            self.left_shoe.expire_measurement();
        }
        if !right_ready {
            self.right_shoe.expire_measurement();
        }

        Sample {
            time: sample_now,
            q: quat,
            // Keep raw positions for diagnostics, but a rejected optical
            // report must not become slide evidence during running flight.
            left: self
                .left_shoe
                .position
                .filter(|_| self.left_shoe.contact_reports > 0),
            right: self
                .right_shoe
                .position
                .filter(|_| self.right_shoe.contact_reports > 0),
            gl: self.left_shoe.grounded,
            gr: self.right_shoe.grounded,
            fresh_left: left_ready,
            fresh_right: right_ready,
        }
    }

    pub(super) fn observe_calibration(
        &mut self,
        sample: Sample,
        gait_contact: [bool; 2],
        calibration: &Mutex<Capture>,
    ) -> bool {
        let muted = calibration
            .lock()
            .map(|mut c| c.observe(sample, gait_contact))
            .unwrap_or(true);
        if self.calibration_muted && !muted {
            // The display model runs during capture, but its speed, cruise,
            // stride and sprint state must never carry into gameplay.
            self.model.reset_motion();
        }
        self.calibration_muted = muted;
        muted
    }

    pub(super) fn runtime_recenter_request(&mut self, muted: bool, hmd: Option<f32>) -> bool {
        if self.replay_mode || self.replay_xr_recenter {
            let consumed = !muted && hmd.is_some() && self.replay_xr_recenter;
            if consumed {
                self.replay_xr_recenter = false;
            }

            return consumed;
        }

        self.recenter_requests.take_if_allowed(muted, hmd)
    }
}

impl SensorSession {
    pub(super) fn process_motion<W: Write>(
        &mut self,
        file: &mut W,
        sample_now: Instant,
        quat: [f64; 4],
        physical_recenter: bool,
        services: &RuntimeServices,
    ) -> ControlFlow<()> {
        let params = services
            .store
            .read()
            .map(|s| s.effective(self.active_game.as_deref()))
            .unwrap_or_default();
        let sample = self.sample_at(sample_now, quat);
        let left_ready = sample.fresh_left;
        let right_ready = sample.fresh_right;
        let gait_contact = [
            left_ready && self.left_shoe.contact_reports >= CONTACT_CONFIRM_REPORTS,
            right_ready && self.right_shoe.contact_reports >= CONTACT_CONFIRM_REPORTS,
        ];
        let muted = self.observe_calibration(sample, gait_contact, services.calibration);
        if muted {
            services.output.neutral();
        }

        if !valid_quaternion(quat) {
            self.phase = ReceiverPhase::InvalidOrientation;
            self.reset_motion_epoch(file, sample_now, services);

            if let Ok(mut live) = services.state.write() {
                live.clear_sensor_display(
                    ReceiverPhase::InvalidOrientation,
                    "Invalid direction sensor orientation",
                    self.fitness_observer.telemetry(),
                );
                sync_haptics(&mut live, &self.walking_haptics);
                services.publish(&live, true);
            }

            return ControlFlow::Break(());
        }
        // Only valid direction reports renew orientation freshness; shoe
        // reports reuse it.
        if !left_ready && !right_ready {
            self.model.reset_motion();
        }

        // Responsive contact requires consecutive valid, non-idle reports,
        // independently of the legacy confidence filter.
        let motion_sample = if movement::PaceModel::from_param(params.pace_model).is_driven() {
            Sample {
                gl: gait_contact[0],
                gr: gait_contact[1],
                ..sample
            }
        } else {
            sample
        };
        self.model.update_at(&motion_sample, &params);
        self.motion_rate.observe(sample_now);
        let pose = if self.replay_mode {
            PoseReadout {
                yaw: self.replay_hmd.flatten(),
                recenter: false,
            }
        } else {
            self.hmd_reader.poll_paths(
                Path::new(POSE_OPENXR_PATH),
                Path::new(POSE_OPENVR_PATH),
                sample_now,
            )
        };
        let hmd = pose.yaw;
        self.recenter_requests.observe(pose.recenter);
        // Starting calibration can race with motion processing after the
        // capture observation. Serialize the final output decision with
        // begin/cancel/finish, and keep a report muted if either check saw
        // an active capture.
        let capture = services.calibration.lock();
        let muted = muted || capture.as_ref().map_or(true, |c| c.run.is_some());
        self.calibration_muted |= muted;
        self.walking_haptics.observe(
            file,
            &sample,
            haptics::level(params.walking_vibration),
            params.deadzone,
            muted,
        );
        if services.recorder.is_some() && self.recorded_hmd != Some(hmd) {
            self.recorded_hmd = Some(hmd);
            services.record(sample_now, replay::InputEvent::Hmd { yaw: hmd });
        }
        let ui_pending = services.recenter.load(Ordering::Acquire);
        let runtime_recenter = self.runtime_recenter_request(muted, hmd);
        let recentered = self.apply_recenter(
            physical_recenter,
            muted,
            hmd,
            services.recenter,
            runtime_recenter,
        );
        if recentered && !physical_recenter {
            if ui_pending {
                services.record(
                    sample_now,
                    replay::InputEvent::Recenter {
                        source: replay::RecenterSource::Ui,
                    },
                );
            } else if runtime_recenter {
                services.record(
                    sample_now,
                    replay::InputEvent::Recenter {
                        source: replay::RecenterSource::Xr,
                    },
                );
            }
        }

        let movement_muted = muted || (!left_ready && !right_ready);
        let (stick_x, stick_y) = if movement_muted {
            (0.0, 0.0)
        } else {
            self.model.stick_for_game(hmd.map(f64::from), &params)
        };

        if movement_muted {
            services.output.neutral();
        } else {
            let expires = motion_expiry(
                &self.sensor_rates,
                sample_now,
                self.last_body,
                [
                    (left_ready, self.left_shoe.last_report),
                    (right_ready, self.right_shoe.last_report),
                ],
            );
            services.output.submit(MotionTarget {
                at: sample_now,
                expires,
                x: stick_x,
                y: stick_y,
                sprint: self.model.sprinting,
                refresh_hz: params.refresh_hz(),
            });
        }
        drop(capture);

        // The shared LiveState is a display snapshot, not an input to the
        // movement model, calibration, output mailbox or fitness journal.
        // Keep safety/UI transitions immediate, including the updater's motion
        // gate. Build the expensive snapshot only at display cadence otherwise.
        let Ok(mut shared) = services.state.write() else {
            return ControlFlow::Continue(());
        };
        let flags = MotionDisplayFlags {
            ready: [left_ready, right_ready],
            moving: self.model.moving,
            sprinting: self.model.sprinting,
            neutral: stick_x as f32 == 0.0 && stick_y as f32 == 0.0,
            hmd_available: hmd.is_some(),
        };
        let haptics_changed = sync_haptics(&mut shared, &self.walking_haptics);
        let urgent =
            recentered || haptics_changed || flags.changed(&shared) || shared.params != params;
        if !display_due(self.last_display, sample_now, urgent) {
            return ControlFlow::Continue(());
        }

        let mut status_buffer = std::mem::take(&mut shared.status);
        status_buffer.clear();
        status_buffer.push_str("Streaming");
        let output_backend = std::mem::take(&mut shared.output_backend);
        let output_selection = std::mem::take(&mut shared.output_selection);
        let backend_reason = std::mem::take(&mut shared.backend_reason);
        let input_binding = std::mem::take(&mut shared.input_binding);
        let compatibility_tiers = std::mem::take(&mut shared.compatibility_tiers);
        let live = LiveState {
            connected: true,
            status: status_buffer,
            phase: self.phase,
            speed: self.model.out_speed,
            heading: self.model.heading,
            direction: self.model.direction,
            cadence_spm: (self.model.cadence * 60.0).round() as u32,
            fitness: self.fitness_observer.telemetry(),
            sensor_rate_hz: self.sensor_rates.snapshot(sample_now),
            motion_rate_hz: self.motion_rate.hz(sample_now),
            output_rate_hz: services.output.hz(),
            movement_expiries: services.output.movement_expiries(),
            receiver_restarts: self.receiver_restarts,
            moving: self.model.moving,
            sprinting: self.model.sprinting,
            foot_l: self.left_shoe.position.unwrap_or((0, 0)).into(),
            foot_r: self.right_shoe.position.unwrap_or((0, 0)).into(),
            grounded_l: motion_sample.gl,
            grounded_r: motion_sample.gr,
            battery: self.batteries[0],
            fw: self.direction_firmware,
            left_battery: self.batteries[1],
            right_battery: self.batteries[2],
            battery_estimates: self.battery_estimates,
            left_ready,
            right_ready,
            hr: None,
            hmd_yaw: hmd,
            stick: [stick_x as f32, stick_y as f32],
            recenter_seq: self.model.recenter_seq,
            cal_offset: self.model.cal_heading,
            cal_hmd_offset: self.model.cal_hmd,
            haptics_supported: self.walking_haptics.supported(),
            haptics_level: self.walking_haptics.active_level(),
            haptics_error: shared.haptics_error.clone(),
            game_appid: self.active_game.clone(),
            game_name: (!self.active_game_name.is_empty()).then(|| self.active_game_name.clone()),
            output_backend,
            output_selection,
            backend_reason,
            input_binding,
            compatibility_tiers,
            params,
        };

        *shared = live;
        self.last_display = Some(sample_now);
        services.publish(&shared, urgent);
        ControlFlow::Continue(())
    }

    pub(super) fn apply_recenter(
        &mut self,
        physical_recenter: bool,
        muted: bool,
        hmd: Option<f32>,
        recenter: &AtomicBool,
        runtime_recenter: bool,
    ) -> bool {
        let ui_recenter = !muted && recenter.swap(false, Ordering::AcqRel);
        let recentered = !muted && (physical_recenter || ui_recenter || runtime_recenter);

        if recentered {
            let source = if physical_recenter {
                "physical button"
            } else if ui_recenter {
                "UI"
            } else {
                "OpenXR"
            };
            self.model.recenter(hmd.map(f64::from));
            eprintln!(
                "Recenter acknowledged ({source}): sequence {}, body {:.2}°, headset {:?}",
                self.model.recenter_seq, self.model.cal_heading, self.model.cal_hmd
            );
        } else if !muted && self.model.recenter_seq != 0 && self.model.cal_hmd.is_none() {
            // A body-only recenter can precede the first tracked headset pose.
            // Anchor its first yaw at zero relative offset so there is no snap.
            // Later head turns must still be compensated in head-relative games.
            self.model.cal_hmd = hmd.filter(|v| v.is_finite()).map(f64::from);
        }

        recentered
    }

    pub(super) fn disconnect<W: Write>(
        &mut self,
        file: &mut W,
        reason: &str,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.walking_haptics.disconnect(file, now);
        self.fitness_observer.end_receiver(services.fitness);
        services.output.neutral();
        self.recenter_requests.clear();

        self.body_quat = None;
        self.left_shoe = ShoeReading::default();
        self.right_shoe = ShoeReading::default();
        self.fitness_charges = [None; 2];
        self.model.reset_motion();
        self.decoder = None;
        self.sensor_rates = SensorRates::default();
        self.motion_rate = RateMeter::default();
        self.low_rate_recovery.reset();
        self.restart_requested = false;
        self.receiver_pid = None;
        self.batteries = [None; 3];
        self.battery_estimates = [crate::battery::Estimate::default(); 3];
        for tracker in &mut self.battery_trackers {
            tracker.disconnect();
        }

        self.direction_firmware = None;
        self.phase = ReceiverPhase::Reconnecting;
        if let Ok(mut c) = services.calibration.lock() {
            c.invalidate("Receiver disconnected during calibration.");
        }
        if let Ok(mut live) = services.state.write() {
            let params = live.params.clone();
            let game_appid = live.game_appid.clone();
            let game_name = live.game_name.clone();
            let output_backend = live.output_backend.clone();
            let output_selection = live.output_selection.clone();
            let backend_reason = live.backend_reason.clone();
            let input_binding = live.input_binding.clone();
            let compatibility_tiers = live.compatibility_tiers.clone();
            *live = LiveState {
                status: format!("Receiver disconnected ({reason}) · reconnecting"),
                phase: ReceiverPhase::Reconnecting,
                params,
                game_appid,
                game_name,
                output_backend,
                output_selection,
                backend_reason,
                input_binding,
                compatibility_tiers,
                fitness: self.fitness_observer.telemetry(),
                receiver_restarts: self.receiver_restarts,
                recenter_seq: self.model.recenter_seq,
                cal_offset: self.model.cal_heading,
                cal_hmd_offset: self.model.cal_hmd,
                ..LiveState::default()
            };
            services.publish(&live, true);
        }
    }

    pub(super) fn expire_direction_if_due<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        if now.saturating_duration_since(self.last_body)
            > self
                .sensor_rates
                .freshness_window(Role::Direction.index(), now)
            && !matches!(
                self.phase,
                ReceiverPhase::Waiting
                    | ReceiverPhase::InvalidOrientation
                    | ReceiverPhase::Reconnecting
                    | ReceiverPhase::Stopped
            )
        {
            self.phase = ReceiverPhase::Waiting;
            self.reset_motion_epoch(file, now, services);
            for tracker in &mut self.battery_trackers {
                tracker.disconnect();
            }

            if let Ok(mut live) = services.state.write() {
                live.clear_sensor_display(
                    ReceiverPhase::Waiting,
                    "Waiting for sensor signal",
                    self.fitness_observer.telemetry(),
                );
                services.publish(&live, true);
            }
        }
    }

    pub(super) fn finish_iteration<W: Write>(&mut self, file: &mut W, services: &RuntimeServices) {
        let now = Instant::now();
        self.finish_iteration_at(file, now, services);
    }

    pub(super) fn finish_iteration_at<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.expire_direction_if_due(file, now, services);
        self.walking_haptics.tick(file, now);
        if !self.replay_mode
            && !self.restart_requested
            && self
                .low_rate_recovery
                .observe(self.sensor_rates.snapshot(now), now)
        {
            self.restart_requested = true;
        }

        if let Ok(mut live) = services.state.write()
            && sync_haptics(&mut live, &self.walking_haptics)
        {
            services.publish(&live, true);
        }
    }

    pub(super) fn shutdown<W: Write>(
        &mut self,
        reader: Option<&mut W>,
        now: Instant,
        mut wait: impl FnMut(Duration),
        services: &RuntimeServices,
    ) {
        self.phase = ReceiverPhase::Stopped;
        self.fitness_observer.finish(services.fitness);
        services.output.neutral();

        if let Ok(mut live) = services.state.write() {
            live.connected = false;
            live.sensor_rate_hz = [0; 3];
            live.motion_rate_hz = 0;
            live.output_rate_hz = 0;
            live.clear_motion_display();
            live.left_ready = false;
            live.right_ready = false;
            live.grounded_l = false;
            live.grounded_r = false;
            live.fitness = self.fitness_observer.telemetry();
            live.phase = ReceiverPhase::Stopped;
            live.status = "Stopping receiver".into();
            services.publish(&live, true);
        }
        if let Some(file) = reader {
            self.walking_haptics.shutdown(file, now);
            let (sleep_result, stop_result) =
                send_shutdown_commands(file, || wait(Duration::from_millis(100)));
            wait(Duration::from_secs(5));

            if let Ok(mut live) = services.state.write() {
                live.connected = false;
                live.output_rate_hz = 0;
                live.status = shutdown_status(&sleep_result, &stop_result);
                sync_haptics(&mut live, &self.walking_haptics);
                services.publish(&live, true);
            }
        } else if let Ok(mut live) = services.state.write() {
            live.connected = false;
            live.output_rate_hz = 0;
            live.status = shutdown_status(
                &Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "receiver was not open; SLEEP was not sent",
                )),
                &Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "receiver was not open; STOP was not sent",
                )),
            );
            sync_haptics(&mut live, &self.walking_haptics);
            services.publish(&live, true);
        }
    }
}

#[cfg(test)]
mod game_scan_tests {
    use super::*;

    fn game(appid: &str, revision: &str) -> Game {
        Game {
            appid: appid.into(),
            name: format!("Game {appid}"),
            install_dir: format!("Game{appid}"),
            library: PathBuf::from("/games"),
            revision: revision.into(),
        }
    }

    #[test]
    fn inventory_refresh_detects_install_update_and_removal() {
        let initial = vec![game("1", "1:1")];
        assert!(!inventory_changed(&initial, &initial));
        assert!(inventory_changed(&initial, &[game("1", "1:2")]));
        assert!(inventory_changed(
            &initial,
            &[game("1", "1:1"), game("2", "1:1")]
        ));
        assert!(inventory_changed(&initial, &[]));
    }

    #[test]
    fn game_scan_publishes_custom_game_name_without_steam_inventory() {
        let games = Arc::new(RwLock::new(Vec::new()));
        let custom = Arc::new(RwLock::new(Some(ActiveCustom {
            id: "custom:test".into(),
            name: "Custom Test Game".into(),
            executable: PathBuf::from("/opt/games/test"),
        })));
        let bindings = Arc::new(Mutex::new(backend::bindings::BindingReport::disabled(
            "disabled in test",
        )));
        let scan = GameScan::new(games, custom, bindings);
        let deadline = Instant::now() + Duration::from_secs(1);
        while scan.current().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(scan.current().as_deref(), Some("custom:test"));
        assert_eq!(&*scan.game_name(), "Custom Test Game");
    }
}
