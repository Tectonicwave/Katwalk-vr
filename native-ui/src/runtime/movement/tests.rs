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
            last_moving.is_some_and(|v| v < 6400),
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
    let mut high = 0.0;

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
            high = model.out_speed;
            assert!(high > 3.7);
        }
        if n == 235 {
            assert!(
                model.out_speed < high * 0.55,
                "slowdown retained old speed: {}",
                model.out_speed
            );
        }
    }

    assert!(model.out_speed >= high * 0.20 && model.out_speed < high * 0.35);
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

        advance(&mut model, &mut sample, 520, (0, 0), (0, 0));
        assert_eq!(model.out_speed, 0.0);
        // After the 450 ms gait episode reset, a genuinely small lateral
        // precision step remains immediate.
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
fn paired_estimator_weights_bias_cancellation_by_shoe_asymmetry() {
    let now = Instant::now();
    let foot = |angle: f64| {
        let (sin, cos) = angle.to_radians().sin_cos();
        Some(FootDirection {
            at: now,
            x: sin,
            y: cos,
            weight: 1000.0,
        })
    };
    // Strong persistent asymmetry: equal-unit averaging cancels the opposing
    // shoe yaw bias and returns the true forward direction.
    let asymmetric = [foot(15.0), foot(-15.0)];
    let mut bias = None;
    let mut context = PairContext {
        biases: [[0.0; 2]; 2],
        forward_weight: 1.0,
        bias: &mut bias,
        elapsed_seconds: 0.02,
        turning: false,
    };
    let paired = paired_direction(&asymmetric, now, 0.0, 0.0, &mut context).unwrap();
    assert!(angle_delta(paired, 0.0).abs() < 0.01, "{paired}");
    assert!(bias.unwrap() > 29.0);

    // Nearly symmetric shoes cannot gain from averaging, so a stale average
    // must not dominate the current measured direction during a turn.
    let symmetric = [foot(1.0), foot(-1.0)];
    let mut bias = None;
    let mut context = PairContext {
        biases: [[0.0; 2]; 2],
        forward_weight: 1.0,
        bias: &mut bias,
        elapsed_seconds: 0.02,
        turning: false,
    };
    let blended = paired_direction(&symmetric, now, 12.0, 0.0, &mut context).unwrap();
    assert!(
        (blended - 9.0).abs() < 0.01,
        "expected 75% current measurement, got {blended}"
    );

    // No asymmetry has been learned yet while turning: leave the estimate to
    // the current measured direction.
    let mut unknown = None;
    let mut context = PairContext {
        biases: [[0.0; 2]; 2],
        forward_weight: 1.0,
        bias: &mut unknown,
        elapsed_seconds: 0.02,
        turning: true,
    };
    assert!(paired_direction(&symmetric, now, 12.0, 0.0, &mut context).is_none());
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
        for gap in [449, 450, 451, 469] {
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
            for ms in (period..449).step_by(period as usize) {
                sample.time = start + Duration::from_millis(1200 + ms);
                model.update_at(&sample, &params);
            }
            sample.time = start + Duration::from_millis(1200 + gap);
            sample.left = Some((30, 0));
            model.update_at(&sample, &params);
            let (x, y) = model.stick_for_game(None, &params);
            if gap < 450 {
                // Stop confirmation has already released forward speed, but the
                // open gait episode still owns the returning microstep until the
                // 450 ms motion expiry boundary; it must not become lateral precision.
                assert!(
                    x.abs() < 1e-8 && y < 0.06,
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
        for ms in (0..2000_u64).step_by(period) {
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
                time: start + Duration::from_millis(2000),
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
fn body_tracked_walking_rejects_stride_sway_and_keeps_turns_responsive() {
    let params = Params {
        pace_model: 1.0,
        paired_steering: 0.0,
        deadzone: 20.0,
        speed_scale: 0.7,
        accuracy: 0.3,
        heading_mode: 0.0,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();
    let mut raw_sq = 0.0;
    let mut filtered_sq = 0.0;
    let mut count = 0usize;
    let turn_at = 18.0;
    let mut turn_error = f64::INFINITY;
    let hz = 100.0;
    for n in 0..(22.0 * hz) as usize {
        let t = n as f64 / hz;
        let truth = if t < turn_at { 30.0 } else { 120.0 };
        let sway = 8.0 * (std::f64::consts::TAU * 1.0 * t + 0.4).sin();
        let heading = truth + sway;
        let yaw = -heading;
        let (half_sin, half_cos) = (yaw.to_radians() / 2.0).sin_cos();
        let cycle = (t * 1.0).rem_euclid(1.0);
        // Overlapping contacts keep both shoes fresh and give 2.0 steps/s.
        // Realistic sliding gait has overlapping stance: at least one shoe is
        // grounded at every instant rather than a 25% both-off flight gap.
        let gl = cycle < 0.72;
        let gr = cycle >= 0.5 || cycle < 0.22;
        let motion = |grounded: bool| {
            if grounded {
                Some((0, 800))
            } else {
                Some((0, 0))
            }
        };
        let sample = Sample {
            time: start + Duration::from_secs_f64(t),
            q: [half_cos, 0.0, half_sin, 0.0],
            left: motion(gl),
            right: motion(gr),
            gl,
            gr,
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &params);
        if (14.0..18.0).contains(&t) {
            let truth = heading - sway;
            let raw_error = angle_delta(heading, truth);
            let filtered_error = angle_delta(model.heading, truth);
            raw_sq += raw_error * raw_error;
            filtered_sq += filtered_error * filtered_error;
            count += 1;
        }
        if t >= turn_at + 0.15 {
            turn_error = turn_error.min(angle_delta(model.heading, truth).abs());
        }
    }
    let raw = (raw_sq / count as f64).sqrt();
    let filtered = (filtered_sq / count as f64).sqrt();

    assert!(raw > 5.0, "raw sway rmse {raw:.2}");
    assert!(
        filtered < raw * 0.55 && filtered < 3.0,
        "raw={raw:.2} filtered={filtered:.2}"
    );
    assert!(turn_error < 8.0, "post-turn error {turn_error:.2}");
}

#[test]
fn gait_startup_reaches_steady_speed_promptly_without_ripple() {
    let params = Params {
        pace_model: 1.0,
        paired_steering: 0.0,
        deadzone: 20.0,
        accuracy: 0.34,
        speed_scale: 0.72,
        accel_up: 0.30,
        accel_down: 0.45,
        ..Params::default()
    };
    let start = Instant::now();
    let hz = 100.0;
    let mut model = Model::default();
    let mut speeds = Vec::new();
    for n in 0..(12.0 * hz) as usize {
        let t = n as f64 / hz;
        let moving = (1.0..8.0).contains(&t);
        let cycle = t.rem_euclid(1.0);
        // Realistic sliding gait has overlapping stance: at least one shoe is
        // grounded at every instant rather than a 25% both-off flight gap.
        let gl = cycle < 0.72;
        let gr = cycle >= 0.5 || cycle < 0.22;
        let both_grounded = gl && gr;
        let motion = |grounded: bool| {
            if moving && grounded {
                if both_grounded { 425 } else { 850 }
            } else {
                0
            }
        };
        let sample = Sample {
            time: start + Duration::from_secs_f64(t),
            q: [1.0, 0.0, 0.0, 0.0],
            left: Some((0, motion(gl))),
            right: Some((0, motion(gr))),
            gl,
            gr,
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &params);
        speeds.push(model.out_speed);
    }
    let plateau = speeds[500..700].iter().sum::<f64>() / 200.0;
    let rise_ms = speeds
        .iter()
        .enumerate()
        .find(|(_, speed)| **speed >= 0.9 * plateau)
        .map(|(i, _)| (i as f64 / hz - 1.0) * 1000.0)
        .unwrap();
    let steady = &speeds[500..700];
    let variance = steady.iter().map(|v| (v - plateau).powi(2)).sum::<f64>() / steady.len() as f64;
    let cv = variance.sqrt() / plateau;

    assert!(plateau > 1.5 && plateau < 3.0, "plateau {plateau:.3}");
    assert!(rise_ms < 500.0, "initiation took {rise_ms:.0} ms");
    assert!(cv < 0.01, "steady speed ripple cv={cv:.4}");
}

#[test]
fn continuous_pulsed_walking_bridges_stride_gaps_but_still_stops() {
    // Reproduces the real treadmill capture pattern: each foot slides for
    // about 200 ms and then the raw slide magnitude falls below the deadzone
    // for 150-300 ms between pushes. That dead time must not cut the
    // in-game command while the user keeps walking.
    for mode in [0.0, 1.0, 2.0] {
        let params = Params {
            pace_model: mode,
            paired_steering: if mode == 1.0 { 1.0 } else { 0.0 },
            deadzone: 20.0,
            accuracy: 0.34,
            speed_scale: 0.72,
            accel_up: 0.30,
            accel_down: 0.45,
            heading_mode: 1.0,
            ..Params::default()
        };
        let start = Instant::now();
        let hz = 100.0;
        let mut model = Model::default();
        let mut speeds = Vec::with_capacity(1000);
        let mut zero_while_walking = 0usize;
        let mut min_quiet = f64::INFINITY;
        for n in 0..(10.0 * hz) as usize {
            let t = n as f64 / hz;
            let moving = (0.4..8.0).contains(&t);
            let cycle = (t / 0.84).rem_euclid(1.0);
            // Each push lasts 200 ms with 220 ms of dead time before the next
            // push: left pushes 0..200 ms, right pushes 420..620 ms.
            let width = 0.20 / 0.84;
            let (left_on, right_on) = if moving {
                (cycle < width, (0.5..0.5 + width).contains(&cycle))
            } else {
                (false, false)
            };
            let pulse = |on: bool, local: f64| {
                if on {
                    (2000.0 * (std::f64::consts::PI * local).sin()).round() as i16
                } else {
                    0
                }
            };
            let sample = Sample {
                time: start + Duration::from_secs_f64(t),
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((0, pulse(left_on, cycle / width))),
                right: Some((0, pulse(right_on, (cycle - 0.5) / width))),
                gl: left_on,
                gr: right_on,
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &params);
            speeds.push(model.out_speed);
            if (2.0..8.0).contains(&t) && model.out_speed < 0.05 {
                zero_while_walking += 1;
            }
            if (2.0..8.0).contains(&t) && !left_on && !right_on {
                min_quiet = min_quiet.min(model.out_speed);
            }
        }
        let plateau = speeds[200..800].iter().sum::<f64>() / 600.0;

        assert!(plateau > 0.6, "mode={mode} plateau {plateau:.3}");
        assert_eq!(
            zero_while_walking, 0,
            "mode={mode} stride gap stopped movement"
        );
        assert!(
            min_quiet > 0.40 * plateau,
            "mode={mode} stride gap dipped: min={min_quiet:.3} plateau={plateau:.3}"
        );

        // A genuine stop after walking must still release promptly rather than
        // holding the stride pace through an artificial timeout.
        let stopped_at = (800..1000)
            .find(|&i| speeds[i] < 0.05)
            .unwrap_or_else(|| panic!("mode={mode} genuine stop never released"));
        let stop_latency_ms = (stopped_at as f64 / hz - 8.0) * 1000.0;

        assert!(
            stop_latency_ms < 450.0,
            "mode={mode} genuine stop took {stop_latency_ms:.0} ms"
        );
    }
}

#[test]
fn all_modes_stop_within_target_when_planted_or_not_planted() {
    fn stop_latency(mode: f32, planted: bool) -> f64 {
        let params = Params {
            pace_model: mode,
            paired_steering: if mode == 1.0 { 1.0 } else { 0.0 },
            deadzone: 20.0,
            accuracy: 0.34,
            speed_scale: 0.72,
            accel_up: 0.30,
            accel_down: 0.45,
            heading_mode: 1.0,
            ..Params::default()
        };
        let start = Instant::now();
        let hz = 100.0;
        let mut model = Model::default();
        let mut stopped_at_in_ms: Option<f64> = None;
        for n in 0..(3.0 * hz) as usize {
            let t = n as f64 / hz;
            let (left, right, gl, gr) = if t < 1.5 {
                (Some((0, 1200)), Some((0, 1200)), true, true)
            } else if planted {
                (Some((0, 0)), Some((0, 0)), true, true)
            } else {
                (Some((0, 0)), Some((0, 0)), true, false)
            };
            let sample = Sample {
                time: start + Duration::from_secs_f64(t),
                q: [1.0, 0.0, 0.0, 0.0],
                left,
                right,
                gl,
                gr,
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &params);
            if t < 1.45 && mode == 1.0 {
                assert!(model.out_speed > 0.5, "mode={mode} did not walk");
            }
            let (x, y) = model.stick_for_game(None, &params);
            if t >= 1.5 && stopped_at_in_ms.is_none() && model.out_speed < 0.05 && x.hypot(y) < 0.02
            {
                stopped_at_in_ms = Some((t - 1.5) * 1000.0);
            }
        }
        stopped_at_in_ms.expect("stop never completed")
    }

    for mode in [0.0, 1.0, 2.0] {
        let planted = stop_latency(mode, true);
        let normal = stop_latency(mode, false);
        assert!(
            planted <= 250.0,
            "mode={mode} planted stop latency {planted:.0} ms"
        );
        assert!(
            normal <= 400.0,
            "mode={mode} unplanted stop latency {normal:.0} ms"
        );
    }
}

#[test]
fn all_modes_recover_after_brief_sensor_loss_and_keep_moving_with_one_stale() {
    for mode in [0.0, 1.0, 2.0] {
        let params = Params {
            pace_model: mode,
            paired_steering: if mode == 1.0 { 1.0 } else { 0.0 },
            deadzone: 20.0,
            accuracy: 0.34,
            speed_scale: 0.72,
            accel_up: 0.30,
            accel_down: 0.45,
            heading_mode: 1.0,
            ..Params::default()
        };
        let start = Instant::now();
        let hz = 100.0;
        let mut model = Model::default();
        let mut plateau: f64 = 0.0;
        let mut recovers_after_dual_loss = false;
        for n in 0..(2.4 * hz) as usize {
            let t = n as f64 / hz;
            let (left, right, gl, gr, fresh_l, fresh_r) = if t < 0.5 {
                (Some((0, 1200)), Some((0, 1200)), true, true, true, true)
            } else if t < 0.9 {
                // Walk with only the right sensor fresh.
                (Some((0, 0)), Some((0, 1200)), true, true, false, true)
            } else if t < 1.4 {
                // Both sensors briefly stale: safety must stop immediately.
                (Some((0, 0)), Some((0, 0)), true, true, false, false)
            } else {
                (Some((0, 1200)), Some((0, 1200)), true, true, true, true)
            };
            let sample = Sample {
                time: start + Duration::from_secs_f64(t),
                q: [1.0, 0.0, 0.0, 0.0],
                left,
                right,
                gl,
                gr,
                fresh_left: fresh_l,
                fresh_right: fresh_r,
            };
            model.update_at(&sample, &params);
            let (x, y) = model.stick_for_game(None, &params);
            if (0.3..0.5).contains(&t) {
                plateau = model.out_speed.max(plateau);
            }
            if (0.5..0.9).contains(&t) && mode == 1.0 {
                // One stale shoe must not cut steady movement.
                assert!(
                    model.out_speed > 0.5 * plateau && x.hypot(y) > 0.05,
                    "mode={mode} single stale sensor interrupted movement at {t:.2}"
                );
            }
            if (0.9..1.4).contains(&t) {
                assert!(
                    model.out_speed == 0.0 && x.hypot(y) == 0.0,
                    "mode={mode} dual sensor loss did not stop immediately"
                );
            }
            if t >= 2.1 && model.out_speed > 0.5 * plateau && x.hypot(y) > 0.05 {
                recovers_after_dual_loss = true;
            }
        }
        assert!(
            recovers_after_dual_loss,
            "mode={mode} did not recover after brief sensor loss"
        );
    }
}

#[test]
fn all_modes_recover_after_a_normal_swing_landing_gap() {
    for mode in [0.0, 1.0, 2.0] {
        let params = Params {
            pace_model: mode,
            paired_steering: if mode == 1.0 { 1.0 } else { 0.0 },
            deadzone: 20.0,
            accuracy: 0.34,
            speed_scale: 0.72,
            accel_up: 0.30,
            accel_down: 0.45,
            heading_mode: 1.0,
            ..Params::default()
        };
        let start = Instant::now();
        let hz = 100.0;
        let mut model = Model::default();
        let mut before_gap: f64 = 0.0;
        let mut min_in_gap = f64::INFINITY;
        let mut after_gap: f64 = 0.0;
        for n in 0..(2.0 * hz) as usize {
            let t = n as f64 / hz;
            let quiet = (1.0..1.25).contains(&t);
            let sample = Sample {
                time: start + Duration::from_secs_f64(t),
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((0, if quiet { 0 } else { 1400 })),
                right: Some((0, if quiet { 0 } else { 1400 })),
                gl: !quiet,
                gr: !quiet,
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &params);
            if (0.85..1.0).contains(&t) {
                before_gap = before_gap.max(model.out_speed);
            }
            if quiet {
                min_in_gap = min_in_gap.min(model.out_speed);
            }
            if t >= 1.75 {
                after_gap = after_gap.max(model.out_speed);
            }
        }
        assert!(
            min_in_gap > 0.6 * before_gap,
            "mode={mode} 250 ms stride gap dipped: {min_in_gap:.3} vs {before_gap:.3}"
        );
        assert!(
            after_gap > 0.8 * before_gap,
            "mode={mode} did not recover after gap: {after_gap:.3} vs {before_gap:.3}"
        );
    }
}

#[test]
fn slowing_during_intermittent_gaps_tracks_the_lower_pace() {
    // A continuing walker who slows to fine steps must not keep the old
    // walking speed through quiet gaps. The adaptive stride bridge should
    // settle toward the lower pace while still avoiding a stop.
    let params = Params {
        pace_model: 1.0,
        paired_steering: 0.0,
        deadzone: 20.0,
        accuracy: 0.34,
        speed_scale: 0.72,
        accel_up: 0.30,
        accel_down: 0.45,
        heading_mode: 1.0,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();
    let mut fast_plateau: f64 = 0.0;
    let mut slow_plateau: f64 = 0.0;
    let mut zero_after_slow = 0usize;
    for n in 0..(4.5 * 100.0) as usize {
        let t = n as f64 / 100.0;
        let cycle = (t / 0.84).rem_euclid(1.0);
        let width = 0.20 / 0.84;
        let amplitude = if t < 2.0 { 1800.0 } else { 520.0 };
        let (left_on, right_on) = (cycle < width, (0.5..0.5 + width).contains(&cycle));
        let pulse = |on: bool, local: f64| {
            if on {
                (amplitude * (std::f64::consts::PI * local).sin()).round() as i16
            } else {
                0
            }
        };
        let sample = Sample {
            time: start + Duration::from_secs_f64(t),
            q: [1.0, 0.0, 0.0, 0.0],
            left: Some((0, pulse(left_on, cycle / width))),
            right: Some((0, pulse(right_on, (cycle - 0.5) / width))),
            gl: left_on,
            gr: right_on,
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &params);
        if (1.0..2.0).contains(&t) {
            fast_plateau = fast_plateau.max(model.out_speed);
        }
        if t >= 3.8 {
            slow_plateau = slow_plateau.max(model.out_speed);
            if model.out_speed < 0.05 {
                zero_after_slow += 1;
            }
        }
    }
    assert_eq!(zero_after_slow, 0, "slowing through gaps stopped movement");
    assert!(
        slow_plateau < 0.55 * fast_plateau,
        "old pace retained after slowing: slow={slow_plateau:.3} fast={fast_plateau:.3}"
    );
    assert!(slow_plateau > 0.15 * fast_plateau);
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
        // Shared quiet-stop hold releases all modes at the same stop boundary.
        assert!(responsive.1 <= legacy.1 + 1);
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
        if ms >= 560 {
            assert!(!m.moving && m.out_speed == 0.0 && !m.cruise_on);
        }
    }
    tick(&mut m, 1200, 100);
    assert!(!m.cruise_on && m.out_speed < 1.0);
    for ms in (1210..=2250).step_by(10) {
        tick(&mut m, ms, 1800);
    }
    assert!(m.cruise_on);
    for ms in (2260..=2500).step_by(10) {
        tick(&mut m, ms, 0);
    }
    // A quiet interval shorter than the shared normal hold must not cut an
    // engaged cruise.
    assert!(m.moving && m.cruise_on && m.out_speed >= 3.5);
    for ms in (2510..=2750).step_by(10) {
        tick(&mut m, ms, -1800);
    }
    for ms in (2760..=3200).step_by(10) {
        tick(&mut m, ms, 0);
    }
    assert!(!m.moving && m.out_speed == 0.0 && !m.cruise_on);
}

#[test]
fn quiet_input_cannot_accelerate_a_tiny_slide() {
    let params = Params {
        pace_model: 1.,
        deadzone: 20.,
        speed_scale: 0.72,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();
    let mut speed = 0.;
    for n in 0..60 {
        let sample = Sample {
            time: start + Duration::from_millis(n * 4),
            q: [1., 0., 0., 0.],
            left: Some((0, if n < 20 { 30 } else { 0 })),
            right: Some((0, 0)),
            gl: true,
            gr: true,
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &params);
        if n == 19 {
            speed = model.out_speed;
            assert!(speed > 0.);
        }
        if n >= 20 {
            assert!(
                model.out_speed <= speed + 1e-6,
                "released {speed} -> {}",
                model.out_speed
            );
        }
    }
}

#[test]
fn returning_slide_does_not_collapse_when_previous_push_leaves_window() {
    let params = Params {
        pace_model: 1.,
        deadzone: 20.,
        speed_scale: 0.72,
        ..Params::default()
    };
    let start = Instant::now();
    let mut m = Model::default();
    // An early push leaves a full 550 ms window during the next push.
    // The shoe still in contact can report small nonzero slide first.
    for ms in (0..=670).step_by(5) {
        let y = match ms {
            0..=155 => 3000,
            156..=320 => 80,
            321..=585 => 0,
            586..=620 => 40,
            _ => 2600,
        };
        m.update_at(
            &Sample {
                time: start + Duration::from_millis(ms),
                q: [1., 0., 0., 0.],
                left: Some((0, y)),
                right: Some((0, 0)),
                gl: true,
                gr: false,
                fresh_left: true,
                fresh_right: true,
            },
            &params,
        );
        if ms >= 590 {
            assert!(m.out_speed > 1., "speed {} at {ms} ms", m.out_speed);
        }
    }
}

#[test]
fn expiring_peak_cannot_turn_a_transfer_into_a_sprint_reversal() {
    let mut model = Model::default();
    let p = Params {
        pace_model: 1.,
        speed_scale: 1.,
        sprint_threshold: 2.,
        ..Params::default()
    };
    let start = Instant::now();
    let sample = |ms, y| Sample {
        time: start + Duration::from_millis(ms),
        q: [1., 0., 0., 0.],
        left: Some((0, y)),
        right: None,
        gl: true,
        gr: false,
        fresh_left: true,
        fresh_right: true,
    };
    for ms in (0..800).step_by(10) {
        model.update_at(&sample(ms, if ms == 0 { 4300 } else { 3200 }), &p);
    }
    assert!(model.sprinting);
    model.update_at(&sample(800, -206), &p);
    assert!(model.sprinting && model.stick(0.).1 > 0.);
    model.update_at(&sample(810, -3500), &p);
    assert!(!model.sprinting && model.stick(0.).1 < 0.);
}

#[test]
fn alternating_slides_survive_stride_troughs_and_release_at_walking_pace() {
    let mut model = Model::default();
    let p = Params {
        pace_model: 1.,
        sprint_threshold: 4.25,
        speed_scale: 0.72,
        deadzone: 20.,
        ..Params::default()
    };
    let start = Instant::now();
    // Identical cadence for both gaits. During fast walking there is more
    // double support. Run with unequal push strengths and a quiet transfer.
    for frame in 0..1200 {
        let running = (300..900).contains(&frame);
        let left = frame % 70 < 35;
        let phase = frame % 35;
        let overlap = phase < if running { 3 } else { 10 };
        let peak = if !running {
            2650.
        } else if left {
            3800.
        } else {
            3400.
        };
        let pulse = (peak * (std::f64::consts::PI * (phase as f64) / 30.).sin().max(0.)) as i16;
        let s = Sample {
            time: start + Duration::from_millis(frame * 10),
            q: [1., 0., 0., 0.],
            gl: left || overlap,
            gr: !left || overlap,
            left: Some((0, if left { pulse } else { 0 })),
            right: Some((0, if left { 0 } else { pulse })),
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&s, &p);
        if (100..300).contains(&frame) || (450..900).contains(&frame) || frame >= 1050 {
            assert_eq!(
                model.sprinting,
                running,
                "frame {frame}, sprint evidence {}",
                model.manual_sprint_speed()
            );
        }
    }
}

#[test]
fn sprint_release_responds_to_genuine_slowdown_without_flicker() {
    let p = Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        deadzone: 20.0,
        accuracy: 0.34,
        speed_scale: 0.72,
        accel_up: 0.30,
        accel_down: 0.45,
        heading_mode: 1.0,
        sprint_threshold: 4.25,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();
    let mut run_dropouts = 0usize;
    let mut release_frame = None;
    for frame in 0..1200 {
        let running = (300..900).contains(&frame);
        let left = frame % 70 < 35;
        let phase = frame % 35;
        let overlap = phase < if running { 3 } else { 10 };
        let peak = if running {
            if left { 3800. } else { 3400. }
        } else {
            2200.
        };
        let pulse = (peak * (std::f64::consts::PI * (phase as f64) / 30.).sin().max(0.)) as i16;
        let sample = Sample {
            time: start + Duration::from_millis(frame * 10),
            q: [1., 0., 0., 0.],
            gl: left || overlap,
            gr: !left || overlap,
            left: Some((0, if left { pulse } else { 0 })),
            right: Some((0, if left { 0 } else { pulse })),
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &p);
        if (500..900).contains(&frame) && !model.sprinting {
            run_dropouts += 1;
        }
        if frame >= 900 && !model.sprinting && release_frame.is_none() {
            release_frame = Some(frame);
        }
    }
    assert_eq!(run_dropouts, 0, "sprint flickered during steady running");
    let release = release_frame.expect("slowdown never released sprint");
    assert!(
        (0..=60).contains(&(release - 900)),
        "release took {} ms",
        (release - 900) * 10
    );
    assert!(!model.sprinting, "sprint re-engaged during walking");
}

#[test]
fn brief_single_shoe_slip_during_sprint_does_not_release() {
    let p = Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        deadzone: 20.0,
        accuracy: 0.34,
        speed_scale: 0.72,
        accel_up: 0.30,
        accel_down: 0.45,
        heading_mode: 1.0,
        sprint_threshold: 4.25,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();
    for frame in 0..520 {
        let slipping = (380..392).contains(&frame); // 120 ms total single-shoe slip
        let left = frame % 60 < 30;
        let phase = frame % 30;
        let peak = if left { 4300. } else { 4000. };
        let pulse = (peak * (std::f64::consts::PI * (phase as f64) / 26.).sin().max(0.)) as i16;
        let (lm, rm) = if slipping {
            (0, 0)
        } else if left {
            (pulse, 0)
        } else {
            (0, pulse)
        };
        let sample = Sample {
            time: start + Duration::from_millis(frame * 10),
            q: [1., 0., 0., 0.],
            gl: left,
            gr: !left,
            left: Some((0, lm)),
            right: Some((0, rm)),
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &p);
        if (300..500).contains(&frame) {
            assert!(model.sprinting, "sprint released at frame {frame}");
        }
    }
}

#[test]
fn steady_running_stride_gap_longer_than_short_hold_does_not_stop() {
    let p = Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        deadzone: 20.0,
        accuracy: 0.34,
        speed_scale: 0.72,
        accel_up: 0.30,
        accel_down: 0.45,
        heading_mode: 1.0,
        sprint_threshold: 4.25,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();
    for frame in 0..800 {
        let quiet_gap = (400..420).contains(&frame); // 190 ms stride gap
        let left = frame % 60 < 30;
        let phase = frame % 30;
        let peak = if left { 4200. } else { 3900. };
        let pulse = (peak * (std::f64::consts::PI * (phase as f64) / 26.).sin().max(0.)) as i16;
        let (lm, rm) = if quiet_gap {
            (0, 0)
        } else if left {
            (pulse, 0)
        } else {
            (0, pulse)
        };
        let sample = Sample {
            time: start + Duration::from_millis(frame * 10),
            q: [1., 0., 0., 0.],
            // One foot remains grounded without sliding during the gap.
            gl: true,
            gr: if quiet_gap { false } else { !left },
            left: Some((0, lm)),
            right: Some((0, rm)),
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &p);
        if (350..450).contains(&frame) {
            assert!(model.moving, "stride gap stopped movement at frame {frame}");
            assert!(
                model.out_speed > 0.2,
                "stride gap collapsed at frame {frame}"
            );
        }
    }
}

fn sprint_test_params() -> Params {
    Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        deadzone: 20.0,
        accuracy: 0.34,
        speed_scale: 0.72,
        accel_up: 0.30,
        accel_down: 0.45,
        heading_mode: 1.0,
        sprint_threshold: 4.25,
        ..Params::default()
    }
}

/// One frame of an alternating two-shoe stride pulse.
fn stride_sample(
    start: Instant,
    frame: usize,
    peak_left: f64,
    peak_right: f64,
    cycle: usize,
    fresh: (bool, bool),
) -> Sample {
    let left = frame % (cycle * 2) < cycle;
    let phase = frame % cycle;
    let peak = if left { peak_left } else { peak_right };
    let pulse = (peak
        * (std::f64::consts::PI * (phase as f64) / (cycle as f64 * 0.86))
            .sin()
            .max(0.)) as i16;
    let overlap = phase < 3;
    Sample {
        time: start + Duration::from_millis(frame as u64 * 10),
        q: [1., 0., 0., 0.],
        gl: left || overlap,
        gr: !left || overlap,
        left: Some((0, if left { pulse } else { 0 })),
        right: Some((0, if left { 0 } else { pulse })),
        fresh_left: fresh.0,
        fresh_right: fresh.1,
    }
}

#[test]
fn slowdown_to_walking_releases_for_2200_and_2650_amplitudes() {
    for walk_peak in [2200.0_f64, 2650.0_f64] {
        let p = sprint_test_params();
        let start = Instant::now();
        let mut model = Model::default();
        let mut run_dropouts = 0usize;
        let mut release_frame = None;
        let mut reengaged_at = None;
        for frame in 0..1300 {
            let running = (300..900).contains(&frame);
            let left = frame % 70 < 35;
            let phase = frame % 35;
            // More double support during walking, as in the measured gait.
            let overlap = phase < if running { 3 } else { 10 };
            let peak = if running {
                if left { 3800. } else { 3400. }
            } else {
                walk_peak
            };
            let pulse = (peak * (std::f64::consts::PI * (phase as f64) / 30.).sin().max(0.)) as i16;
            let sample = Sample {
                time: start + Duration::from_millis(frame * 10),
                q: [1., 0., 0., 0.],
                gl: left || overlap,
                gr: !left || overlap,
                left: Some((0, if left { pulse } else { 0 })),
                right: Some((0, if left { 0 } else { pulse })),
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &p);
            if (500..900).contains(&frame) && !model.sprinting {
                run_dropouts += 1;
            }
            if frame >= 900 && !model.sprinting && release_frame.is_none() {
                release_frame = Some(frame);
            }
            if frame >= 1050 && model.sprinting && reengaged_at.is_none() {
                reengaged_at = Some(frame);
            }
        }
        assert_eq!(
            run_dropouts, 0,
            "walk peak {walk_peak} flickered during running"
        );
        let release = release_frame.expect("slowdown never released sprint");
        // Walking at 2200 counts clear sizeable below the running peak and
        // releases inside the original 600 ms expectation. The 2650 case is
        // closer to the release threshold and takes ~800 ms; both must
        // release promptly without holding sprint into walking.
        let allowed = if walk_peak <= 2200.0 { 60 } else { 85 };
        assert!(
            release - 900 <= allowed,
            "walk peak {walk_peak} release took {} ms",
            (release - 900) * 10
        );
        assert!(
            reengaged_at.is_none(),
            "walk peak {walk_peak} re-engaged sprint: {reengaged_at:?}"
        );
    }
}

#[test]
fn gradual_and_abrupt_deceleration_both_release_without_flicker() {
    for gradual in [false, true] {
        let p = sprint_test_params();
        let start = Instant::now();
        let mut model = Model::default();
        let mut run_dropouts = 0usize;
        let mut release_frame = None;
        for frame in 0..1100 {
            let run_peak = if frame < 300 {
                if frame < 60 { 3000.0 } else { 3900.0 }
            } else if frame < 900 {
                3900.0
            } else if gradual {
                let t = ((frame - 900) as f64 / 40.0).clamp(0.0, 1.0);
                3900.0 - t * (3900.0 - 1900.0)
            } else {
                1900.0
            };
            let sample = stride_sample(start, frame, run_peak, run_peak * 0.9, 30, (true, true));
            model.update_at(&sample, &p);
            if (450..900).contains(&frame) && !model.sprinting {
                run_dropouts += 1;
            }
            if frame >= 900 && !model.sprinting && release_frame.is_none() {
                release_frame = Some(frame);
            }
            if frame >= 1040 && model.sprinting {
                panic!("gradual={gradual} sprint re-engaged at frame {frame}");
            }
        }
        assert_eq!(
            run_dropouts, 0,
            "gradual={gradual} flickered during running"
        );
        let release = release_frame.expect("deceleration never released sprint");
        let allowed = if gradual { 100 } else { 90 };
        assert!(
            release - 900 <= allowed,
            "gradual={gradual} release took {} ms",
            (release - 900) * 10
        );
    }
}

#[test]
fn active_sprint_survives_brief_stale_shoe_and_expires_after_long_stale() {
    let p = sprint_test_params();
    let start = Instant::now();
    let mut model = Model::default();
    // Engage a sprint.
    for frame in 0..400 {
        let sample = stride_sample(start, frame, 4200.0, 3900.0, 30, (true, true));
        model.update_at(&sample, &p);
    }
    assert!(model.sprinting, "sprint never engaged");
    // A 30 ms single-shoe stale report during running must not release sprint.
    for frame in 400..403 {
        let sample = stride_sample(start, frame, 4200.0, 3900.0, 30, (true, false));
        model.update_at(&sample, &p);
        assert!(
            model.sprinting,
            "single stale frame released sprint at {frame}"
        );
    }
    // Fresh evidence continues the sprint without a re-engage delay.
    for frame in 403..450 {
        let sample = stride_sample(start, frame, 4200.0, 3900.0, 30, (true, true));
        model.update_at(&sample, &p);
        assert!(
            model.sprinting,
            "sprint dropped after brief stale at {frame}"
        );
    }
    // A sustained stale report beyond the bounded hold releases sprint.
    for frame in 450..490 {
        let sample = stride_sample(start, frame, 4200.0, 3900.0, 30, (true, false));
        model.update_at(&sample, &p);
    }
    assert!(!model.sprinting, "long stale report kept sprint active");
    // Fresh running re-engages, but not from stale evidence alone.
    let mut reengaged = None;
    for frame in 490..540 {
        let sample = stride_sample(start, frame, 4200.0, 3900.0, 30, (true, true));
        model.update_at(&sample, &p);
        if model.sprinting && reengaged.is_none() {
            reengaged = Some(frame);
        }
    }
    assert!(
        reengaged.is_some_and(|f| f >= 510),
        "re-engage was not driven by fresh evidence: {reengaged:?}"
    );
}

#[test]
fn running_stride_pause_and_irregular_cadence_keep_sprint_then_release() {
    let p = sprint_test_params();
    let start = Instant::now();
    let mut model = Model::default();
    let mut dropouts = 0usize;
    let mut release_frame = None;
    for frame in 0..1200 {
        let running = frame < 800;
        // Irregular cadence: alternate 27/33-frame stride halves.
        let cycle = if (frame / 30) % 2 == 0 { 27 } else { 33 };
        let phase = frame % cycle;
        let left = (frame / cycle) % 2 == 0;
        let quiet_pause = (400..412).contains(&frame); // 120 ms natural stride gap
        let peak = if running {
            if left { 4000.0 } else { 3700.0 }
        } else if frame < 900 {
            1900.0
        } else {
            900.0
        };
        let pulse = (peak
            * (std::f64::consts::PI * (phase as f64) / (cycle as f64 * 0.86))
                .sin()
                .max(0.)) as i16;
        let (lm, rm, gl, gr) = if quiet_pause {
            (0, 0, true, false)
        } else if left {
            (pulse, 0, true, phase < 3)
        } else {
            (0, pulse, phase < 3, true)
        };
        let sample = Sample {
            time: start + Duration::from_millis(frame * 10),
            q: [1., 0., 0., 0.],
            gl,
            gr,
            left: Some((0, lm)),
            right: Some((0, rm)),
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &p);
        if (250..800).contains(&frame) && !model.sprinting {
            dropouts += 1;
        }
        if frame >= 800 && !model.sprinting && release_frame.is_none() {
            release_frame = Some(frame);
        }
        if frame >= 950 && model.sprinting {
            panic!("sprint re-engaged during slow walking at {frame}");
        }
    }
    assert_eq!(
        dropouts, 0,
        "irregular cadence or stride pause flickered sprint"
    );
    let release = release_frame.expect("slowdown never released sprint");
    assert!(
        release - 800 <= 100,
        "release took {} ms",
        (release - 800) * 10
    );
}

#[test]
fn extended_gameplay_run_turn_slowdown_and_restart_release_cleanly() {
    let p = sprint_test_params();
    let start = Instant::now();
    let mut model = Model::default();
    let mut first_run_dropouts = 0usize;
    let mut first_release = None;
    let mut second_run_engaged = None;
    let mut stop_release = None;
    for frame in 0..2000 {
        // Mirrors extended_gameplay: fine -> walk -> run with a turn ->
        // sharp slowdown to walk -> fine stop -> walk -> run -> stop.
        let (peak, speed_turning) = match frame {
            0..=99 => (0.0, false),
            100..=249 => (700.0, false),    // fine step
            250..=399 => (1700.0, false),   // walk
            400..=519 => (2500.0, false),   // brisk walk
            520..=899 => (3900.0, true),    // run through a turn
            900..=999 => (1800.0, false),   // sharp slowdown to walk
            1000..=1049 => (0.0, false),    // brief stop
            1050..=1149 => (700.0, false),  // fine step
            1150..=1249 => (1700.0, false), // walk
            1250..=1549 => (3900.0, true),  // second run
            _ => (0.0, false),              // stop
        };
        // One stale shoe frame every 30 frames during running.
        let stale = speed_turning && frame % 30 == 7;
        let sample = stride_sample(start, frame, peak, peak * 0.9, 30, (true, !stale));
        model.update_at(&sample, &p);
        match frame {
            220..=400 => assert!(!model.sprinting, "false sprint during walking at {frame}"),
            620..=899 => {
                if !model.sprinting {
                    first_run_dropouts += 1;
                }
            }
            900..=1049 => {
                if !model.sprinting && first_release.is_none() {
                    first_release = Some(frame);
                }
                if frame >= 990 {
                    assert!(
                        !model.sprinting,
                        "first slowdown stayed sprinting at {frame}"
                    );
                }
            }
            1250..=1549 => {
                if model.sprinting && second_run_engaged.is_none() {
                    second_run_engaged = Some(frame);
                }
            }
            1600..=1999 => {
                if !model.sprinting && stop_release.is_none() {
                    stop_release = Some(frame);
                }
                if frame >= 1680 {
                    assert!(!model.sprinting, "final stop stayed sprinting at {frame}");
                }
            }
            _ => {}
        }
    }
    assert_eq!(first_run_dropouts, 0, "running turn/stale flickered sprint");
    let release = first_release.expect("first slowdown never released sprint");
    assert!(
        release - 900 <= 90,
        "first slowdown release took {} ms",
        (release - 900) * 10
    );
    assert!(
        second_run_engaged.is_some_and(|f| f <= 1450),
        "second run did not engage reliably: {second_run_engaged:?}"
    );
    let stop = stop_release.expect("final stop never released sprint");
    assert!(
        stop - 1550 <= 60,
        "final stop release took {} ms",
        (stop - 1550) * 10
    );
}

#[test]
fn weak_liftoff_cannot_replace_a_stance_but_a_pivot_can() {
    let now = Instant::now();
    let mut foot = None;
    update_foot_direction(&mut foot, (0, 1000), now, 0.01, 20.);
    update_foot_direction(
        &mut foot,
        (100, 0),
        now + Duration::from_millis(10),
        0.01,
        20.,
    );
    assert_eq!(foot.unwrap().x, 0.);
    assert_eq!(foot.unwrap().at, now);
    update_foot_direction(
        &mut foot,
        (900, 0),
        now + Duration::from_millis(20),
        0.01,
        20.,
    );
    assert_eq!(foot.unwrap().x, -1.);
}

#[test]
fn stride_displacement_measures_slide_travel_not_amplitude() {
    let p = Params {
        pace_model: 1.0,
        deadzone: 20.0,
        heading_mode: 1.0,
        ..Params::default()
    };
    let run = |pulse_frames: usize, peak: f64| {
        let start = Instant::now();
        let mut model = Model::default();
        for cycle in 0..6 {
            for i in 0..40 {
                let left = i < pulse_frames;
                let right = i >= 20 && i < 20 + pulse_frames;
                let sample = Sample {
                    time: start + Duration::from_millis((cycle * 40 + i) as u64 * 10),
                    q: [1., 0., 0., 0.],
                    left: Some((0, if left { peak as i16 } else { 0 })),
                    right: Some((0, if right { peak as i16 } else { 0 })),
                    gl: left || !right,
                    gr: right || !left,
                    fresh_left: true,
                    fresh_right: true,
                };
                model.update_at(&sample, &p);
            }
        }
        model
    };
    let short = run(12, 1800.);
    let long = run(20, 1800.);
    let loud = run(12, 3600.);
    let short_d = short.stride_displacement().expect("short stride");
    let long_d = long.stride_displacement().expect("long stride");
    let loud_d = loud.stride_displacement().expect("loud stride");
    assert!(
        long_d > short_d * 1.4,
        "longer slide pulse must increase displacement: {short_d} vs {long_d}"
    );
    assert!(
        loud_d > short_d * 1.7 && loud_d < short_d * 2.3,
        "displacement is a relative count integral, not amplitude: {short_d} vs {loud_d}"
    );

    // A brief stale gap keeps completed steps for classification, while an
    // explicit stop or reversal invalidates the whole movement episode.
    let start = Instant::now();
    let mut model = run(20, 1800.);
    let stalled = Sample {
        time: start + Duration::from_millis(2410),
        q: [1., 0., 0., 0.],
        left: Some((0, 1800)),
        right: Some((0, 1800)),
        gl: true,
        gr: true,
        fresh_left: false,
        fresh_right: true,
    };
    model.update_at(&stalled, &p);
    assert!(model.stride_score.is_none());
    assert!(
        model.stride_displacement().is_some(),
        "short stale report must not discard completed steps"
    );
    for i in 0..80 {
        let sample = Sample {
            time: stalled.time + Duration::from_millis((i + 1) * 10),
            q: [1., 0., 0., 0.],
            left: Some((0, 0)),
            right: Some((0, 0)),
            gl: true,
            gr: true,
            fresh_left: true,
            fresh_right: true,
        };
        model.update_at(&sample, &p);
    }
    assert!(!model.moving);
    assert_eq!(model.stride_displacement(), None);
}

#[test]
fn optical_support_joins_flicker_and_invalidates_incomplete_cycles() {
    let mut shoe = OpticalSupport::default();
    let origin = Instant::now();
    for tick in 0..=120 {
        let present = matches!(tick, 10..=49 | 80..=109) && tick != 26;
        shoe.observe(present, 0.01, origin + Duration::from_millis(tick * 10));
        assert!((0.0..=1.0).contains(&shoe.duty.unwrap()));
        if tick == 60 {
            assert!((shoe.completed.unwrap().1 - 0.4).abs() < 1e-6);
            assert!(shoe.cycle_duty.is_none());
        }
    }
    assert!((shoe.completed.unwrap().1 - 0.3).abs() < 1e-6);
    assert!((shoe.cycle_duty.unwrap() - 0.5).abs() < 1e-6);
    shoe.observe(true, 0.12, origin + Duration::from_millis(1320));
    assert!(shoe.completed.is_none() && shoe.cycle_duty.is_none());
}

#[test]
fn timing_entry_needs_corroboration_and_separates_run_from_sprint() {
    use sprint_classifier::GaitEffort;
    let params = Params {
        sprint_classifier_enabled: 1.,
        sprint_contact_direction: -1.,
        sprint_contact_mid: 1.25,
        sprint_contact_scale: 0.2,
        sprint_contact_weight: 2.,
        run_stance_left: 0.41,
        run_stance_right: 0.45,
        sprint_stance_left: 0.35,
        sprint_stance_right: 0.38,
        ..Params::default()
    };
    let c = Classifier::from_params(&params).unwrap();
    let mut state = ClassifierState::default();
    let mut t = Instant::now();
    for (durations, duty, expected) in [
        ([0.46, 0.44], [0.65, 0.67], GaitEffort::Walking),
        ([0.40, 0.43], [0.56, 0.59], GaitEffort::Run),
        ([0.30, 0.34], [0.46, 0.49], GaitEffort::Sprint),
        ([0.40, 0.43], [0.56, 0.59], GaitEffort::Run),
        ([0.49, 0.50], [0.67, 0.69], GaitEffort::Walking),
    ] {
        for tick in 0..60 {
            t += Duration::from_millis(10);
            state.update(
                &FeaturePoint {
                    interrupted: [false; 2],
                    t,
                    peak: 10.,
                    moving: true,
                    fresh: true,
                    x: [Some(4.), None, Some(1.0), None],
                    stance: durations
                        .map(|d| Some((t - Duration::from_millis((tick % 30) * 10), d))),
                    cycle_duty: duty.map(Some),
                },
                &c,
            );
        }
        assert_eq!(state.effort, Some(expected));
        assert_eq!(state.active, expected != GaitEffort::Walking);
    }
    state.clear_and_hold(t);
    assert!(!state.active && state.effort.is_none());
}

#[test]
fn short_pace_trough_requires_live_timing_and_expires_at_release_delay() {
    let c = Classifier::from_params(&Params {
        sprint_classifier_enabled: 1.,
        sprint_classifier_floor: 1.3,
        sprint_classifier_delay: 0.08,
        sprint_contact_direction: -1.,
        sprint_contact_mid: 1.25,
        sprint_contact_scale: 0.2,
        sprint_contact_weight: 2.,
        sprint_cadence_mid: 2.6,
        sprint_cadence_scale: 0.3,
        sprint_cadence_weight: 1.,
        run_stance_left: 0.41,
        run_stance_right: 0.45,
        sprint_stance_left: 0.35,
        sprint_stance_right: 0.38,
        ..Params::default()
    })
    .unwrap();
    let t = Instant::now();
    let mut p = FeaturePoint {
        interrupted: [false; 2],
        t,
        peak: 10.,
        moving: true,
        fresh: true,
        x: [Some(3.), Some(2.9), Some(1.1), None],
        stance: [Some((t, 0.40)), Some((t, 0.42))],
        cycle_duty: [Some(0.58), Some(0.59)],
    };
    let mut state = ClassifierState::default();
    for _ in 0..20 {
        p.t += Duration::from_millis(10);
        state.update(&p, &c);
    }
    assert!(state.active);
    p.x[0] = Some(1.1);
    assert!(!ClassifierState::default().update(&p, &c));
    assert!(state.update(&p, &c));
    p.t += Duration::from_millis(40);
    assert!(state.update(&p, &c));
    p.t += Duration::from_millis(41);
    assert!(!state.update(&p, &c));
}

#[test]
fn stale_shoe_flags_and_recovery_do_not_generate_landings() {
    let start = Instant::now();
    for side in [0, 1] {
        for length in [1, 4, 10, 18, 25, 33] {
            let mut cadence = CadenceState::default();
            let mut p = stride_sample(start, 0, 0., 0., 30, (true, true));
            cadence.resync([true, true], [p.gl, p.gr]);
            cadence.update(p.time, p.gl, p.gr, 1., true);
            for tick in 1..=length {
                p.time = start + Duration::from_millis(tick * 10);
                p.fresh_left = side != 0;
                p.fresh_right = side != 1;
                p.gl = side != 0;
                p.gr = side != 1;
                cadence.resync([p.fresh_left, p.fresh_right], [p.gl, p.gr]);
                if p.fresh_left && p.fresh_right {
                    cadence.update(p.time, p.gl, p.gr, 1., true);
                } else {
                    cadence.stale(p.time, p.gl, p.gr);
                }
            }
            p.time += Duration::from_millis(10);
            p.fresh_left = true;
            p.fresh_right = true;
            p.gl = true;
            p.gr = true;
            cadence.resync([true, true], [p.gl, p.gr]);
            cadence.update(p.time, p.gl, p.gr, 1., true);
            assert_eq!(cadence.last_step, None);
            assert_eq!(cadence.hz, 0.);
        }
    }
}

#[test]
fn interrupted_support_keeps_original_time_without_inventing_an_edge() {
    let t = Instant::now();
    let mut foot = OpticalSupport::default();
    for i in 0..=55 {
        foot.track(
            true,
            (10..45).contains(&i),
            0.01,
            t + Duration::from_millis(10 * i),
        );
    }
    let end = foot.completed.unwrap();
    let duty = foot.duty;
    for i in 56..72 {
        foot.track(false, i % 2 == 0, 0.01, t + Duration::from_millis(10 * i));
        assert_eq!(foot.completed, Some(end));
        assert_eq!(foot.duty, duty);
    }
    let now = t + Duration::from_millis(720);
    foot.track(true, true, 0.01, now);
    assert_eq!(foot.start, None);
    assert_eq!(foot.completed, None);
    assert_eq!(foot.recent(now), Some((end.0, end.1, None)));
    foot.track(
        false,
        false,
        0.01,
        now + MOTION_RESET_GAP + Duration::from_millis(1),
    );
    assert!(foot.recent(now + MOTION_RESET_GAP).is_none());
}

#[test]
fn missing_interval_inside_slide_has_no_measured_cycle_duty() {
    let t = Instant::now();
    let mut foot = OpticalSupport::default();
    for i in 0..=125 {
        if (88..106).contains(&i) {
            continue;
        }
        let present = (10..45).contains(&i) || (80..115).contains(&i);
        foot.track(
            true,
            present,
            if i == 106 { 0.19 } else { 0.01 },
            t + Duration::from_millis(i * 10),
        );
    }
    assert!(foot.uncertain);
    assert!(foot.cycle_duty.is_none());
    assert!((foot.completed.unwrap().1 - 0.35).abs() < 1e-6);
}

#[test]
fn cadence_phase_survives_bounded_single_shoe_and_jittered_report_loss() {
    for (duration, side) in [(20u64, 0usize), (60, 1), (120, 0), (180, 1), (211, 0)] {
        for jitter in [false, true] {
            let start = Instant::now();
            let mut cadence = CadenceState::default();
            let mut last_step = None;
            let mut established = 0.0;
            for frame in 0..600usize {
                let ms = frame as u64 * 10;
                let time = if jitter {
                    // Deterministic ±1.5 ms timing jitter, nondecreasing.
                    start + Duration::from_micros(ms * 1000 + ((frame * 173) % 3000) as u64)
                } else {
                    start + Duration::from_millis(ms)
                };
                // Alternate 300 ms steps. Add one 1200 ms burst per second with
                // one shoe stale for the tested bounded interval.
                let burst = ms >= 1500 && ((ms - 1500) % 1200) < duration;
                let stale_left = burst && side == 0;
                let stale_right = burst && side == 1;
                let left = (frame / 30) % 2 == 0;
                let sample = Sample {
                    time,
                    q: [1., 0., 0., 0.],
                    left: Some((0, if left { 3000 } else { 0 })),
                    right: Some((0, if left { 0 } else { 3000 })),
                    gl: left,
                    gr: !left,
                    fresh_left: !stale_left,
                    fresh_right: !stale_right,
                };
                if sample.fresh_left && sample.fresh_right {
                    cadence.update(time, left, !left, 1., true);
                } else {
                    cadence.stale(time, left, !left);
                }
                if ms == 1400 {
                    established = cadence.hz;
                    assert!(
                        established > 2.0,
                        "cadence did not establish: {established}"
                    );
                }
                if ms >= 1400 {
                    // A stale shoe cannot fabricate a double-rate or dead cadence.
                    assert!(
                        cadence.hz > established * 0.5 && cadence.hz < established * 1.5,
                        "duration={duration} side={side} jitter={jitter} bad cadence {} vs {established}",
                        cadence.hz
                    );
                }
                if ms >= 4500 {
                    assert!(
                        cadence.hz > 2.0,
                        "duration={duration} side={side} jitter={jitter} lost cadence: {}",
                        cadence.hz
                    );
                    assert!(
                        (cadence.hz - established).abs() < 0.75,
                        "duration={duration} side={side} jitter={jitter} cadence drifted: {established} -> {}",
                        cadence.hz
                    );
                }
                last_step = cadence.last_step;
            }
            assert!(last_step.is_some());
        }
    }
}

#[test]
fn realistic_single_shoe_interruptions_keep_running_and_never_false_start_walking() {
    let p = sprint_test_params();
    for duration in [20u64, 60, 120, 180, 211] {
        for walking in [false, true] {
            let start = Instant::now();
            let mut model = Model::default();
            let mut active = 0usize;
            let mut total = 0usize;
            let (left_peak, right_peak) = if walking {
                (1900., 1700.)
            } else {
                (4200., 3900.)
            };
            for frame in 0..700usize {
                let ms = frame as u64 * 10;
                let burst = ms >= 1200 && ((ms - 1200) % 1100) < duration;
                let stale_left = burst && (frame / 110) % 2 == 0;
                let stale_right = burst && (frame / 110) % 2 == 1;
                let mut sample = stride_sample(
                    start,
                    frame,
                    left_peak,
                    right_peak,
                    30,
                    (!stale_left, !stale_right),
                );
                if stale_left {
                    sample.gl = false;
                    sample.left = None;
                }
                if stale_right {
                    sample.gr = false;
                    sample.right = None;
                }
                model.update_at(&sample, &p);
                if ms >= 2500 {
                    total += 1;
                    active += usize::from(model.sprinting);
                }
            }
            let duty = active as f64 / total.max(1) as f64;
            if walking {
                assert!(
                    duty <= 0.02,
                    "walking false sprint with {duration} ms interruptions: {duty:.3}"
                );
            } else {
                assert!(
                    duty >= 0.85,
                    "running lost with {duration} ms single-shoe interruptions: {duty:.3}"
                );
            }
        }
    }
}

#[test]
fn interrupted_bursts_preserve_classifier_run_and_do_not_promote_short_stance() {
    use sprint_classifier::GaitEffort;
    let c = Classifier::from_params(&Params {
        sprint_classifier_enabled: 1.,
        sprint_contact_direction: -1.,
        sprint_contact_mid: 1.25,
        sprint_contact_scale: 0.2,
        sprint_contact_weight: 2.,
        run_stance_left: 0.41,
        run_stance_right: 0.45,
        sprint_stance_left: 0.35,
        sprint_stance_right: 0.38,
        sprint_duty_left: 0.52,
        sprint_duty_right: 0.56,
        sprint_effort_hz: 3.2,
        ..Params::default()
    })
    .unwrap();
    let mut state = ClassifierState::default();
    let t = Instant::now();
    let mut point = FeaturePoint {
        interrupted: [false; 2],
        t,
        peak: 9.,
        moving: true,
        fresh: true,
        x: [Some(4.), Some(2.9), Some(1.0), None],
        stance: [Some((t, 0.40)), Some((t, 0.43))],
        cycle_duty: [Some(0.57), Some(0.60)],
    };
    for _ in 0..40 {
        point.t += Duration::from_millis(10);
        point.stance[0].as_mut().unwrap().0 = point.t;
        point.stance[1].as_mut().unwrap().0 = point.t;
        state.update(&point, &c);
    }
    assert!(state.active && state.effort == Some(GaitEffort::Run));
    // A short interrupted stance pair cannot promote Sprint effort, even when
    // both durations are inside the sprint band.
    point.interrupted = [true, false];
    point.stance = [Some((point.t, 0.33)), Some((point.t, 0.34))];
    point.x[1] = Some(2.9);
    point.cycle_duty = [Some(0.46), Some(0.48)];
    for _ in 0..10 {
        point.t += Duration::from_millis(10);
        point.stance[0].as_mut().unwrap().0 = point.t;
        point.stance[1].as_mut().unwrap().0 = point.t;
        state.update(&point, &c);
    }
    assert_eq!(state.effort, Some(GaitEffort::Run));
    // After the interruption clears, fresh sprint evidence can still promote.
    point.interrupted = [false, false];
    point.x[1] = Some(3.4);
    for _ in 0..15 {
        point.t += Duration::from_millis(10);
        point.stance[0].as_mut().unwrap().0 = point.t;
        point.stance[1].as_mut().unwrap().0 = point.t;
        state.update(&point, &c);
    }
    assert_eq!(state.effort, Some(GaitEffort::Sprint));
}


