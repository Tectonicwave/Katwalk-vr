pub mod fitness_observer;
mod output;
mod pose;
pub mod replay;
#[cfg(test)]
use output::OutputMailbox;
use output::{MotionOutput, MotionTarget, StickOutput};
#[cfg(test)]
use pose::HmdYaw;
use pose::VrPoseReaders;
pub mod movement;
use movement::Model;

use crate::calibration::{Capture, Sample};
use crate::haptics::{self, WalkingHaptics};
use crate::sensors::{Decoder, Frame, HID_PAYLOAD_BYTES, HID_REPORT_BYTES, Role, valid_quaternion};
use crate::steam::{self, Game};
use crate::store::{Params, Store};
use serde::Serialize;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::ops::ControlFlow;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicU16;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

const UI_SNAPSHOT_PERIOD: Duration = Duration::from_millis(8);

// KatPoses shared-memory layout, matching the native ABI.
const POSE_FRAME_BYTES: usize = 168;
const POSE_SEQUENCE_BYTES: std::ops::Range<usize> = 0..4;
const POSE_VALID_BYTES: std::ops::Range<usize> = 4..8;
const POSE_HMD_YAW_BYTES: std::ops::Range<usize> = 160..164;
const POSE_OPENXR_PATH: &str = "/tmp/katwalk/poses";
const POSE_OPENVR_PATH: &str = "/tmp/katwalk/poses_openvr";
const POSE_STALE_AFTER: Duration = Duration::from_secs(2);
const RECENTER_NOTIFICATION_MAX_AGE: Duration = Duration::from_secs(2);
const _: () = {
    assert!(POSE_FRAME_BYTES == 168);
    assert!(POSE_SEQUENCE_BYTES.start == 0 && POSE_SEQUENCE_BYTES.end == 4);
    assert!(POSE_VALID_BYTES.start == 4 && POSE_VALID_BYTES.end == 8);
    assert!(POSE_HMD_YAW_BYTES.start == 160 && POSE_HMD_YAW_BYTES.end == 164);
};

mod devices;
use devices::*;
mod ipc;
use ipc::*;
mod receiver;
use receiver::*;
mod lifecycle;
mod session;
use session::*;
mod sensing;
use sensing::*;
mod state;
pub use state::*;

pub fn start(
    store: Arc<RwLock<Store>>,
    games: Arc<Vec<Game>>,
    custom_game: Arc<RwLock<Option<String>>>,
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
    games: Arc<Vec<Game>>,
    custom_game: Arc<RwLock<Option<String>>>,
    fitness_services: (Arc<Mutex<Capture>>, crate::fitness_journal::FitnessSink),
) {
    let (calibration, fitness) = fitness_services;
    let mut reader = None;
    let last_scan = Instant::now() - Duration::from_secs(10);
    let game_scan = GameScan::new(Arc::clone(&games), custom_game);
    let mut sensors = SensorSession::new();
    let last_poll = Instant::now();
    let output = StickOutput::new();
    let publisher = StatePublisher::new(PathBuf::from("/tmp/katwalk/state.json"));
    let recorder = std::env::var_os("KATWALK_REPLAY_RECORD").and_then(|path| {
        replay::ReplayRecorder::open(Path::new(&path))
            .map_err(|error| eprintln!("Replay recording unavailable: {error}"))
            .ok()
    });

    if let Ok(live) = state.read() {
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
        games: &games,
        calibration: &calibration,
        output: &output,
        publisher: Some(&publisher),
        fitness: Some(&fitness),
        recorder: recorder.as_ref(),
    };

    while !stop.load(Ordering::Acquire) {
        sensors.update_game(game_scan.current(), &services);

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

    if (
        live.haptics_supported,
        live.haptics_level,
        &live.haptics_error,
    ) == (supported, level, &fault)
    {
        return false;
    }
    live.haptics_supported = supported;
    live.haptics_level = level;
    live.haptics_error = fault;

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
