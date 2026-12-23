use super::*;
use std::hint::black_box;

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
        publisher: &publisher,
        fitness: None,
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
    drop(publisher);
    fs::remove_dir_all(&dir).unwrap();

    let mut observer = fitness_observer::FitnessObserver::default();
    observer.set_supported(true);
    observer.set_identity(0x2f37, "serial");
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
