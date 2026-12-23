use super::*;
use crate::runtime::LiveState;

#[test]
fn quaternion_heading_is_invariant_to_valid_norm_and_sign() {
    // Compose yaw around Y with pitch around X; yaw is well defined below
    // the singularity and the expected angle is known independently.
    for pitch in [-80.0_f64, -45.0, 0.0, 45.0, 80.0] {
        let (sp, cp) = (pitch.to_radians() / 2.0).sin_cos();
        for yaw in [
            -180.0_f64, -135.0, -90.0, -45.0, 0.0, 45.0, 90.0, 135.0, 180.0,
        ] {
            let (sy, cy) = (yaw.to_radians() / 2.0).sin_cos();
            let q = [cy * cp, cy * sp, sy * cp, -sy * sp];
            for scale in [-1.099, -0.901, 0.901, 1.0, 1.099] {
                let scaled = q.map(|v| v * scale);
                assert!(crate::sensors::valid_quaternion(scaled));
                assert!(
                    angle_delta(quaternion_heading(scaled), yaw).abs() < 1e-9,
                    "pitch={pitch} yaw={yaw} scale={scale}"
                );
            }
        }
    }
}

#[test]
fn recenter_sets_forward_and_preserves_directional_offsets() {
    let mut model = Model {
        heading: -78.0,
        direction: -78.0,
        out_speed: 2.5,
        ..Model::default()
    };
    model.recenter(Some(32.0));
    let (x, y) = model.stick(32.0);

    assert!(x.abs() < 1e-10 && (y - 0.5).abs() < 1e-10);

    model.heading = -48.0;
    model.direction = -48.0;
    let (x, y) = model.stick(62.0);

    assert!(x.abs() < 1e-10 && (y - 0.5).abs() < 1e-10);

    model.direction = model.heading + 90.0;
    let (x, y) = model.stick(62.0);

    assert!((x - 0.5).abs() < 1e-10 && y.abs() < 1e-10);

    model.reset_motion();

    assert_eq!(model.cal_heading, -78.0);
    assert_eq!(model.cal_hmd, Some(32.0));
    assert_eq!(model.recenter_seq, 1);
}

#[test]
fn body_only_recenter_preserves_direction_when_headset_appears() {
    let mut model = Model {
        heading: 179.0,
        direction: 179.0,
        out_speed: 2.5,
        ..Model::default()
    };
    model.recenter(None);

    assert_eq!(model.stick(0.0), (0.0, 0.5));
    // A newly appearing headset is not treated as a measured recenter reference.
    assert_eq!(model.stick(120.0), (0.0, 0.5));
}

#[test]
fn relative_heading_display_wraps_and_requires_tracking() {
    let mut live = LiveState {
        connected: true,
        heading: -179.0,
        cal_offset: 179.0,
        hmd_yaw: Some(-179.0),
        cal_hmd_offset: Some(179.0),
        recenter_seq: 1,
        ..Default::default()
    };

    assert_eq!(live.body_relative(), Some(2.0));
    assert_eq!(live.headset_relative(), Some(2.0));

    live.heading = 179.0;

    assert_eq!(live.body_relative(), Some(0.0));

    live.recenter_seq = 1;
    live.cal_hmd_offset = None;

    assert_eq!(live.headset_relative(), None);

    live.connected = false;

    assert_eq!(live.body_relative(), None);
}

#[test]
fn legacy_response_tracks_elapsed_time_not_packet_count() {
    fn replay(step_us: u64) -> (f64, f64, f64) {
        let start = Instant::now();
        let params = Params {
            pace_model: 0.0,
            ..Params::default()
        };
        let mut model = Model::default();
        let mut result = (0.0, 0.0, 0.0);

        for us in (0..=1_100_000_u64).step_by(step_us as usize) {
            let moving = us < 550_000;
            let sample = Sample {
                time: start + Duration::from_micros(us),
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((0, if moving { 500 } else { 0 })),
                right: Some((0, 0)),
                gl: true,
                gr: true,
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &params);

            if us == 110_000 {
                result.0 = model.out_speed;
            }
            if us == 440_000 {
                result.1 = model.out_speed;
            }
        }

        result.2 = model.out_speed;

        result
    }
    let old = replay(11_000);
    let fast = replay(1_000);

    assert!((old.0 - fast.0).abs() < 0.15, "{old:?} vs {fast:?}");
    assert!((old.1 - fast.1).abs() < 0.02, "{old:?} vs {fast:?}");
    assert_eq!(old.2, 0.0);
    assert_eq!(fast.2, 0.0);
}

#[test]
fn pace_headroom_is_monotone_preserves_precision_and_reaches_full_stick() {
    for cap in [1.0, 1.1, 1.2, 1.3, 1.4] {
        let knee = 2.0 - cap;
        let mut prev = 0.;

        for n in 0..=2000 {
            let raw = n as f64 / 1000.;
            let v = pace_to_stick(raw * 5., cap);

            assert!(v >= prev - 1e-12 && v <= 1.0);

            if raw < knee {
                assert!((v - raw).abs() < 1e-12);
            }
            if raw >= cap {
                assert_eq!(v, 1.0);
            }

            prev = v;
        }
    }

    assert!((pace_to_stick(5., 1.2) - 0.95).abs() < 1e-12);
    assert_eq!(pace_to_stick(6., 1.2), 1.0);
}

#[test]
fn synthetic_movement_stress_no_drift_and_body_heading_invariance() {
    // 96 deterministic scenarios, covering varying report rates,
    // intermittent contact, strap wobble, independent head turns,
    // changing pace, all eight step directions and total sensor loss.
    for seed in 0..96u64 {
        let dt = [4, 7, 11, 17][(seed % 4) as usize];
        let params = Params {
            pace_model: 1.,
            speed_headroom: 1.2,
            deadzone: 20.,
            speed_scale: 0.72,
            ..Params::default()
        };
        let start = Instant::now();
        let mut model = Model::default();
        let step_angle = (seed % 8) as f64 * 45.;
        let a = step_angle.to_radians();
        let mut noise = seed + 1;
        let mut last_moving = None;
        let mut clip = 0usize;
        let mut after_loss = 0usize;

        for i in 0..(8000 / dt) {
            let ms = i * dt;
            let t = ms as f64 / 1000.;
            let (amp, valid) = if ms < 500 {
                (0., true)
            } else if ms < 1600 {
                (70., true)
            } else if ms < 3000 {
                (2000., true)
            } else if ms < 4500 {
                (3600., true)
            } else if ms < 6000 {
                (800., true)
            } else if ms < 6800 {
                (0., true)
            } else {
                (3200., false)
            };
            let freq = 1.0 + (seed % 6) as f64 * 0.18;
            let phase = t * std::f64::consts::TAU * freq;
            let l = phase.sin().max(0.);
            let r = (-phase.sin()).max(0.);
            let wobble = (2. + (seed % 9) as f64) * phase.sin();
            let body = (if ms >= 3000 {
                (t - 3.).min(1.0) * 120.
            } else {
                0.
            }) + wobble;
            let head = body + 65. * (t * 1.3).sin();
            let q = [
                (-body.to_radians() / 2.).cos(),
                0.,
                (-body.to_radians() / 2.).sin(),
                0.,
            ];
            noise = noise.wrapping_mul(6364136223846793005).wrapping_add(1);
            let jitter = ((noise >> 32) % 5) as f64 - 2.;
            let foot = |v: f64| {
                Some((
                    (-v * a.sin() + jitter).round() as i16,
                    (v * a.cos() + jitter).round() as i16,
                ))
            };
            let sample = Sample {
                time: start + Duration::from_millis(ms),
                q,
                left: foot(amp * l),
                right: foot(amp * r),
                gl: l > 0.,
                gr: r > 0.,
                fresh_left: valid,
                fresh_right: valid,
            };
            model.update_at(&sample, &params);

            if i == 0 {
                model.recenter(Some(head));
            }

            let (x, y) = model.stick_for_game(Some(head), &params);

            assert!(x.is_finite() && y.is_finite() && x.hypot(y) <= 1.000001);

            if !(500..6800).contains(&ms) {
                assert_eq!((x, y), (0., 0.), "seed={seed} time={ms}");
            }
            if x.hypot(y) > 0.025 {
                last_moving = Some(ms);
                // Convert output back to recentered world angle. Changing
                // head alone must never change that reconstructed vector.
                let (x2, y2) = model.stick_for_game(Some(head + 90.), &params);
                let err = (x2.atan2(y2).to_degrees() - x.atan2(y).to_degrees() - 90. + 180.)
                    .rem_euclid(360.)
                    - 180.;

                assert!(err.abs() < 1e-7);
            }
            if ms >= 6800 {
                after_loss += usize::from(x.hypot(y) > 0.);
            }

            clip += usize::from(x.hypot(y) >= 0.999);
        }

        assert!(
            last_moving.is_some_and(|v| v < 6300),
            "seed={seed} last={last_moving:?}"
        );
        assert_eq!(after_loss, 0);

        let _ = clip; // maximum input is valid in deliberate running.
    }
}

#[test]
fn calibrated_shoe_yaw_preserves_magnitude_and_unmeasured_directions() {
    for mag in [20., 200., 500., 1000., 3000., 10000.] {
        for a in -180..=180 {
            let a = f64::from(a);
            let (x, y) = (mag * a.to_radians().sin(), mag * a.to_radians().cos());
            let w = gait_yaw_weight(a);
            let (u, v) = correct_shoe_yaw(x, y, mag, [12., 3.], w);

            assert!((u.hypot(v) - mag).abs() < 1e-8);

            if a.abs() >= 60. {
                assert_eq!((u, v), (x, y));
            }

            assert!((angle_delta(u.atan2(v).to_degrees(), a)).abs() <= 12.00001);
        }
    }
}

#[test]
fn gait_sustained_slowdown_releases_old_running_energy() {
    let params = Params {
        pace_model: 1.0,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();

    for n in 0..=250 {
        let v = if n < 180 { 1400 } else { 350 };
        let sample = Sample {
            time: start + Duration::from_millis(n * 10),
            q: [1.0, 0.0, 0.0, 0.0],
            left: Some((0, v)),
            right: Some((0, v)),
            gl: true,
            gr: true,
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &params);

        if n == 179 {
            assert!(model.out_speed > 3.7);
        }
        if n == 235 {
            assert!(
                model.out_speed < 1.7,
                "slowdown retained old speed: {}",
                model.out_speed
            );
        }
    }

    assert!(model.out_speed >= 0.99 && model.out_speed < 1.2);
}

#[test]
fn paired_gait_dampens_weak_slip_without_delaying_deliberate_steering() {
    let params = Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        heading_mode: 1.0,
        deadzone: 20.0,
        accel_up: 0.6,
        accel_down: 0.8,
        ..Params::default()
    };
    let mut weak_angles = Vec::new();

    for period in [5, 10, 20] {
        let mut model = Model::default();
        let mut sample = Sample {
            time: Instant::now(),
            q: [1.0, 0.0, 0.0, 0.0],
            left: Some((0, 1000)),
            right: Some((0, 1000)),
            gl: true,
            gr: true,
            fresh_left: true,
            fresh_right: true,
        };
        let advance = |model: &mut Model,
                       sample: &mut Sample,
                       duration: u64,
                       left: (i16, i16),
                       right: (i16, i16)| {
            sample.left = Some(left);
            sample.right = Some(right);
            for _ in 0..duration / period {
                sample.time += Duration::from_millis(period);
                model.update_at(sample, &params);
            }
        };
        let angle = |model: &Model| {
            let (x, y) = model.stick_for_game(None, &params);
            x.atan2(y).to_degrees()
        };

        advance(&mut model, &mut sample, 1200, (0, 1000), (0, 1000));
        assert!(model.out_speed > 2.0);
        // A short, weak 60-degree single-shoe slip during established gait.
        advance(&mut model, &mut sample, 40, (-87, 50), (0, 0));
        let weak_angle = angle(&model);
        assert!(
            (15.0..26.0).contains(&weak_angle),
            "weak slip at {period}ms steered {weak_angle} degrees"
        );
        weak_angles.push(weak_angle);

        advance(&mut model, &mut sample, 160, (0, 1000), (0, 1000));
        assert!(angle(&model).abs() < 2.0);
        // The same angle at normal gait strength must still steer promptly,
        // even before the second shoe corroborates the turn.
        advance(&mut model, &mut sample, 40, (-866, 500), (0, 0));
        assert!(angle(&model) > 40.0, "strong turn at {period}ms");
        advance(&mut model, &mut sample, 80, (-866, 500), (-866, 500));
        assert!(angle_delta(angle(&model), 60.0).abs() < 5.0);
        advance(&mut model, &mut sample, period, (866, -500), (866, -500));
        assert!(angle_delta(angle(&model), -120.0).abs() < 1.0);

        advance(&mut model, &mut sample, 300, (0, 0), (0, 0));
        assert_eq!(model.out_speed, 0.0);
        // After a stop, a genuinely small lateral precision step remains immediate.
        advance(&mut model, &mut sample, period, (30, 0), (0, 0));
        let (x, y) = model.stick_for_game(None, &params);
        assert!(
            x < -0.005 && y.abs() < 1e-8,
            "precision at {period}ms: {x},{y}"
        );
    }

    for angle in &weak_angles[1..] {
        assert!((angle - weak_angles[0]).abs() < 0.1, "{weak_angles:?}");
    }
}

#[test]
fn gait_expiry_precedes_classification_of_first_returning_step() {
    let params = Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        heading_mode: 1.0,
        deadzone: 20.0,
        accel_up: 0.6,
        accel_down: 0.8,
        ..Params::default()
    };
    for period in [5, 10, 20] {
        for gap in [229, 230, 231, 249] {
            let start = Instant::now();
            let mut model = Model::default();
            let mut sample = Sample {
                time: start,
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((0, 1000)),
                right: Some((0, 1000)),
                gl: true,
                gr: true,
                fresh_left: true,
                fresh_right: true,
            };
            for ms in (0..=1200).step_by(period as usize) {
                sample.time = start + Duration::from_millis(ms);
                model.update_at(&sample, &params);
            }
            assert!(model.out_speed > 2.0);
            sample.left = Some((0, 0));
            sample.right = Some((0, 0));
            // No zero report occurs at or beyond the expiry boundary.
            for ms in (period..230).step_by(period as usize) {
                sample.time = start + Duration::from_millis(1200 + ms);
                model.update_at(&sample, &params);
            }
            sample.time = start + Duration::from_millis(1200 + gap);
            sample.left = Some((30, 0));
            model.update_at(&sample, &params);
            let (x, y) = model.stick_for_game(None, &params);
            if gap < 230 {
                assert!(
                    x.abs() < 1e-8 && y > 0.05,
                    "pre-expiry {period}/{gap}: {x},{y}"
                );
            } else {
                assert!(
                    x < -0.01 && x > -0.025 && y.abs() < 1e-8,
                    "post-expiry {period}/{gap}: {x},{y}"
                );
            }
        }
    }
}

#[test]
fn gait_restart_after_stop_preserves_immediate_small_lateral_step() {
    let params = Params {
        pace_model: 1.0,
        ..Params::default()
    };

    for period in [4, 7, 11, 17] {
        let start = Instant::now();
        let mut model = Model::default();
        for ms in (0..1750_u64).step_by(period) {
            let v = if (500..1500).contains(&ms) { 700 } else { 0 };
            model.update_at(
                &Sample {
                    time: start + Duration::from_millis(ms),
                    q: [1.0, 0.0, 0.0, 0.0],
                    left: Some((0, v)),
                    right: Some((0, v)),
                    gl: true,
                    gr: true,
                    fresh_left: true,
                    fresh_right: true,
                },
                &params,
            );
        }
        assert_eq!(model.out_speed, 0.0, "period={period}");
        model.update_at(
            &Sample {
                time: start + Duration::from_millis(1750),
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((100, 0)),
                right: Some((0, 0)),
                gl: true,
                gr: true,
                fresh_left: true,
                fresh_right: true,
            },
            &params,
        );
        let (x, y) = model.stick_for_game(None, &params);
        assert!(x < -0.025 && y.abs() < 1e-8, "period={period}: {x},{y}");
    }
}

#[test]
fn gait_single_shoe_lateral_reversal_preserves_small_measured_input() {
    let params = Params {
        pace_model: 1.0,
        heading_mode: 1.0,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();
    let mut sample = Sample {
        time: start,
        q: [1.0, 0.0, 0.0, 0.0],
        left: Some((0, 0)),
        right: Some((120, 0)),
        gl: true,
        gr: true,
        fresh_left: true,
        fresh_right: true,
    };

    for n in 0..4 {
        sample.time = start + Duration::from_millis(n * 11);
        model.update_at(&sample, &params);
    }

    let (x, y) = model.stick_for_game(Some(90.0), &params);

    assert!(x < -0.03 && y.abs() < 1e-8, "left microstep: {x},{y}");

    sample.time += Duration::from_millis(11);
    sample.right = Some((-90, 0));
    model.update_at(&sample, &params);
    let (x, y) = model.stick_for_game(Some(-90.0), &params);

    assert!(
        x > 0.04 && x < 0.06 && y.abs() < 1e-8,
        "right reversal: {x},{y}"
    );

    sample.right = Some((0, 0));

    for _ in 0..30 {
        sample.time += Duration::from_millis(11);
        model.update_at(&sample, &params);
    }

    assert_eq!(model.out_speed, 0.0);

    sample.right = Some((1000, 0));
    sample.fresh_right = false;
    sample.time += Duration::from_millis(11);
    model.update_at(&sample, &params);

    assert_eq!(
        model.out_speed, 0.0,
        "stale shoe must not generate movement"
    );
}

#[test]
fn precision_small_steps_all_directions_and_noise_rejection() {
    let params = Params {
        pace_model: 1.0,
        deadzone: 20.0,
        speed_scale: 0.72,
        ..Params::default()
    };
    let start = Instant::now();

    for (v, expected) in [
        ((0, 30), (0., 1.)),
        ((0, -30), (0., -1.)),
        ((30, 0), (-1., 0.)),
        ((-30, 0), (1., 0.)),
    ] {
        let mut model = Model::default();
        let mut sample = Sample {
            time: start,
            q: [1., 0., 0., 0.],
            left: Some(v),
            right: Some((0, 0)),
            gl: true,
            gr: true,
            fresh_left: true,
            fresh_right: true,
        };

        for n in 0..20 {
            sample.time = start + Duration::from_millis(n * 4);
            model.update_at(&sample, &params);
        }

        let (x, y) = model.stick_for_game(None, &params);

        assert!(
            x * expected.0 + y * expected.1 > 0.009 && x.hypot(y) < 0.02,
            "microstep {v:?}: {x},{y}"
        );

        sample.left = Some((3, 2));

        for _ in 0..70 {
            sample.time += Duration::from_millis(4);
            model.update_at(&sample, &params);
        }

        assert_eq!(model.out_speed, 0.0);
    }
}

#[test]
fn looking_aside_does_not_steer_body_relative_game_movement() {
    let mut model = Model {
        heading: -88.,
        direction: -88.,
        out_speed: 2.5,
        ..Model::default()
    };
    let params = Params::default();
    model.recenter(Some(10.));

    for body in [-150.0f64, 0., 120., 180.] {
        for head in [-170.0f64, -90., 0., 90., 170.] {
            for local in [-90.0f64, 0., 90., 180.] {
                model.heading = -88. + body;
                model.direction = model.heading + local;
                let (x, y) = model.stick_for_game(Some(10. + head), &params);
                // HMD yaw is positive left; joystick angle is positive right.
                // Convert the HMD-relative stick back into recentered world space.
                let world = x.atan2(y).to_degrees() - head;
                let expected = local - body;
                let err = (world - expected + 180.).rem_euclid(360.) - 180.;

                assert!(
                    err.abs() < 1e-8,
                    "body={body} head={head} step={local} err={err}"
                );
                assert!((x.hypot(y) - 0.5).abs() < 1e-8);
            }
        }
    }
}

#[test]
fn headset_guided_steering_uses_game_heading_not_mismatched_yaw_origins() {
    let mut model = Model {
        heading: -88.0,
        direction: -88.0,
        out_speed: 2.5,
        ..Model::default()
    };
    let params = Params::default();

    assert_eq!(model.stick_for_game(Some(10.0), &params), (0.0, 0.5));

    model.recenter(Some(10.0));
    let head = Params {
        heading_mode: 1.0,
        ..params.clone()
    };
    let (x, y) = model.stick_for_game(Some(100.0), &head);

    assert_eq!((x, y), (0.0, 0.5));

    let (x, y) = model.stick_for_game(Some(100.0), &params);

    assert!((x - 0.5).abs() < 1e-10 && y.abs() < 1e-10);

    model.direction = model.heading + 180.0;
    let (x, y) = model.stick_for_game(Some(100.0), &head);

    assert!(x.abs() < 1e-10 && (y + 0.5).abs() < 1e-10);
}

#[test]
fn responsive_measured_step_reaches_speed_and_stops_faster() {
    fn replay(mode: f32, period_us: u64) -> (u64, u64, f64) {
        let p = Params {
            pace_model: mode,
            accuracy: 0.34,
            ..Params::default()
        };
        let mut model = Model::default();
        let start = Instant::now();
        let mut rise = None;
        let mut fall = None;
        let mut peak: f64 = 0.0;

        for us in (0..=1_600_000).step_by(period_us as usize) {
            let moving = (110_000..880_000).contains(&us);
            let sample = Sample {
                time: start + Duration::from_micros(us),
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((0, if moving { 1400 } else { 0 })),
                right: Some((0, 0)),
                gl: true,
                gr: true,
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &p);
            peak = peak.max(model.out_speed);

            if moving && model.out_speed >= 3.6 {
                rise.get_or_insert(us - 110_000);
            }
            if us >= 880_000 && model.out_speed <= 0.4 {
                fall.get_or_insert(us - 880_000);
            }
        }

        assert_eq!(model.out_speed, 0.0);

        (rise.unwrap(), fall.unwrap(), peak)
    }
    for period in [11_000, 3_667] {
        let legacy = replay(0.0, period);
        let responsive = replay(2.0, period);
        eprintln!(
            "period={period}us legacy={legacy:?} responsive={responsive:?} (rise_us, fall_us, peak)"
        );

        assert!(responsive.0 < legacy.0 / 2);
        assert!(responsive.1 < legacy.1);
        assert!((responsive.2 - legacy.2).abs() < 0.01);
        assert!(responsive.2 <= 4.001);
    }
}

#[test]
fn responsive_reversal_does_not_inherit_forward_speed() {
    let start = Instant::now();
    let params = Params {
        pace_model: 2.0,
        ..Params::default()
    };
    let mut model = Model::default();
    let mut sample = Sample {
        time: start,
        q: [1.0, 0.0, 0.0, 0.0],
        left: Some((0, 1400)),
        right: Some((0, 0)),
        gl: true,
        gr: true,
        fresh_left: true,
        fresh_right: true,
    };

    for n in 0..100 {
        sample.time = start + Duration::from_millis(11 * n);
        model.update_at(&sample, &params);
    }

    assert!(model.stick(0.0).1 > 0.79);

    sample.time += Duration::from_millis(11);
    sample.left = Some((0, -140));
    model.update_at(&sample, &params);
    let (x, y) = model.stick(0.0);

    assert!(
        x.abs() < 1e-8 && (-0.08 - 1e-8..0.0).contains(&y),
        "weak reverse inherited forward speed: {x}, {y}"
    );

    sample.time += Duration::from_millis(11);
    sample.left = Some((140, 0));
    model.update_at(&sample, &params);
    let (x, y) = model.stick(0.0);

    assert!((-0.08 - 1e-8..0.0).contains(&x) && y.abs() < 1e-8);
}

#[test]
fn cruise_requires_uninterrupted_walking_before_engagement() {
    let params = Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        deadzone: 20.0,
        accel_up: 0.6,
        accel_down: 0.8,
        cruise_enabled: 1.0,
        cruise_engage_s: 1.0,
        cruise_speed: 3.5,
        ..Params::default()
    };
    let start = Instant::now();
    let mut m = Model::default();
    let tick = |m: &mut Model, ms: u64, y: i16| {
        m.update_at(
            &Sample {
                time: start + Duration::from_millis(ms),
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((0, y)),
                right: Some((0, y)),
                gl: y != 0,
                gr: y != 0,
                fresh_left: true,
                fresh_right: true,
            },
            &params,
        );
    };
    for ms in (0..200).step_by(10) {
        tick(&mut m, ms, 1800);
    }
    for ms in (200..1200).step_by(10) {
        tick(&mut m, ms, 0);
        if ms >= 430 {
            assert!(!m.moving && m.out_speed == 0.0 && !m.cruise_on);
        }
    }
    tick(&mut m, 1200, 100);
    assert!(!m.cruise_on && m.out_speed < 1.0);
    for ms in (1210..=2250).step_by(10) {
        tick(&mut m, ms, 1800);
    }
    assert!(m.cruise_on);
    for ms in (2260..=2600).step_by(10) {
        tick(&mut m, ms, 0);
    }
    assert!(m.moving && m.cruise_on && m.out_speed >= 3.5);
    for ms in (2610..=2850).step_by(10) {
        tick(&mut m, ms, -1800);
    }
    for ms in (2860..=3200).step_by(10) {
        tick(&mut m, ms, 0);
    }
    assert!(!m.moving && m.out_speed == 0.0 && !m.cruise_on);
}
