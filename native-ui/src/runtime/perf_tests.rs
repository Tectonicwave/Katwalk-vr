use super::pose::{HmdYaw, POSE_FRAME_BYTES, PoseFrame, VrPoseReaders};
use super::*;
use std::hint::black_box;
use std::os::unix::fs::FileExt;

fn cpu_time_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes into the initialized stack timespec.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) };
    assert_eq!(result, 0);
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

fn bench(name: &str, iterations: u64, mut f: impl FnMut()) {
    for _ in 0..(iterations / 10).max(1) {
        f();
    }
    let start = Instant::now();
    for _ in 0..iterations {
        f();
    }
    let elapsed = start.elapsed();
    println!(
        "{name}: {:.1} ns/iter ({iterations} iters, {:.1} ms total)",
        elapsed.as_nanos() as f64 / iterations as f64,
        elapsed.as_secs_f64() * 1000.0
    );
}

#[test]
#[ignore]
fn perf_report() {
    let status = [0x1f, 0x55, 0xaa, 0, 0, 0x32, 0, 2, 0, 0xf7, 0x1a, 0x05];
    let shoe = [
        0x1f, 0x55, 0xaa, 0, 0, 0x30, 1, 1, 0, 0x4e, 0x20, 0xf7, 0x1a, 0x05, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0, 0, 0, 0, 0,
    ];
    let body = [
        0x1f, 0x55, 0xaa, 0, 0, 0x30, 2, 4, 0xdc, 0xab, 0x1a, 0xf7, 0xe6, 0x41, 0x26,
    ];
    let mut decoder = Decoder::default();
    let _ = decoder.parse(&[0x1f, 0x55, 0xaa, 0, 0, 0x32, 0, 1, 0, 0x66, 0x51, 0x04]);
    let _ = decoder.parse(&status);
    let mut parsed = 0usize;
    bench("sensor_parse_shoe", 200_000, || {
        if let Some(frame) = decoder.parse(black_box(&shoe)) {
            parsed += usize::from(matches!(frame, Frame::Foot { .. }));
        }
    });
    black_box(parsed);
    let mut parsed = 0usize;
    bench("sensor_parse_body", 200_000, || {
        if let Some(frame) = decoder.parse(black_box(&body)) {
            parsed += usize::from(matches!(frame, Frame::Body { .. }));
        }
    });
    black_box(parsed);

    let store = Store::default();
    bench("store_effective", 200_000, || {
        black_box(store.effective(Some("123456")));
    });

    let live = LiveState {
        connected: true,
        status: "Streaming".into(),
        params: Params::default(),
        ..LiveState::default()
    };
    bench("live_state_clone", 100_000, || {
        black_box(live.clone());
    });
    bench("live_state_json", 20_000, || {
        black_box(serde_json::to_vec(&live).unwrap());
    });
    let dir = std::env::temp_dir().join(format!("katwalk-perf-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.json");
    bench("publish_state_file", 2_000, || {
        publish_state(&path, &live).unwrap();
    });
    fs::remove_dir_all(&dir).unwrap();

    let mut hmd_reader = HmdYaw::default();
    let mut pose_frame = PoseFrame {
        seq: 1,
        hmd_valid: true,
        yaw: 32.0,
        recenter_seq: 0,
    }
    .encode();
    let mut pose_seq = 1u32;
    let mut pose_time = Instant::now();
    assert_eq!(hmd_reader.observe(&pose_frame, pose_time).yaw, None);
    PoseFrame::update_progress(&mut pose_frame, 2, 1);
    let check = hmd_reader.observe(&pose_frame, pose_time + Duration::from_millis(11));
    assert_eq!(check.yaw, Some(32.0));
    assert!(check.recenter);
    let mut hmd_reader = HmdYaw::default();
    bench("pose_observe_recenter_scan", 200_000, || {
        pose_seq = pose_seq.wrapping_add(1);
        PoseFrame::update_progress(&mut pose_frame, pose_seq, pose_seq);
        pose_time += Duration::from_millis(11);
        black_box(hmd_reader.observe(black_box(&pose_frame), pose_time));
    });

    if Path::new("/tmp/katwalk/poses").exists() || Path::new("/tmp/katwalk/poses_openvr").exists() {
        let mut readers = VrPoseReaders::default();
        let now = Instant::now();
        bench("vr_pose_poll", 50_000, || {
            black_box(readers.poll_paths(
                Path::new(POSE_OPENXR_PATH),
                Path::new(POSE_OPENVR_PATH),
                black_box(now),
            ));
        });
    }

    bench("steam_scan", 50, || {
        black_box(steam::scan());
    });

    let dir = std::env::temp_dir().join(format!("katwalk-perf-session-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(dir.join("receiver-fixture"))
        .unwrap();
    let state = RwLock::new(LiveState::default());
    let store = RwLock::new(Store::default());
    let recenter = AtomicBool::new(false);
    let calibration = Mutex::new(Capture::default());
    let output = StickOutput {
        mailbox: Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new())),
        rate: Arc::new(AtomicU16::new(0)),
        worker: None,
    };
    let publisher = StatePublisher::new(dir.join("state.json"));
    let services = RuntimeServices {
        state: &state,
        store: &store,
        recenter: &recenter,
        games: &[],
        calibration: &calibration,
        output: &output,
        publisher: Some(&publisher),
        fitness: None,
        recorder: None,
    };
    let optical_reading = crate::sensors::OpticalReading {
        displacement: (10, 20),
        metadata: 0,
        quality: 60,
    };
    let mut session = SensorSession::new();
    let start = Instant::now();
    let mut frames = 0u64;
    let cpu_start = cpu_time_ns();
    for step in 0..20_000u64 {
        let at = start + Duration::from_millis(step * 11);
        let frame = if step % 2 == 0 {
            Frame::Body {
                quat: [1.0, 0.0, 0.0, 0.0],
                recenter: false,
            }
        } else {
            Frame::Foot {
                role: if (step / 2) % 2 == 0 {
                    Role::Left
                } else {
                    Role::Right
                },
                pos: Some((0, 600)),
                idle: false,
                optical: Some(optical_reading),
            }
        };
        session
            .process_frame(&mut file, frame, at, &services)
            .is_continue();
        frames += 1;
    }
    let cpu_elapsed = cpu_time_ns() - cpu_start;
    println!(
        "process_frame_cpu: {:.1} ns/frame ({frames} frames, {:.1} ms cpu)",
        cpu_elapsed as f64 / frames as f64,
        cpu_elapsed as f64 / 1.0e6
    );
    for (label, foot_only) in [("foot_only", true), ("body_only", false)] {
        let mut isolated = SensorSession::new();
        let mut cpu = 0u64;
        let start = Instant::now();
        let cpu_start = cpu_time_ns();
        for step in 0..20_000u64 {
            let at = start + Duration::from_millis(step * 11);
            let frame = if foot_only {
                Frame::Foot {
                    role: if step % 2 == 0 {
                        Role::Left
                    } else {
                        Role::Right
                    },
                    pos: Some((0, 600)),
                    idle: false,
                    optical: Some(optical_reading),
                }
            } else {
                Frame::Body {
                    quat: [1.0, 0.0, 0.0, 0.0],
                    recenter: false,
                }
            };
            isolated
                .process_frame(&mut file, frame, at, &services)
                .is_continue();
        }
        cpu += cpu_time_ns() - cpu_start;
        println!(
            "process_frame_{label}: {:.1} ns/frame",
            cpu as f64 / 20_000.0
        );
    }
    drop(publisher);
    fs::remove_dir_all(&dir).unwrap();

    let raw_dir = std::env::temp_dir().join(format!("katwalk-perf-raw-{}", std::process::id()));
    fs::create_dir_all(&raw_dir).unwrap();
    let raw_path = raw_dir.join("pose");
    fs::write(&raw_path, [0u8; POSE_FRAME_BYTES]).unwrap();
    let raw_file = fs::File::open(&raw_path).unwrap();
    let raw_fd = std::os::fd::AsRawFd::as_raw_fd(&raw_file);
    let mut buffer = [0u8; POSE_FRAME_BYTES];
    bench("raw_pread_168_x2", 200_000, || {
        // SAFETY: pread writes at most buffer.len() bytes into the initialized stack buffer.
        let first = unsafe { libc::pread(raw_fd, buffer.as_mut_ptr().cast(), buffer.len(), 0) };
        // SAFETY: pread writes at most buffer.len() bytes into the initialized stack buffer.
        let second = unsafe { libc::pread(raw_fd, buffer.as_mut_ptr().cast(), buffer.len(), 0) };
        black_box((first, second, buffer[0]));
    });
    let missing = std::ffi::CString::new(raw_dir.join("missing").to_str().unwrap()).unwrap();
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    bench("raw_lstat_missing", 200_000, || {
        // SAFETY: lstat writes into the provided uninitialized stat buffer.
        let result = unsafe { libc::lstat(missing.as_ptr(), stat.as_mut_ptr()) };
        black_box(result);
    });
    let missing_path = raw_dir.join("missing");
    bench("fs_symlink_metadata_missing", 200_000, || {
        black_box(fs::symlink_metadata(&missing_path).is_ok());
    });
    bench("raw_open_pread_close", 50_000, || {
        let file = fs::File::open(&raw_path).unwrap();
        file.read_exact_at(&mut buffer, 0).unwrap();
        black_box(file);
    });
    let payload = serde_json::to_vec(&live).unwrap();
    let temporary = raw_dir.join("state.tmp");
    let destination = raw_dir.join("state.json");
    bench("raw_atomic_publish", 2_000, || {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .unwrap();
        file.write_all(&payload).unwrap();
        drop(file);
        fs::rename(&temporary, &destination).unwrap();
    });
    fs::remove_dir_all(raw_dir).unwrap();

    let mut observer = fitness_observer::FitnessObserver::default();
    observer.begin_receiver(0x2f37, "serial");
    let reading = crate::sensors::OpticalReading {
        displacement: (10, 20),
        metadata: 0,
        quality: 60,
    };
    let t = Instant::now();
    let mut index = 0u64;
    bench("fitness_observe", 200_000, || {
        index += 1;
        observer.observe(
            Some((Role::Left, Some(reading))),
            fitness_observer::Observation {
                at: t + Duration::from_millis(index % 1000),
                body_ready: true,
                shoe_freshness: [SENSOR_FRESHNESS_DEFAULT; 2],
                charges: [Some(false); 2],
                heading: Some(0.0),
            },
            None,
        );
    });
}

#[test]
fn allocation_probe_detects_heap_allocation() {
    let (_, allocations) = crate::alloc_probe::count(|| {
        let bytes = vec![0u8; 64];
        std::hint::black_box(&bytes);
    });
    assert!(
        allocations > 0,
        "allocation probe did not detect a heap allocation"
    );
    let (_, clean) = crate::alloc_probe::count(|| {
        std::hint::black_box(1u64);
    });
    assert_eq!(clean, 0, "allocation probe reported a phantom allocation");
}

#[test]
fn snapshot_stack_bound_and_zero_allocation_report_path() {
    let live = LiveState::default();
    let dir = std::env::temp_dir().join(format!("katwalk-alloc-probe-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let path = dir.join("state.json");
    publish_state(&path, &live).unwrap();
    let (result, allocations) = crate::alloc_probe::count(|| publish_state(&path, &live));
    result.unwrap();
    let bytes = serde_json::to_vec(&live).unwrap();
    assert!(
        bytes.len() < 4096,
        "default snapshot must fit stack bound: {}",
        bytes.len()
    );
    assert_eq!(
        allocations, 0,
        "publish_state allocated on normal path: {allocations}"
    );
    // Oversized snapshots must fall back safely rather than truncate or panic.
    let huge = LiveState {
        status: "x".repeat(5000),
        ..LiveState::default()
    };
    publish_state(&path, &huge).unwrap();
    let round: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(round["status"].as_str().unwrap().len(), 5000);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn process_frame_allocations_are_zero() {
    let dir = std::env::temp_dir().join(format!("katwalk-frame-alloc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(dir.join("fixture"))
        .unwrap();
    let state = RwLock::new(LiveState::default());
    let store = RwLock::new(Store::default());
    let recenter = AtomicBool::new(false);
    let calibration = Mutex::new(Capture::default());
    let output = StickOutput {
        mailbox: Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new())),
        rate: Arc::new(AtomicU16::new(0)),
        worker: None,
    };
    let services = RuntimeServices {
        state: &state,
        store: &store,
        recenter: &recenter,
        games: &[],
        calibration: &calibration,
        output: &output,
        publisher: None,
        fitness: None,
        recorder: None,
    };
    let mut session = SensorSession::new();
    let start = Instant::now();
    let _ = session.process_frame(
        &mut file,
        Frame::Foot {
            role: Role::Left,
            pos: Some((0, 600)),
            idle: false,
            optical: None,
        },
        start,
        &services,
    );
    let (_, allocations) = crate::alloc_probe::count(|| {
        let _ = session.process_frame(
            &mut file,
            Frame::Foot {
                role: Role::Left,
                pos: Some((0, 600)),
                idle: false,
                optical: None,
            },
            start + Duration::from_millis(11),
            &services,
        );
    });
    assert_eq!(
        allocations, 0,
        "foot process_frame allocated: {allocations}"
    );
    let _ = session.process_frame(
        &mut file,
        Frame::Body {
            quat: [1.0, 0.0, 0.0, 0.0],
            recenter: false,
        },
        start + Duration::from_millis(22),
        &services,
    );
    let (_, allocations) = crate::alloc_probe::count(|| {
        let _ = session.process_frame(
            &mut file,
            Frame::Body {
                quat: [1.0, 0.0, 0.0, 0.0],
                recenter: false,
            },
            start + Duration::from_millis(33),
            &services,
        );
    });
    assert_eq!(
        allocations, 0,
        "body process_frame allocated: {allocations}"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn state_publisher_reuses_live_snapshot_buffers() {
    let source = LiveState {
        status: "x".repeat(5000),
        game_appid: Some("123456".into()),
        game_name: Some("A game".into()),
        haptics_error: Some("error".into()),
        ..LiveState::default()
    };
    let mut dest = LiveState::default();
    dest.clone_from(&source);
    let (_, allocations) = crate::alloc_probe::count(|| dest.clone_from(&source));
    assert_eq!(allocations, 0, "reused snapshot allocation: {allocations}");
    assert_eq!(dest.status, source.status);
    assert_eq!(dest.game_appid, source.game_appid);
    assert_eq!(dest.game_name, source.game_name);
    assert_eq!(dest.haptics_error, source.haptics_error);
}

#[test]
fn calibrated_movement_steady_state_has_zero_allocations() {
    use crate::runtime::movement::Model;
    let params = Params {
        pace_model: 1.0,
        speed_scale: 0.6,
        pace_cadence_weight: 1.0,
        pace_cadence_floor: 1.0,
        pace_cadence_gate: 0.8,
        sprint_reference_scale: 0.8,
        sprint_classifier_enabled: 1.0,
        sprint_speed_mid: 2.5,
        sprint_speed_weight: 1.0,
        sprint_cadence_mid: 2.0,
        sprint_cadence_weight: 1.0,
        sprint_classifier_floor: 0.5,
        ..Params::default()
    };
    let start = Instant::now();
    let sample = |ms: u64| Sample {
        time: start + Duration::from_millis(ms),
        q: [1.0, 0.0, 0.0, 0.0],
        left: Some((0, 1800)),
        right: Some((0, 1500)),
        gl: (ms / 250).is_multiple_of(2),
        gr: !(ms / 250).is_multiple_of(2),
        fresh_left: true,
        fresh_right: true,
    };
    let mut model = Model::default();
    for ms in (0..4000).step_by(11) {
        model.update_at(&sample(ms), &params);
    }
    let (_, allocations) = crate::alloc_probe::count(|| {
        for ms in (4000..4400).step_by(11) {
            model.update_at(&sample(ms), &params);
        }
    });
    assert_eq!(
        allocations, 0,
        "calibrated steady-state movement allocated: {allocations}"
    );
}
