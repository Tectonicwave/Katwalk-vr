use super::output::OutputFiles;
use super::*;
use std::os::unix::fs::FileExt;

fn measure(period: Duration, count: usize) -> u16 {
    let start = Instant::now();
    let mut meter = RateMeter::default();

    for index in 0..count {
        meter.observe(start + period * index as u32);
    }

    meter.hz(start + period * (count.saturating_sub(1) as u32))
}

#[test]
fn slow_ble_links_request_one_stream_restart_and_rearm_after_healthy_hold() {
    let start = Instant::now();
    let mut recovery = LowRateRecovery::default();

    assert!(!recovery.observe([88, 89, 89], start));
    assert!(!recovery.observe([61, 63, 32], start + Duration::from_secs(1)));
    assert!(!recovery.observe([61, 63, 32], start + Duration::from_secs(8)));
    assert!(recovery.observe([61, 63, 32], start + Duration::from_secs(9)));

    // A slow episode gets one recovery attempt, not a restart loop.
    for second in 10..=30 {
        assert!(!recovery.observe([61, 63, 32], start + Duration::from_secs(second)));
    }

    // Rearm only after all active channels stay healthy for five seconds.
    assert!(!recovery.observe([88, 88, 88], start + Duration::from_secs(31)));
    assert!(!recovery.observe([88, 88, 88], start + Duration::from_secs(35)));
    // A slow observation interrupts the healthy hold.
    assert!(!recovery.observe([61, 62, 62], start + Duration::from_secs(36)));
    // Without a full healthy hold there is no second restart, however long
    // the links stay slow.
    for second in 37..=44 {
        assert!(!recovery.observe([61, 62, 62], start + Duration::from_secs(second)));
    }
    // Five continuous healthy seconds rearm the recovery.
    for second in 45..=49 {
        assert!(!recovery.observe([88, 88, 88], start + Duration::from_secs(second)));
    }
    assert!(!recovery.observe([88, 88, 88], start + Duration::from_secs(50)));
    // A new slow episode triggers after its own eight-second hold.
    for second in 51..=58 {
        assert!(!recovery.observe([61, 62, 62], start + Duration::from_secs(second)));
    }
    assert!(recovery.observe([61, 62, 62], start + Duration::from_secs(59)));
}

#[test]
fn slow_ble_recovery_ignores_transients_healthy_shoes_and_off_sensors() {
    let start = Instant::now();
    let mut recovery = LowRateRecovery::default();

    // One fast shoe means the receiver is not in an all-slow link episode.
    for second in 0..=12 {
        assert!(!recovery.observe([61, 62, 88], start + Duration::from_secs(second)));
    }
    // A glitch shorter than the hold does not trigger, and an interrupted
    // episode clears the hold instead of accumulating across the gap.
    for second in 13..=20 {
        assert!(!recovery.observe([61, 61, 32], start + Duration::from_secs(second)));
    }
    // Only the body active or no active sensor is not enough, and the
    // interrupted episode never re-accumulates into a trigger.
    for second in 21..=34 {
        assert!(!recovery.observe([61, 0, 0], start + Duration::from_secs(second)));
        assert!(!recovery.observe([0, 0, 0], start + Duration::from_secs(second)));
    }
    // Body plus one active slow shoe is enough, even with the other shoe off.
    for second in 40..=47 {
        assert!(!recovery.observe([61, 0, 32], start + Duration::from_secs(second)));
    }
    assert!(recovery.observe([61, 0, 32], start + Duration::from_secs(48)));
}

#[test]
fn stream_restart_neutralizes_motion_and_keeps_recenter_but_aborts_capture() {
    let mut fixture = SessionFixture::new("slow-link-restart");
    let mut file = fixture.file.take().unwrap();
    let services = fixture.services();
    let mut session = SensorSession::new();
    let start = Instant::now();
    session.attach_receiver(0x2f37, "serial", &mut file, start);
    session.model.recenter(Some(30.0));
    session.body_quat = Some([1.0, 0.0, 0.0, 0.0]);
    session.left_shoe.position = Some((0, 500));
    session.phase = ReceiverPhase::Streaming;
    {
        let mut live = fixture.state.write().unwrap();
        live.connected = true;
        live.moving = true;
        live.stick = [0.3, 0.5];
        live.sprinting = true;
    }
    session.restart_requested = true;
    session.begin_stream_restart(&mut file, start + Duration::from_secs(9), &services);

    assert_eq!(session.receiver_restarts, 1);
    assert_eq!(session.phase, ReceiverPhase::Identifying);
    assert!(session.decoder.is_some());
    assert!(session.body_quat.is_none());
    assert!(!session.take_stream_restart_request());
    assert_eq!(session.model.recenter_seq, 1);
    assert_eq!(session.model.cal_hmd, Some(30.0));
    let live = fixture.state.read().unwrap();
    assert!(!live.connected);
    assert_eq!(live.status, "Restoring sensor link · slow reports");
    assert_eq!(live.receiver_restarts, 1);
    assert_eq!(live.stick, [0.0, 0.0]);
    assert!(!live.moving && !live.sprinting);
    let error = crate::calibration::fit(
        fixture.calibration.lock().unwrap().run.as_ref().unwrap(),
        &Params::default(),
    )
    .unwrap_err();
    assert!(error.contains("Receiver stream restart"));
}

#[test]
fn finish_iteration_requests_restart_after_eight_seconds_of_slow_links() {
    let mut fixture = SessionFixture::new("slow-link-watchdog");
    let mut file = fixture.file.take().unwrap();
    let services = fixture.services();
    let mut session = SensorSession::new();
    let start = Instant::now();
    let fill = |session: &mut SensorSession, at: Instant, rates: [u16; 3]| {
        session.sensor_rates = SensorRates::default();
        let periods = [
            Duration::from_secs_f64(1.0 / f64::from(rates[0])),
            Duration::from_secs_f64(1.0 / f64::from(rates[1])),
            Duration::from_secs_f64(1.0 / f64::from(rates[2])),
        ];
        for channel in 0..3 {
            for index in 0..=rates[channel] {
                session.sensor_rates.observe(
                    channel,
                    at - periods[channel] * u32::from(rates[channel] - index),
                );
            }
        }
        session.body_quat = Some([1.0, 0.0, 0.0, 0.0]);
        session.last_body = at;
    };
    fill(&mut session, start, [61, 63, 32]);
    session.finish_iteration_at(&mut file, start, &services);
    assert!(!session.take_stream_restart_request());
    let four = start + Duration::from_secs(4);
    fill(&mut session, four, [61, 63, 32]);
    session.finish_iteration_at(&mut file, four, &services);
    assert!(!session.take_stream_restart_request());
    let eight = start + Duration::from_secs(8);
    fill(&mut session, eight, [61, 63, 32]);
    session.finish_iteration_at(&mut file, eight, &services);
    assert!(session.take_stream_restart_request());
}

/// One BLE tick of the measured healthy C2 delivery pattern: three channels at
/// the 11.25 ms interval, forwarded in receiver order, plus the per-iteration
/// bookkeeping the reader thread runs after each batch.
fn feed_healthy_tick(
    session: &mut SensorSession,
    file: &mut File,
    services: &RuntimeServices<'_>,
    at: Instant,
) {
    let body = Frame::Body {
        quat: [1.0, 0.0, 0.0, 0.0],
        recenter: false,
    };
    let shoe = |role| Frame::Foot {
        role,
        pos: Some((0, 500)),
        idle: false,
        optical: Some(crate::sensors::OpticalReading {
            displacement: (10, -20),
            metadata: 0,
            quality: 40,
        }),
    };
    session
        .process_frame(file, body, at, services)
        .is_continue();
    session
        .process_frame(
            file,
            shoe(Role::Left),
            at + Duration::from_micros(3_750),
            services,
        )
        .is_continue();
    session
        .process_frame(
            file,
            shoe(Role::Right),
            at + Duration::from_micros(7_500),
            services,
        )
        .is_continue();
    session.finish_iteration_at(file, at + Duration::from_micros(9_000), services);
}

/// The reported frequency must reflect actual fresh report delivery: a sustained
/// healthy stream at the measured 11.25 ms BLE interval has to read back as
/// ~89 Hz per channel and ~267 Hz fused, with a matching freshness window and
/// no false stale-sensor expiry.
#[test]
fn sustained_healthy_stream_reports_factual_rates() {
    let mut fixture = SessionFixture::new("stream-fidelity");
    let mut file = fixture.file.take().unwrap();
    let services = fixture.services();
    let mut session = SensorSession::new();
    session.fitness_observer.begin_receiver(0x2f37, "serial");
    let start = Instant::now();
    let ticks = 5_000_000 / 11_250;
    for tick in 0..ticks {
        feed_healthy_tick(
            &mut session,
            &mut file,
            &services,
            start + Duration::from_micros(11_250 * tick as u64),
        );
    }
    let now = start + Duration::from_micros(11_250 * ticks as u64);

    assert_eq!(
        session.sensor_rates.snapshot(now),
        [89, 89, 89],
        "reported rates must match the 88.9 Hz arrival rate"
    );
    let window = session
        .sensor_rates
        .freshness_window(Role::Direction.index(), now);
    assert!(
        (window.as_secs_f64() - 4.0 / 89.0).abs() < 1e-6,
        "freshness window must track the measured rate: {window:?}"
    );
    assert_eq!(session.phase, ReceiverPhase::Streaming);
    assert!(session.body_quat.is_some());
    let motion = session.motion_rate.hz(now);
    assert!(
        (265..=268).contains(&motion),
        "fused motion rate drifted: {motion}"
    );
}

/// A 211 ms receiver stall (the worst gap measured in the raw Dec captures)
/// must clear stale sensors immediately through the production expiry path and
/// recover on the first resumed reports, without interpolating stale data.
#[test]
fn measured_worst_case_stall_clears_stale_sensors_immediately_and_recovers() {
    let mut fixture = SessionFixture::new("stall-recovery");
    let mut file = fixture.file.take().unwrap();
    let services = fixture.services();
    let mut session = SensorSession::new();
    session.fitness_observer.begin_receiver(0x2f37, "serial");
    let start = Instant::now();
    for tick in 0..(1_000_000 / 11_250) {
        feed_healthy_tick(
            &mut session,
            &mut file,
            &services,
            start + Duration::from_micros(11_250 * tick as u64),
        );
    }
    let healthy_at = start + Duration::from_secs(1);
    assert_eq!(session.phase, ReceiverPhase::Streaming);
    assert_ne!(session.sensor_rates.snapshot(healthy_at), [0, 0, 0]);

    // Worst measured stall: 211 ms of total silence, then the reader's periodic
    // bookkeeping runs mid-stall.
    let stall_end = healthy_at + Duration::from_millis(211);
    session.finish_iteration_at(&mut file, stall_end, &services);
    assert_eq!(session.phase, ReceiverPhase::Waiting);
    assert_eq!(
        session.sensor_rates.snapshot(stall_end),
        [0, 0, 0],
        "stale direction report must clear the measured rates"
    );
    assert!(session.body_quat.is_none());
    assert!(!session.left_shoe.grounded && !session.right_shoe.grounded);
    {
        let live = fixture.state.read().unwrap();
        assert_eq!(live.status, "Waiting for sensor signal");
        assert!(!live.connected);
        assert_eq!(live.stick, [0.0, 0.0]);
        assert!(!live.moving);
    }

    // Recovery must be immediate and factual: the first resumed body report
    // re-establishes streaming and shoes need their two-report contact check.
    for tick in 0..40 {
        feed_healthy_tick(
            &mut session,
            &mut file,
            &services,
            stall_end + Duration::from_micros(11_250 * tick as u64),
        );
    }
    let resumed_at = stall_end + Duration::from_micros(11_250 * 40);
    assert_eq!(session.phase, ReceiverPhase::Streaming);
    assert!(session.body_quat.is_some());
    assert_ne!(session.sensor_rates.snapshot(resumed_at), [0, 0, 0]);
    assert!(session.left_shoe.grounded && session.right_shoe.grounded);
    assert!(session.left_shoe.contact_reports >= 2);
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
        calibration: &calibration,
        output: &output,
        publisher: Some(&publisher),
        fitness: None,
        recorder: None,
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
    session.disconnect(
        &mut file,
        "fixture read error",
        last_body + Duration::from_millis(10),
        &services,
    );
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
        // The UI treats any sequence change as an acknowledgement.
        // Disconnect must not manufacture one by reverting to defaults.
        assert_eq!(live.recenter_seq, session.model.recenter_seq);
        assert_eq!(live.cal_offset, session.model.cal_heading);
        assert_eq!(live.cal_hmd_offset, Some(30.0));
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
fn invalid_quaternion_ends_shoe_epoch_before_direction_recovery() {
    let dir = std::env::temp_dir().join(format!(
        "katwalk-invalid-orientation-epoch-{}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(dir.join("receiver-fixture"))
        .unwrap();
    let state = RwLock::new(LiveState::default());
    let store = RwLock::new(Store::default());
    let recenter = AtomicBool::new(false);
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
        calibration: &calibration,
        output: &output,
        publisher: Some(&publisher),
        fitness: None,
        recorder: None,
    };
    let mut session = SensorSession::new();
    let start = Instant::now();
    let quat = [1.0, 0.0, 0.0, 0.0];
    for index in 0..=10 {
        let at = start + Duration::from_millis(index);
        for (role, shoe) in [
            (Role::Left, &mut session.left_shoe),
            (Role::Right, &mut session.right_shoe),
        ] {
            shoe.observe(
                Some((0, 600)),
                false,
                at,
                &session.sensor_rates,
                role.index(),
            );
        }
        session.last_body = at;
    }
    session.body_quat = Some(quat);
    let bad = start + Duration::from_millis(11);
    assert!(
        session
            .process_frame(
                &mut file,
                Frame::Body {
                    quat: [0.0; 4],
                    recenter: false
                },
                bad,
                &services,
            )
            .is_break()
    );
    assert_eq!(output.hz(), 0);
    // Both pre-invalid readings would still fall within the default freshness
    // window. A returning body must not revive them.
    let recovered = session.sample_at(bad + Duration::from_millis(1), quat);
    assert!(!recovered.fresh_left && !recovered.fresh_right);
    assert!(recovered.left.is_none() && recovered.right.is_none());
    assert!(!recovered.gl && !recovered.gr);
    {
        let live = state.read().unwrap();
        assert!(!live.connected && !live.left_ready && !live.right_ready);
        assert_eq!(live.foot_l, [0, 0]);
        assert_eq!(live.foot_r, [0, 0]);
    }
    // A new shoe report between invalid and recovered orientation is usable;
    // no contact confidence is inherited.
    let at = bad + Duration::from_millis(2);
    assert!(
        session
            .process_frame(
                &mut file,
                Frame::Foot {
                    role: Role::Left,
                    pos: Some((0, 600)),
                    idle: false,
                    optical: None
                },
                at,
                &services,
            )
            .is_continue()
    );
    let sample = session.sample_at(at, quat);
    assert!(sample.fresh_left && !sample.fresh_right);
    assert!(!sample.gl);
    assert_eq!(session.left_shoe.contact_reports, 1);
    let mut capture = calibration.lock().unwrap();
    assert!(capture.observe(sample, [false; 2]));
    assert!(capture.run.as_ref().unwrap().samples.is_empty());
    drop(capture);
    drop(publisher);
    drop(file);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn expired_shoe_position_cannot_become_ready_when_rate_window_widens() {
    let mut session = SensorSession::new();
    let start = Instant::now();
    for index in 0..=60 {
        let at = start + Duration::from_millis(index);
        session.sensor_rates.observe(Role::Left.index(), at);
        session.left_shoe.observe(
            Some((0, 500)),
            false,
            at,
            &session.sensor_rates,
            Role::Left.index(),
        );
    }
    let expired = start + Duration::from_millis(90);
    assert_eq!(
        session
            .sensor_rates
            .freshness_window(Role::Left.index(), expired),
        SENSOR_FRESHNESS_MIN
    );
    let sample = session.sample_at(expired, [1.0, 0.0, 0.0, 0.0]);
    assert!(!sample.fresh_left);
    assert!(sample.left.is_none());
    assert!(session.left_shoe.last_report.is_some());

    session.sensor_rates = SensorRates::default();
    assert_eq!(
        session
            .sensor_rates
            .freshness_window(Role::Left.index(), expired),
        SENSOR_FRESHNESS_DEFAULT
    );
    let sample = session.sample_at(expired, [1.0, 0.0, 0.0, 0.0]);
    assert!(
        !sample.fresh_left,
        "an expired position cannot become ready again"
    );
    assert!(sample.left.is_none());
}

#[test]
fn direction_timeout_does_not_readmit_pre_stall_shoes_to_calibration() {
    let dir = std::env::temp_dir().join(format!(
        "katwalk-direction-epoch-test-{}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(dir.join("receiver-fixture"))
        .unwrap();
    let state = RwLock::new(LiveState {
        connected: true,
        moving: true,
        stick: [0.0, 0.5],
        ..LiveState::default()
    });
    let store = RwLock::new(Store::default());
    let recenter = AtomicBool::new(false);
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
        calibration: &calibration,
        output: &output,
        publisher: Some(&publisher),
        fitness: None,
        recorder: None,
    };

    // Exercise both the quiet-loop timeout and a report that arrives before
    // the loop has had a chance to notice the expired direction.
    for incoming_report in [false, true] {
        let mut session = SensorSession::new();
        let start = Instant::now();
        let quat = [1.0, 0.0, 0.0, 0.0];
        for index in 0..=60 {
            let at = start + Duration::from_millis(index);
            for role in [Role::Direction, Role::Left, Role::Right] {
                session.sensor_rates.observe(role.index(), at);
            }
            session.left_shoe.observe(
                Some((0, 500)),
                false,
                at,
                &session.sensor_rates,
                Role::Left.index(),
            );
            session.right_shoe.observe(
                Some((0, 500)),
                false,
                at,
                &session.sensor_rates,
                Role::Right.index(),
            );
            session.last_body = at;
        }
        session.body_quat = Some(quat);
        assert!(session.left_shoe.grounded && session.right_shoe.grounded);
        let at = start + Duration::from_millis(90);
        assert_eq!(
            session
                .sensor_rates
                .freshness_window(Role::Direction.index(), at),
            SENSOR_FRESHNESS_MIN
        );
        output.rate.store(700, Ordering::Release);
        if incoming_report {
            assert!(
                session
                    .process_frame(
                        &mut file,
                        Frame::Foot {
                            role: Role::Left,
                            pos: Some((0, 600)),
                            idle: false,
                            optical: None,
                        },
                        at,
                        &services,
                    )
                    .is_continue()
            );
        } else {
            session.expire_direction_if_due(&mut file, at, &services);
        }
        assert_eq!(session.phase, ReceiverPhase::Waiting);
        assert!(session.body_quat.is_none());
        assert_eq!(output.hz(), 0);
        assert!(session.right_shoe.last_report.is_none());
        assert_eq!(session.left_shoe.last_report, incoming_report.then_some(at));
        assert_eq!(session.left_shoe.contact_reports, u8::from(incoming_report));
        assert!(!session.left_shoe.grounded && !session.right_shoe.grounded);

        // The next body quaternion must not create a valid calibration
        // sample until both shoes have fresh post-stall readings.
        let sample = session.sample_at(at, quat);
        assert_eq!(sample.fresh_left, incoming_report);
        assert!(!sample.fresh_right);
        assert!(sample.right.is_none());
        let mut capture = calibration.lock().unwrap();
        assert!(capture.observe(sample, [false; 2]));
        assert!(capture.run.as_ref().unwrap().samples.is_empty());
    }
    drop(publisher);
    drop(file);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ui_snapshot_gate_preserves_urgent_motion_and_connection_changes() {
    let start = Instant::now();
    let between = start + Duration::from_millis(1);
    let mut live = LiveState {
        connected: true,
        left_ready: true,
        right_ready: true,
        moving: true,
        sprinting: false,
        stick: [0.0, 0.5],
        hmd_yaw: Some(1.0),
        ..LiveState::default()
    };
    let flags = MotionDisplayFlags {
        ready: [true, true],
        moving: true,
        sprinting: false,
        neutral: false,
        hmd_available: true,
    };

    assert!(display_due(None, start, false));
    assert!(!flags.changed(&live));
    assert!(!display_due(Some(start), between, flags.changed(&live)));
    assert!(display_due(Some(start), start + UI_SNAPSHOT_PERIOD, false));

    // The native UI uses moving and sprinting to guard updates.
    live.moving = false;
    assert!(display_due(Some(start), between, flags.changed(&live)));
    live.moving = true;
    live.sprinting = true;
    assert!(flags.changed(&live));
    live.sprinting = false;
    live.stick = [0.0, 0.0];
    assert!(flags.changed(&live));
    live.stick = [0.0, 0.5];
    live.left_ready = false;
    assert!(flags.changed(&live));
    live.left_ready = true;
    live.hmd_yaw = None;
    assert!(flags.changed(&live));
    live.hmd_yaw = Some(2.0);
    assert!(!flags.changed(&live));
    live.connected = false;
    assert!(flags.changed(&live));
    // Recenter and haptics changes are supplied by the caller.
    assert!(display_due(Some(start), between, true));
}

#[test]
fn calibration_resumption_discards_cruise_state_and_keeps_recenter() {
    let mut session = SensorSession::new();
    let capture = Mutex::new(Capture::default());
    capture.lock().unwrap().begin(0);
    let start = Instant::now();
    let params = Params {
        cruise_enabled: 1.0,
        cruise_engage_s: 1.0,
        ..Params::default()
    };
    session.model.recenter(Some(30.0));
    let walking = Sample {
        time: start,
        q: [1.0, 0.0, 0.0, 0.0],
        left: Some((0, 600)),
        right: Some((0, 600)),
        gl: true,
        gr: true,
        fresh_left: true,
        fresh_right: true,
    };
    // Establish actual cruise in the live model during muted measurement.
    for index in 0..=200 {
        let sample = Sample {
            time: start + Duration::from_millis(index * 10),
            ..walking
        };
        assert!(session.observe_calibration(sample, [true; 2], &capture));
        session.model.update_at(&sample, &params);
    }
    let stationary = Sample {
        time: start + Duration::from_millis(2010),
        left: Some((0, 0)),
        right: Some((0, 0)),
        gl: false,
        gr: false,
        ..walking
    };
    session.model.update_at(&stationary, &params);
    assert!(session.model.moving);
    assert!(session.model.out_speed >= f64::from(params.cruise_speed));

    // Cancellation/failure leaves the original cruise profile in place.
    capture.lock().unwrap().run.take();
    let resumed = Sample {
        time: start + Duration::from_millis(2020),
        ..stationary
    };
    assert!(!session.observe_calibration(resumed, [false; 2], &capture));
    session.model.update_at(&resumed, &params);
    assert!(!session.model.moving);
    assert!(!session.model.sprinting);
    assert_eq!(session.model.out_speed, 0.0);
    assert_eq!(session.model.recenter_seq, 1);
    assert_eq!(session.model.cal_hmd, Some(30.0));
    // Resumption does not permanently disable legitimate movement.
    let new_step = Sample {
        time: start + Duration::from_millis(2030),
        ..walking
    };
    assert!(!session.observe_calibration(new_step, [true; 2], &capture));
    session.model.update_at(&new_step, &params);
    assert!(session.model.out_speed > 0.0);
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
    let output_path = path.clone();
    let worker = thread::spawn(move || {
        StickOutput::deliver(
            OutputFiles::new(vec![output_path]),
            worker_mailbox,
            worker_rate,
        )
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
    let output_path = path.clone();
    let worker = thread::spawn(move || {
        StickOutput::deliver(
            OutputFiles::new(vec![output_path]),
            worker_mailbox,
            worker_rate,
        )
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
    let output_path = path.clone();
    let worker = thread::spawn(move || {
        StickOutput::deliver(
            OutputFiles::new(vec![output_path]),
            worker_mailbox,
            worker_rate,
        )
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

struct SessionFixture {
    dir: PathBuf,
    file: Option<File>,
    state: RwLock<LiveState>,
    store: RwLock<Store>,
    recenter: AtomicBool,
    calibration: Mutex<Capture>,
    output: StickOutput,
    publisher: Option<StatePublisher>,
}

impl SessionFixture {
    fn new(name: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequential = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "katwalk-{name}-{}-{sequential}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dir.join("receiver-fixture"))
            .unwrap();
        let calibration = Mutex::new(Capture::default());
        calibration.lock().unwrap().begin(0);
        Self {
            publisher: Some(StatePublisher::new(dir.join("state.json"))),
            dir,
            file: Some(file),
            state: RwLock::new(LiveState::default()),
            store: RwLock::new(Store::default()),
            recenter: AtomicBool::new(false),
            calibration,
            output: StickOutput {
                mailbox: Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new())),
                rate: Arc::new(AtomicU16::new(0)),
                worker: None,
            },
        }
    }

    fn services(&self) -> RuntimeServices<'_> {
        RuntimeServices {
            state: &self.state,
            store: &self.store,
            recenter: &self.recenter,
            calibration: &self.calibration,
            output: &self.output,
            publisher: self.publisher.as_ref(),
            fitness: None,
            recorder: None,
        }
    }
}

impl Drop for SessionFixture {
    fn drop(&mut self) {
        self.publisher.take();
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

#[test]
fn repeated_charging_status_does_not_restart_fitness_sessions() {
    let mut fixture = SessionFixture::new("fitness-charging");
    let mut file = fixture.file.take().unwrap();
    let services = fixture.services();
    let mut session = SensorSession::new();
    session.fitness_observer.begin_receiver(0x2f37, "serial");
    let generation =
        |session: &SensorSession| session.fitness_observer.telemetry().fitness_generation;
    let status = |charging| Frame::Status {
        role: Role::Left,
        battery: Some(80),
        firmware: 4,
        charging,
        changed: false,
    };
    let start = Instant::now();

    session
        .process_frame(&mut file, status(true), start, &services)
        .is_continue();
    let charging_generation = generation(&session);
    assert!(charging_generation > 0);
    for step in 1..=5 {
        session
            .process_frame(
                &mut file,
                status(true),
                start + Duration::from_millis(step),
                &services,
            )
            .is_continue();
    }
    assert_eq!(generation(&session), charging_generation);
    session
        .process_frame(
            &mut file,
            status(false),
            start + Duration::from_millis(6),
            &services,
        )
        .is_continue();
    session
        .process_frame(
            &mut file,
            status(true),
            start + Duration::from_millis(7),
            &services,
        )
        .is_continue();
    assert_eq!(generation(&session), charging_generation + 1);
}

#[test]
fn invalid_position_report_cannot_ground_fitness_shoe() {
    let mut fixture = SessionFixture::new("fitness-position");
    let mut file = fixture.file.take().unwrap();
    let services = fixture.services();
    let mut session = SensorSession::new();
    session.fitness_observer.begin_receiver(0x2f37, "serial");
    let optical = Some(crate::sensors::OpticalReading {
        displacement: (0, 0),
        metadata: 0,
        quality: 60,
    });
    let start = Instant::now();
    for step in 0..4 {
        session
            .process_frame(
                &mut file,
                Frame::Foot {
                    role: Role::Left,
                    pos: None,
                    idle: false,
                    optical,
                },
                start + Duration::from_millis(step * 10),
                &services,
            )
            .is_continue();
    }
    assert!(!session.fitness_observer.telemetry().fitness_grounded[0]);
}

#[test]
fn idle_shoe_marker_is_not_admitted_to_fitness() {
    let mut fixture = SessionFixture::new("fitness-idle");
    let mut file = fixture.file.take().unwrap();
    let services = fixture.services();
    let mut session = SensorSession::new();
    session.fitness_observer.begin_receiver(0x2f37, "serial");
    let start = Instant::now();
    let optical = Some(crate::sensors::OpticalReading {
        displacement: (12, -8),
        metadata: 0x204e,
        quality: 60,
    });
    for step in 0..8 {
        session
            .process_frame(
                &mut file,
                Frame::Foot {
                    role: Role::Left,
                    pos: Some((12, -8)),
                    idle: true,
                    optical,
                },
                start + Duration::from_millis(step * 11),
                &services,
            )
            .is_continue();
    }
    let telemetry = session.fitness_observer.telemetry();
    assert!(!telemetry.fitness_grounded[0]);
    assert_eq!(telemetry.fitness_candidate_transitions[0], 0);
    for step in 8..16 {
        session
            .process_frame(
                &mut file,
                Frame::Foot {
                    role: Role::Left,
                    pos: Some((12, -8)),
                    idle: false,
                    optical,
                },
                start + Duration::from_millis(step * 11),
                &services,
            )
            .is_continue();
    }
    assert!(session.fitness_observer.telemetry().fitness_grounded[0]);
}

#[test]
fn invalid_direction_report_resets_direction_rate_and_freshness() {
    let mut fixture = SessionFixture::new("direction-rate");
    let mut file = fixture.file.take().unwrap();
    let services = fixture.services();
    let mut session = SensorSession::new();
    let start = Instant::now();
    for step in 0..=60 {
        session
            .process_frame(
                &mut file,
                Frame::Body {
                    quat: [1.0, 0.0, 0.0, 0.0],
                    recenter: false,
                },
                start + Duration::from_millis(step),
                &services,
            )
            .is_continue();
    }
    let at = start + Duration::from_millis(60);
    assert_eq!(
        session
            .sensor_rates
            .freshness_window(Role::Direction.index(), at),
        SENSOR_FRESHNESS_MIN
    );
    let previous = session.last_body;
    session
        .process_frame(
            &mut file,
            Frame::Body {
                quat: [0.0; 4],
                recenter: false,
            },
            at + Duration::from_millis(1),
            &services,
        )
        .is_break();
    assert_eq!(session.last_body, previous);
    assert_eq!(
        session
            .sensor_rates
            .freshness_window(Role::Direction.index(), at + Duration::from_millis(1)),
        SENSOR_FRESHNESS_DEFAULT
    );
}

#[test]
fn shutdown_wait_ends_early_when_stop_is_set() {
    let stop = AtomicBool::new(false);
    assert!(wait_or_stop(&stop, Duration::from_millis(5)));
    stop.store(true, Ordering::Release);
    assert!(!wait_or_stop(&stop, Duration::from_secs(5)));

    let stop = AtomicBool::new(false);
    let start = Instant::now();
    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(20));
            stop.store(true, Ordering::Release);
        });
        assert!(!wait_or_stop(&stop, Duration::from_secs(5)));
    });
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn shared_runtime_directory_has_no_group_or_other_write() {
    use std::os::unix::fs::MetadataExt;

    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("katwalk-shared-dir-{}", std::process::id()));
    let dir = root.join("katwalk");
    let _ = fs::remove_dir_all(&root);
    create_shared_dir(&dir).unwrap();
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o022, 0);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o775)).unwrap();
    create_shared_dir(&dir).unwrap();
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o022, 0);
    let link = root.join("link");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    assert!(create_shared_dir(&link).is_err());
    fs::remove_dir_all(&root).unwrap();
}

mod invariant_properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn optical_admission_has_one_policy(
            quality in any::<u8>(),
            metadata in any::<i16>(),
            supported in any::<bool>(),
            idle in any::<bool>(),
        ) {
            let reading = crate::sensors::OpticalReading {
                displacement: (0, 0),
                metadata,
                quality,
            };
            let admitted = quality >= 25 && metadata != 0x4e20;
            prop_assert_eq!(
                crate::sensors::optical_admitted(Some(reading), supported),
                !supported || admitted
            );
            prop_assert_eq!(
                optical_contact_idle(idle, Some(reading), supported),
                idle || (supported && !admitted)
            );
            prop_assert_eq!(optical_contact_idle(idle, None, supported), idle || supported);
        }

        #[test]
        fn motion_target_values_stay_bounded(
            x in -10.0f64..10.0,
            y in -10.0f64..10.0,
            dt_ms in 0u64..100,
            sprint in any::<bool>(),
        ) {
            let at = Instant::now();
            let target = MotionTarget {
                at,
                expires: at + Duration::from_millis(50),
                x,
                y,
                sprint,
                refresh_hz: Some(500),
            };
            let now = at + Duration::from_millis(dt_ms);
            let (vx, vy, returned_sprint) = target.value(now);
            if now >= target.expires {
                prop_assert_eq!((vx, vy, returned_sprint), (0.0, 0.0, false));
            } else {
                prop_assert!(vx.is_finite() && vy.is_finite());
                prop_assert!(vx.hypot(vy) <= 1.0 + 1e-9);
                prop_assert_eq!(returned_sprint, sprint);
            }
        }

        #[test]
        fn nonfinite_or_premature_targets_are_neutral(
            value in prop_oneof![Just(f64::NAN), Just(f64::INFINITY), -2.0f64..2.0],
            use_nan_y in any::<bool>(),
        ) {
            let at = Instant::now();
            let target = MotionTarget {
                at: at + Duration::from_millis(10),
                expires: at + Duration::from_secs(1),
                x: value,
                y: if use_nan_y { f64::NAN } else { value },
                sprint: true,
                refresh_hz: None,
            };
            prop_assert_eq!(target.value(at), (0.0, 0.0, false));
            prop_assert_eq!(target.value(target.expires), (0.0, 0.0, false));
            let delivered = target.value(target.at + Duration::from_millis(1));
            if !target.x.is_finite() || !target.y.is_finite() {
                prop_assert_eq!(delivered, (0.0, 0.0, false));
            } else {
                prop_assert!(delivered.0.is_finite() && delivered.1.is_finite());
            }
        }

        #[test]
        fn freshness_windows_stay_in_bounds(intervals in prop::collection::vec(1u64..50, 1..30)) {
            let mut rates = SensorRates::default();
            let mut at = Instant::now();
            for interval in &intervals {
                at += Duration::from_millis(*interval);
                rates.observe(Role::Direction.index(), at);
                let window = rates.freshness_window(Role::Direction.index(), at);
                prop_assert!(window >= SENSOR_FRESHNESS_MIN && window <= SENSOR_FRESHNESS_MAX);
                prop_assert!(rates.snapshot(at)[0] < 1100);
            }
        }

        #[test]
        fn recenter_application_follows_mute_hmd_and_flags(
            muted in any::<bool>(),
            physical in any::<bool>(),
            ui in any::<bool>(),
            xr_pending in any::<bool>(),
            hmd in prop::option::of(-180.0f32..180.0),
        ) {
            let mut session = SensorSession::new();
            session.recenter_requests.pending = xr_pending;
            let flag = AtomicBool::new(ui);
            let runtime_recenter = session.runtime_recenter_request(muted, hmd);
            let expected_runtime = xr_pending && !muted && hmd.is_some();
            prop_assert_eq!(runtime_recenter, expected_runtime);
            prop_assert_eq!(
                session.recenter_requests.pending,
                xr_pending && !(!muted && hmd.is_some())
            );
            let applied =
                session.apply_recenter(physical, muted, hmd, &flag, runtime_recenter);
            let expected = !muted && (physical || ui || expected_runtime);
            prop_assert_eq!(applied, expected);
            prop_assert_eq!(session.model.recenter_seq, u32::from(expected));
            if muted {
                prop_assert_eq!(flag.load(Ordering::Acquire), ui);
            } else {
                prop_assert!(!flag.load(Ordering::Acquire));
            }
        }

        #[test]
        fn charging_status_restarts_only_on_rising_edge(
            events in prop::collection::vec((any::<bool>(), 0u8..3), 0..24)
        ) {
            let mut fixture = SessionFixture::new("fitness-charging-prop");
            let mut file = fixture.file.take().unwrap();
            let services = fixture.services();
            let mut session = SensorSession::new();
            session.fitness_observer.begin_receiver(0x2f37, "serial");
            let generation = |session: &SensorSession| {
                session.fitness_observer.telemetry().fitness_generation
            };
            let before = generation(&session);
            let mut previous = [None::<bool>; 3];
            let mut expected_rises = 0u64;
            for (step, (charging, role_index)) in events.iter().enumerate() {
                let role = match role_index {
                    0 => Role::Left,
                    1 => Role::Right,
                    _ => Role::Direction,
                };
                let index = role.index();
                if role != Role::Direction && *charging && previous[index] != Some(true) {
                    expected_rises += 1;
                }
                previous[index] = Some(*charging);
                session
                    .process_frame(
                        &mut file,
                        Frame::Status {
                            role,
                            battery: Some(80),
                            firmware: 4,
                            charging: *charging,
                            changed: false,
                        },
                        Instant::now() + Duration::from_millis(step as u64),
                        &services,
                    )
                    .is_continue();
            }
            prop_assert_eq!(generation(&session), before + expected_rises);
        }

        #[test]
        fn invalid_direction_resets_rate_and_epoch(valid_reports in 0usize..12) {
            let mut fixture = SessionFixture::new("invalid-direction-prop");
            let mut file = fixture.file.take().unwrap();
            let services = fixture.services();
            let mut session = SensorSession::new();
            let start = Instant::now();
            for step in 0..=valid_reports {
                session
                    .process_frame(
                        &mut file,
                        Frame::Body {
                            quat: [1.0, 0.0, 0.0, 0.0],
                            recenter: false,
                        },
                        start + Duration::from_millis(step as u64),
                        &services,
                    )
                    .is_continue();
            }
            let last_body = session.last_body;
            let invalid_at = start + Duration::from_millis(valid_reports as u64 + 1);
            let result = session.process_frame(
                &mut file,
                Frame::Body {
                    quat: [0.0; 4],
                    recenter: false,
                },
                invalid_at,
                &services,
            );
            prop_assert!(result.is_break());
            prop_assert_eq!(session.last_body, last_body);
            prop_assert!(session.body_quat.is_none());
            prop_assert!(session.left_shoe.position.is_none());
            prop_assert!(session.right_shoe.position.is_none());
            prop_assert_eq!(
                session.sensor_rates.freshness_window(Role::Direction.index(), invalid_at),
                SENSOR_FRESHNESS_DEFAULT
            );
        }
    }
}

#[test]
fn late_headset_after_body_recenter_compensates_gaze_without_snapping() {
    let mut session = SensorSession::new();
    let flag = AtomicBool::new(false);
    session.model.out_speed = 2.5;
    assert!(session.apply_recenter(true, false, None, &flag, false));
    let before = session.model.stick(0.);
    assert!(!session.apply_recenter(false, false, Some(170.), &flag, false));
    assert_eq!(before, session.model.stick(170.));
    assert!(!session.apply_recenter(false, false, Some(-100.), &flag, false));
    let (x, y) = session.model.stick(-100.);
    assert!((x - before.1).abs() < 1e-6 && y.abs() < 1e-6);
    assert_eq!(session.model.recenter_seq, 1);
}

#[test]
fn rejected_optical_reports_cannot_drive_flight_motion() {
    let mut session = SensorSession::new();
    let at = Instant::now();
    session.left_shoe.observe(
        Some((800, 900)),
        true,
        at,
        &session.sensor_rates,
        Role::Left.index(),
    );
    let sample = session.sample_at(at, [1., 0., 0., 0.]);
    assert!(sample.fresh_left);
    assert_eq!(session.left_shoe.position, Some((800, 900)));
    assert_eq!(sample.left, None);
    session.model.update_at(&sample, &Params::default());
    assert_eq!(session.model.out_speed, 0.);
}
