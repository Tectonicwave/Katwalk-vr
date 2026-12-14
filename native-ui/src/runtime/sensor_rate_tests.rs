use super::*;

fn measure(period: Duration, count: usize) -> u16 {
    let start = Instant::now();
    let mut meter = RateMeter::default();

    for index in 0..count {
        meter.observe(start + period * index as u32);
    }

    meter.hz(start + period * (count.saturating_sub(1) as u32))
}

#[test]
fn estimates_90_133_and_1000_hz_streams() {
    assert_eq!(measure(Duration::from_micros(11_000), 90), 91);
    assert_eq!(measure(Duration::from_micros(7_500), 134), 133);
    assert_eq!(measure(Duration::from_millis(1), 1_001), 1_000);
}

#[test]
fn stale_sensor_stream_reports_zero_hz() {
    let start = Instant::now();
    let mut meter = RateMeter::default();

    for index in 0..=20 {
        meter.observe(start + Duration::from_millis(index * 10));
    }

    let last = start + Duration::from_millis(200);

    assert_eq!(meter.hz(last), 100);
    assert_eq!(meter.hz(last + Duration::from_millis(251)), 0);
}

fn target(at: Instant, x: f64, y: f64) -> MotionTarget {
    MotionTarget {
        at,
        expires: at + Duration::from_millis(45),
        x,
        y,
        sprint: false,
        refresh_hz: Some(1000),
    }
}

#[test]
fn responsive_contact_requires_two_consecutive_valid_reports() {
    let mut count = next_contact(0, true);

    assert_eq!(count, 1);

    count = next_contact(count, true);

    assert_eq!(count, 2);
    assert_eq!(next_contact(count, false), 0);
    assert_eq!(next_contact(255, true), 255);
}

#[test]
fn shoe_reading_expires_without_forgetting_last_report() {
    let start = Instant::now();
    let mut shoe = ShoeReading::default();
    let rates = SensorRates::default();
    let channel = Role::Left.index();
    let position = Some((120, 300));

    shoe.observe(position, false, start, &rates, channel);
    shoe.observe(
        position,
        false,
        start + Duration::from_millis(10),
        &rates,
        channel,
    );
    assert_eq!(shoe.contact_reports, 2);
    assert_eq!(shoe.position, position);
    assert!(shoe.confidence > 0.0);

    shoe.expire_measurement();

    assert_eq!(shoe.position, None);
    assert_eq!(shoe.last_report, Some(start + Duration::from_millis(10)));
    assert_eq!(shoe.contact_reports, 0);
    assert_eq!(shoe.confidence, 0.0);
    assert!(!shoe.grounded);

    shoe.observe(
        position,
        false,
        start + Duration::from_millis(100),
        &rates,
        channel,
    );
    assert_eq!(shoe.contact_reports, 1);
}

#[test]
fn shoe_reacquisition_does_not_inherit_expired_contact_confidence() {
    let start = Instant::now();
    let mut shoe = ShoeReading::default();
    let rates = SensorRates::default();
    let channel = Role::Left.index();
    for i in 0..10 {
        shoe.observe(
            Some((0, 500)),
            false,
            start + Duration::from_millis(11 * i),
            &rates,
            channel,
        );
    }
    assert!(shoe.grounded);
    assert!(shoe.confidence > 0.8);

    // No intervening sample_at/expire call: the arriving report itself must
    // discard stale confidence before accepting new contact.
    let reacquired = start + Duration::from_millis(200);
    shoe.observe(Some((0, 500)), false, reacquired, &rates, channel);
    assert!(!shoe.grounded);
    assert!((shoe.confidence - 0.2).abs() < 1e-12);
    assert_eq!(shoe.contact_reports, 1);
    assert_eq!(shoe.last_report, Some(reacquired));

    shoe.observe(
        Some((0, 500)),
        false,
        reacquired + Duration::from_millis(11),
        &rates,
        channel,
    );
    assert_eq!(shoe.contact_reports, CONTACT_CONFIRM_REPORTS);
}

#[test]
fn shoe_reading_invalid_report_clears_timestamp_and_contact() {
    let start = Instant::now();
    let mut shoe = ShoeReading::default();
    let rates = SensorRates::default();
    let channel = Role::Right.index();
    let position = Some((120, 300));

    for step in 0..6 {
        shoe.observe(
            position,
            false,
            start + Duration::from_millis(step * 10),
            &rates,
            channel,
        );
    }

    assert!(shoe.grounded);
    assert_eq!(shoe.contact_reports, 6);

    shoe.observe(
        position,
        true,
        start + Duration::from_millis(60),
        &rates,
        channel,
    );
    assert!(!shoe.grounded);
    assert_eq!(shoe.contact_reports, 0);
    assert_eq!(shoe.position, position);

    shoe.observe(
        None,
        false,
        start + Duration::from_millis(70),
        &rates,
        channel,
    );
    assert_eq!(shoe.position, None);
    assert_eq!(shoe.last_report, None);
    assert_eq!(shoe.confidence, 0.0);
    assert_eq!(shoe.contact_reports, 0);
}

#[test]
fn c2_optical_quality_admission_retains_transport_but_rejects_motion() {
    let start = Instant::now();
    let mut shoe = ShoeReading::default();
    let rates = SensorRates::default();
    let channel = Role::Left.index();
    let displacement = (600, -1200);
    let position = Some(displacement);
    let reading = |quality, metadata| {
        Some(crate::sensors::OpticalReading {
            displacement,
            metadata,
            quality,
        })
    };

    for i in 0..6 {
        shoe.observe(
            position,
            optical_contact_idle(false, reading(60, 0), true),
            start + Duration::from_millis(11 * i),
            &rates,
            channel,
        );
    }
    assert!(shoe.grounded);
    assert_eq!(shoe.contact_reports, 6);

    // One bad report must not renew either movement contact path.
    let bad_at = start + Duration::from_millis(66);
    shoe.observe(
        position,
        optical_contact_idle(false, reading(24, 0), true),
        bad_at,
        &rates,
        channel,
    );
    assert_eq!(shoe.position, position);
    assert_eq!(shoe.last_report, Some(bad_at));
    assert_eq!(shoe.contact_reports, 0);
    assert!(!shoe.grounded);

    // Restore normal two-report admission at the native threshold.
    for i in 7..=8 {
        shoe.observe(
            position,
            optical_contact_idle(false, reading(25, 0), true),
            start + Duration::from_millis(11 * i),
            &rates,
            channel,
        );
        assert_eq!(shoe.contact_reports, (i - 6) as u8);
    }
    shoe.observe(
        position,
        optical_contact_idle(false, None, true),
        start + Duration::from_millis(99),
        &rates,
        channel,
    );
    assert_eq!(shoe.contact_reports, 0);
    assert!(!shoe.grounded);

    // Distinguish native little-endian metadata exclusion from legacy idle bytes.
    assert!(optical_contact_idle(
        false,
        reading(100, i16::from_le_bytes([0x20, 0x4e])),
        true
    ));
    assert!(!optical_contact_idle(
        false,
        reading(100, i16::from_le_bytes([0x4e, 0x20])),
        true
    ));
    assert!(optical_contact_idle(
        true,
        reading(100, i16::from_le_bytes([0x4e, 0x20])),
        true
    ));
    shoe.observe(
        None,
        optical_contact_idle(false, reading(100, 0), true),
        start + Duration::from_millis(121),
        &rates,
        channel,
    );
    assert!(shoe.position.is_none());
    assert!(shoe.last_report.is_none());

    // Preserve other receiver formats' pre-existing contact admission.
    assert!(!optical_contact_idle(false, None, false));
    assert!(!optical_contact_idle(false, reading(0, 0x4e20), false));
    assert!(optical_contact_idle(true, None, false));
    shoe.observe(
        position,
        optical_contact_idle(false, None, false),
        start + Duration::from_millis(132),
        &rates,
        channel,
    );
    assert_eq!(shoe.contact_reports, 1);
}

#[test]
fn receiver_session_invalid_orientation_reassignment_and_disconnect_neutralize() {
    let dir = std::env::temp_dir().join(format!("katwalk-session-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(dir.join("receiver-fixture"))
        .unwrap();
    let state = RwLock::new(LiveState {
        connected: true,
        status: "Streaming".into(),
        stick: [0.3, 0.5],
        moving: true,
        sprinting: true,
        ..LiveState::default()
    });
    let store = RwLock::new(Store::default());
    let recenter = AtomicBool::new(true);
    let calibration = Mutex::new(Capture::default());
    calibration.lock().unwrap().begin(0);
    let output = StickOutput {
        mailbox: Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new())),
        rate: Arc::new(AtomicU16::new(700)),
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

    let mut session = SensorSession::new();
    let last_body = session.last_body;
    session.body_quat = Some([1.0, 0.0, 0.0, 0.0]);
    session.model.recenter(Some(30.0));
    session.left_shoe.position = Some((100, 200));
    session.left_shoe.last_report = Some(last_body);

    let result = session.process_frame(
        &mut file,
        Frame::Body {
            quat: [0.0; 4],
            recenter: true,
        },
        last_body + Duration::from_millis(1),
        &services,
    );
    assert!(
        result.is_break(),
        "invalid orientation must skip the rest of the iteration"
    );
    assert_eq!(session.last_body, last_body);
    assert!(session.body_quat.is_none());
    assert_eq!(session.model.recenter_seq, 1);
    assert!(recenter.load(Ordering::Acquire));
    assert_eq!(output.hz(), 0);
    {
        let live = state.read().unwrap();
        assert!(!live.connected);
        assert_eq!(live.status, "Invalid direction sensor orientation");
        assert_eq!(live.stick, [0.0, 0.0]);
        assert!(!live.moving && !live.sprinting);
    }

    let result = session.process_frame(
        &mut file,
        Frame::Status {
            role: Role::Direction,
            battery: Some(80),
            firmware: 4,
            charging: false,
            changed: true,
        },
        last_body + Duration::from_millis(2),
        &services,
    );
    assert!(result.is_continue());
    assert!(session.left_shoe.position.is_none());
    assert!(session.left_shoe.last_report.is_none());
    assert!(session.right_shoe.position.is_none());
    assert_eq!(session.batteries[0], Some(80));
    assert_eq!(session.direction_firmware, Some(4));
    assert_eq!(session.model.recenter_seq, 1);
    {
        let live = state.read().unwrap();
        assert_eq!(live.status, "Identifying sensor channels");
        assert_eq!(live.battery, Some(80));
        assert!(!live.left_ready && !live.right_ready);
    }
    {
        let capture = calibration.lock().unwrap();
        let error =
            crate::calibration::fit(capture.run.as_ref().unwrap(), &Params::default()).unwrap_err();
        assert!(error.contains("Sensor channel assignment changed"));
    }

    state.write().unwrap().game_appid = Some("test-game".into());
    state.write().unwrap().params.speed_multiplier = 1.25;
    session.disconnect(&mut file, "fixture read error", &services);
    assert_eq!(session.batteries, [None; 3]);
    assert_eq!(session.direction_firmware, None);
    assert_eq!(session.model.recenter_seq, 1);
    {
        let live = state.read().unwrap();
        assert!(!live.connected);
        assert_eq!(
            live.status,
            "Receiver disconnected (fixture read error) · reconnecting"
        );
        assert_eq!(live.game_appid.as_deref(), Some("test-game"));
        assert_eq!(live.params.speed_multiplier, 1.25);
        assert_eq!(live.stick, [0.0, 0.0]);
    }

    drop(publisher);
    drop(file);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn state_publisher_flushes_latest_neutral_snapshot_on_shutdown() {
    let path = std::env::temp_dir().join(format!(
        "katwalk-state-test-{}/state.json",
        std::process::id()
    ));
    let publisher = StatePublisher::new(path.clone());
    let mut live = LiveState {
        connected: true,
        ..LiveState::default()
    };

    for i in 1..=1000 {
        live.recenter_seq = i;
        live.stick = [0.0, 0.5];
        publisher.submit(&live, false);
    }

    live.connected = false;
    live.stick = [0.0, 0.0];
    live.status = "Stopped".into();
    publisher.submit(&live, true);
    drop(publisher);
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();

    assert_eq!(json["recenter_seq"], 1000);
    assert_eq!(json["connected"], false);
    assert_eq!(json["stick"], serde_json::json!([0.0, 0.0]));
    assert_eq!(json["status"], "Stopped");

    fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn measured_output_never_extrapolates_at_any_rate() {
    let start = Instant::now();

    for rate in [None, Some(250), Some(500), Some(750), Some(1000)] {
        for (x, y) in [(0., 0.), (0., 0.45), (0.4, 0.), (0., -0.4)] {
            let target = MotionTarget {
                refresh_hz: rate,
                ..target(start, x, y)
            };

            for ms in 0..45 {
                assert_eq!(
                    target.value(start + Duration::from_millis(ms)),
                    (x, y, false)
                );
            }

            assert_eq!(target.value(target.expires), (0., 0., false));
        }
    }
}

#[test]
fn responsive_worker_writes_only_on_new_reports_or_expiry() {
    let path = std::env::temp_dir().join(format!("katwalk-responsive-test-{}", std::process::id()));
    let file = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.set_len(16).unwrap();
    let read_file = file.try_clone().unwrap();
    let mailbox = Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new()));
    let rate = Arc::new(AtomicU16::new(0));
    let worker_mailbox = Arc::clone(&mailbox);
    let worker_rate = Arc::clone(&rate);
    let worker = thread::spawn(move || {
        StickOutput::deliver(vec![(file, false)], worker_mailbox, worker_rate, 0)
    });
    let output = StickOutput {
        mailbox,
        rate,
        worker: Some(worker),
    };
    let read = || {
        let mut bytes = [0; 16];
        read_file.read_exact_at(&mut bytes, 0).unwrap();

        (
            f32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
        )
    };
    let start = Instant::now();
    output.submit(MotionTarget {
        refresh_hz: None,
        expires: start + Duration::from_millis(200),
        ..target(start, 0.0, 0.4)
    });

    let until = start + Duration::from_millis(100);

    while read().0 != 0.4 && Instant::now() < until {
        thread::sleep(Duration::from_millis(1));
    }

    let first = read();

    assert_eq!(first.0, 0.4);

    thread::sleep(Duration::from_millis(10));

    assert_eq!(read(), first, "synthetic write in report-only mode");

    let now = Instant::now();
    output.submit(MotionTarget {
        refresh_hz: None,
        expires: now + Duration::from_millis(100),
        ..target(now, 0.0, 0.5)
    });

    let until = now + Duration::from_millis(60);

    while read().0 != 0.5 && Instant::now() < until {
        thread::sleep(Duration::from_millis(1));
    }

    assert_eq!(read(), (0.5, first.1.wrapping_add(1)));

    thread::sleep((now + Duration::from_millis(140)).saturating_duration_since(Instant::now()));

    assert_eq!(read(), (0.0, first.1.wrapping_add(2)));
    assert_eq!(output.hz(), 0);

    drop(output);
    fs::remove_file(path).unwrap();
}

#[test]
fn refresh_rate_changes_preserve_output_and_reject_invalid_frames() {
    let start = Instant::now();

    for hz in [250, 333, 500, 750, 1000] {
        let t = MotionTarget {
            refresh_hz: Some(hz),
            ..target(start, 0.0, 0.4)
        };

        assert!((t.period().unwrap().as_secs_f64() - 1.0 / f64::from(hz)).abs() < 1e-9);
        assert_eq!(t.value(start), (0., 0.4, false));
        assert_eq!(
            MotionTarget { x: f64::NAN, ..t }.value(start),
            (0., 0., false)
        );
        assert_eq!(t.value(t.expires), (0., 0., false));
        assert_eq!(
            MotionTarget {
                refresh_hz: Some(0),
                ..t
            }
            .period(),
            None
        );
    }
}

#[test]
fn adaptive_expiry_uses_individual_report_period() {
    let start = Instant::now();
    let mut rates = SensorRates::default();

    for index in 0..=80 {
        rates.observe(0, start + Duration::from_millis(index * 11));
    }

    let window = rates.freshness_window(0, start + Duration::from_millis(880));

    assert!((Duration::from_millis(43)..=Duration::from_millis(45)).contains(&window));
    assert_eq!(rates.freshness_window(1, start), Duration::from_millis(50));
}

#[test]
fn configured_refresh_rates_and_live_switching() {
    let path = std::env::temp_dir().join(format!(
        "katwalk-refresh-switch-test-{}",
        std::process::id()
    ));
    let file = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.set_len(16).unwrap();
    let reader = file.try_clone().unwrap();
    let mailbox = Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new()));
    let rate = Arc::new(AtomicU16::new(0));
    let worker_mailbox = Arc::clone(&mailbox);
    let worker_rate = Arc::clone(&rate);
    let worker = thread::spawn(move || {
        StickOutput::deliver(vec![(file, false)], worker_mailbox, worker_rate, 0)
    });
    let output = StickOutput {
        mailbox,
        rate,
        worker: Some(worker),
    };
    let read = || {
        let mut frame_bytes = [0; 16];
        reader.read_exact_at(&mut frame_bytes, 0).unwrap();

        (
            f32::from_le_bytes(frame_bytes[0..4].try_into().unwrap()),
            f32::from_le_bytes(frame_bytes[4..8].try_into().unwrap()),
            u32::from_le_bytes(frame_bytes[12..16].try_into().unwrap()),
        )
    };
    let wait_value = |x: f32, y: f32| {
        let deadline = Instant::now() + Duration::from_millis(100);

        loop {
            let value = read();

            if value.0 == x && value.1 == y {
                return value;
            }

            assert!(Instant::now() < deadline, "output not delivered");

            thread::sleep(Duration::from_micros(100));
        }
    };

    for (hz, angle) in [(250, 0.25), (500, 0.5), (750, 0.75), (1000, 0.9)] {
        let now = Instant::now();
        output.submit(MotionTarget {
            refresh_hz: Some(hz),
            expires: now + Duration::from_millis(350),
            ..target(now, angle, 0.0)
        });

        let first = wait_value(angle as f32, 0.0);
        thread::sleep(Duration::from_millis(180));
        let latest = read();
        let actual = output.hz();
        eprintln!(
            "Refresh {hz} Hz: measured {actual} Hz, {} writes in 180ms",
            latest.2.wrapping_sub(first.2)
        );

        assert_eq!((latest.0, latest.1), (angle as f32, 0.0));
        // Real-time scheduling is not guaranteed; permit missed timer
        // ticks under load but reject a dead or wildly overspeed worker.
        assert!(
            actual >= hz / 2 && actual <= hz + hz / 5,
            "requested {hz}, actual {actual}"
        );
    }

    let now = Instant::now();
    output.submit(MotionTarget {
        refresh_hz: None,
        expires: now + Duration::from_millis(250),
        ..target(now, -0.5, 0.0)
    });

    let first = wait_value(-0.5, 0.0);
    thread::sleep(Duration::from_millis(20));

    assert_eq!(read(), first);

    output.neutral();
    let neutral = wait_value(0.0, 0.0);
    thread::sleep(Duration::from_millis(20));

    assert_eq!(read(), neutral);

    drop(output);
    fs::remove_file(path).unwrap();
}

#[test]
fn output_worker_ticks_and_neutralises_without_new_samples() {
    let path = std::env::temp_dir().join(format!("katwalk-output-test-{}", std::process::id()));
    let file = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.set_len(16).unwrap();
    let read_file = file.try_clone().unwrap();
    let mailbox = Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new()));
    let rate = Arc::new(AtomicU16::new(0));
    let worker_mailbox = Arc::clone(&mailbox);
    let worker_rate = Arc::clone(&rate);
    let worker = thread::spawn(move || {
        StickOutput::deliver(vec![(file, false)], worker_mailbox, worker_rate, 0)
    });
    let output = StickOutput {
        mailbox,
        rate,
        worker: Some(worker),
    };
    let start = Instant::now();
    output.submit(MotionTarget {
        expires: start + Duration::from_millis(180),
        ..target(start, 0.0, 0.4)
    });

    let read = || {
        let mut bytes = [0; 16];
        read_file.read_exact_at(&mut bytes, 0).unwrap();

        (
            f32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
        )
    };
    let until = start + Duration::from_millis(120);

    while Instant::now() < until && output.hz() == 0 {
        thread::sleep(Duration::from_millis(2));
    }

    let hz = output.hz();
    let (y, seq) = read();
    eprintln!("Isolated output timer: {hz} Hz, sequence {seq}");

    assert!((y - 0.4).abs() < 1e-6, "movement wasn't delivered: {y}");
    assert!(
        seq > 20 && hz > 400,
        "output too slow: {hz} Hz, sequence {seq}"
    );

    thread::sleep((start + Duration::from_millis(230)).saturating_duration_since(Instant::now()));
    let (y, _) = read();

    assert_eq!(y, 0.0, "stale target continued movement");
    assert_eq!(output.hz(), 0);

    drop(output);
    fs::remove_file(path).unwrap();
}
