use super::*;

#[test]
fn calibrated_pace_hinge_is_monotone_and_zero_below_gate() {
    for optical in 0..100 {
        for cadence in 0..100 {
            let a = f64::from(optical) / 10.0;
            let c = f64::from(cadence) / 25.0;
            let f = |a, c| cadence_feature(a, c, 1.5, 0.8);
            assert!(f(a, c) >= 0.0);
            assert!(f(a + 0.1, c) >= f(a, c));
            assert!(f(a, c + 0.04) >= f(a, c));
            assert_eq!(f(0.0, c), 0.0);
            assert_eq!(f(a, 1.5), 0.0);
        }
    }
}

#[test]
fn calibrated_sprint_reference_matches_independent_unboosted_model() {
    let p = Params {
        pace_model: 1.0,
        speed_scale: 0.6,
        pace_cadence_weight: 1.3,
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
    let mut reference_params = p.clone();
    reference_params.speed_scale = p.sprint_reference_scale;
    reference_params.pace_cadence_weight = 0.0;
    reference_params.sprint_reference_scale = 0.0;
    reference_params.sprint_classifier_enabled = 0.0;
    let c = Classifier::from_params(&p).unwrap();
    let mut expected = ClassifierState::default();
    let mut baseline = Model::default();
    let mut live = Model::default();
    let start = Instant::now();
    let mut saw_sprint = false;
    let mut saw_boost_difference = false;
    for n in 0..500 {
        let ms = n * 10;
        let moving = ms < 3600;
        let stale_l = (2400..2500).contains(&ms) || (3300..3400).contains(&ms);
        let stale_r = (3300..3400).contains(&ms);
        let gl = (ms % 500) < 275;
        let gr = ((ms + 250) % 500) < 275;
        let sample = Sample {
            time: start + Duration::from_millis(ms),
            q: [1.0, 0.0, 0.0, 0.0],
            left: Some((0, if moving && gl { 1900 } else { 0 })),
            right: Some((0, if moving && gr { 1900 } else { 0 })),
            gl,
            gr,
            fresh_left: !stale_l,
            fresh_right: !stale_r,
        };
        baseline.update_at(&sample, &reference_params);
        live.update_at(&sample, &p);
        let feature = baseline.classifier_features(!stale_l && !stale_r, sample.time);
        let hard_inhibited = live.sprint_inhibited && !live.sprint_sensor_stale;
        let mut eligible_feature = feature;
        eligible_feature.fresh &= !hard_inhibited;
        let sprint = if hard_inhibited {
            expected = ClassifierState::default();
            false
        } else {
            expected.update(&eligible_feature, &c)
        };
        assert_eq!(live.sprinting, sprint);
        if live.sprinting && !live.sprint_sensor_stale {
            assert!(live.moving);
        }
        let shadow = live.sprint_reference.as_ref().unwrap();
        assert!(shadow.sprint_reference.is_none());
        assert_eq!(
            shadow
                .classifier_features(!stale_l && !stale_r, sample.time)
                .x,
            feature.x
        );
        saw_boost_difference |= (live.out_speed - baseline.out_speed).abs() > 0.2;
        saw_sprint |= live.sprinting;
        if stale_l && stale_r {
            assert_eq!(live.stick_for_game(None, &p), (0.0, 0.0));
        }
        if ms >= 4100 {
            assert_eq!(live.out_speed, 0.0);
            assert!(!live.sprinting);
        }
    }
    assert!(saw_sprint && saw_boost_difference);
    assert!(!live.sprint_classifier_state.active);
}

#[test]
fn calibrated_sprint_parameter_changes_discard_engagement() {
    let mut p = Params {
        pace_model: 1.0,
        sprint_classifier_enabled: 1.0,
        sprint_speed_weight: 1.0,
        sprint_speed_mid: 1.0,
        sprint_classifier_floor: 0.2,
        ..Params::default()
    };
    let mut model = Model::default();
    let mut sample = Sample {
        time: Instant::now(),
        q: [1.0, 0.0, 0.0, 0.0],
        left: Some((0, 2100)),
        right: Some((0, 2100)),
        gl: true,
        gr: true,
        fresh_left: true,
        fresh_right: true,
    };
    for _ in 0..150 {
        model.update_at(&sample, &p);
        sample.time += Duration::from_millis(10);
    }
    assert!(model.sprinting);
    p.sprint_classifier_cut = 0.1;
    model.update_at(&sample, &p);
    assert!(!model.sprinting);
    assert!(!model.sprint_classifier_state.active);
    p.sprint_speed_scale = f32::NAN;
    sample.time += Duration::from_millis(10);
    model.update_at(&sample, &p);
    assert_eq!(model.out_speed, 0.0);
    assert!(!model.sprinting);
    assert!(model.sprint_reference.is_none());
}

#[test]
fn manual_gait_sprint_release_grace_is_bounded_and_requires_new_entry() {
    let p = Params {
        sprint_threshold: 4.0,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model {
        moving: true,
        ..Model::default()
    };
    let update = |model: &mut Model, ms, speed| {
        let now = start + Duration::from_millis(ms);
        model.out_speed = speed;
        // Isolate the timer state machine from the symmetric sprint-speed EMA.
        model.sprint_speed = Some((now, speed));
        model.update_sprint(now, true, &p);
        model.sprinting
    };

    assert!(!update(&mut model, 0, 4.0));
    assert!(!update(&mut model, 199, 4.0));
    assert!(update(&mut model, 200, 4.0));
    assert!(update(&mut model, 210, 3.7));
    assert!(update(&mut model, 279, 3.7));
    // Recovery at the release boundary cancels the accumulated grace.
    assert!(update(&mut model, 280, 4.0 * 0.95));
    assert!(model.sprint_below_since.is_none());
    assert!(update(&mut model, 290, 4.0 * 0.90));
    assert!(update(&mut model, 359, 3.7));
    assert!(!update(&mut model, 360, 3.7));
    assert!(model.sprint_since.is_none() && model.sprint_below_since.is_none());

    // Being in the grace band cannot enter sprint.
    assert!(!update(&mut model, 370, 3.7));
    assert!(!update(&mut model, 570, 3.7));
    assert!(!update(&mut model, 580, 4.0));
    assert!(!update(&mut model, 779, 4.0));
    assert!(update(&mut model, 780, 4.0));
    // A deeper speed drop releases without waiting for the grace timer.
    assert!(!update(&mut model, 781, 3.59));
    assert!(model.sprint_since.is_none() && model.sprint_below_since.is_none());
}

#[test]
fn manual_gait_sprint_hard_inhibits_clear_both_timers() {
    let p = Params {
        sprint_threshold: 4.0,
        ..Params::default()
    };
    let start = Instant::now();
    for stopped in [false, true] {
        let mut model = Model {
            moving: true,
            ..Model::default()
        };
        let update = |model: &mut Model, ms, speed| {
            let now = start + Duration::from_millis(ms);
            model.out_speed = speed;
            model.sprint_speed = Some((now, speed));
            model.update_sprint(now, true, &p);
            model.sprinting
        };
        assert!(!update(&mut model, 0, 4.0));
        assert!(update(&mut model, 200, 4.0));
        assert!(update(&mut model, 210, 3.7));
        assert!(model.sprint_below_since.is_some());
        model.moving = !stopped;
        model.sprint_inhibited = !stopped;
        assert!(!update(&mut model, 211, 4.0));
        assert!(model.sprint_since.is_none() && model.sprint_below_since.is_none());
        model.moving = true;
        model.sprint_inhibited = false;
        assert!(!update(&mut model, 220, 4.0));
        assert!(!update(&mut model, 419, 4.0));
        assert!(update(&mut model, 420, 4.0));
    }
}

#[test]
fn gait_sprint_stale_shoe_and_reversal_require_fresh_engagement() {
    for calibrated in [false, true] {
        let p = Params {
            pace_model: 1.0,
            paired_steering: 1.0,
            sprint_classifier_enabled: if calibrated { 1.0 } else { 0.0 },
            sprint_speed_weight: if calibrated { 1.0 } else { 0.0 },
            sprint_speed_mid: 1.0,
            sprint_classifier_floor: 0.2,
            ..Params::default()
        };
        let mut model = Model::default();
        let mut sample = Sample {
            time: Instant::now(),
            q: [1.0, 0.0, 0.0, 0.0],
            left: Some((0, 2100)),
            right: Some((0, 2100)),
            gl: true,
            gr: true,
            fresh_left: true,
            fresh_right: true,
        };
        let advance = |model: &mut Model, sample: &mut Sample| {
            sample.time += Duration::from_millis(10);
            model.update_at(sample, &p);
        };
        for _ in 0..150 {
            advance(&mut model, &mut sample);
        }
        assert!(model.sprinting, "calibrated={calibrated}");

        // A stale shoe inhibits new sprint entry and holds an already active
        // calibrated sprint for at most 150 ms while the remaining shoe is fast.
        sample.fresh_right = false;
        for _ in 0..30 {
            advance(&mut model, &mut sample);
        }
        assert!(model.moving && model.out_speed >= f64::from(p.sprint_threshold));
        assert!(model.sprint_inhibited && !model.sprinting);
        assert!(!model.classifier_features(true, sample.time).fresh);
        assert!(!model.sprint_classifier_state.active);
        sample.fresh_right = true;
        for _ in 0..10 {
            advance(&mut model, &mut sample);
            assert!(!model.sprinting, "stale reentry before engagement debounce");
        }
        for _ in 0..30 {
            advance(&mut model, &mut sample);
        }
        assert!(model.sprinting);

        // A strong accepted reversal must release despite continued fast motion.
        sample.left = Some((0, -2100));
        sample.right = Some((0, -2100));
        advance(&mut model, &mut sample);
        assert!(model.moving && model.out_speed >= f64::from(p.sprint_threshold));
        assert!(model.sprint_inhibited && !model.sprinting);
        assert!(!model.classifier_features(true, sample.time).fresh);
        assert!(!model.sprint_classifier_state.active);
        if let Some(reference) = &model.sprint_reference {
            assert!(!reference.classifier_features(true, sample.time).fresh);
        }
        for _ in 0..10 {
            advance(&mut model, &mut sample);
            assert!(
                !model.sprinting,
                "reversal reentry before engagement debounce"
            );
        }
        for _ in 0..30 {
            advance(&mut model, &mut sample);
        }
        assert!(model.sprinting);

        // Opposed, equally strong shoes cancel rather than holding sprint.
        sample.left = Some((0, 2100));
        advance(&mut model, &mut sample);
        assert!(!model.moving && !model.sprinting);
        assert!(model.sprint_inhibited);
        assert!(!model.sprint_classifier_state.active);
    }
}

#[test]
fn accepted_reversal_requires_new_completed_stride_evidence() {
    for calibrated in [false, true] {
        let p = Params {
            pace_model: 1.0,
            paired_steering: 1.0,
            deadzone: 20.0,
            sprint_classifier_enabled: if calibrated { 1.0 } else { 0.0 },
            sprint_speed_weight: if calibrated { 1.0 } else { 0.0 },
            sprint_speed_mid: 1.0,
            sprint_classifier_floor: 0.2,
            ..Params::default()
        };
        let mut model = Model::default();
        let mut sample = Sample {
            time: Instant::now(),
            q: [1.0, 0.0, 0.0, 0.0],
            left: Some((0, 0)),
            right: Some((0, 0)),
            gl: false,
            gr: false,
            fresh_left: true,
            fresh_right: true,
        };
        let advance = |model: &mut Model, sample: &mut Sample, left: i16, right: i16| {
            sample.time += Duration::from_millis(10);
            sample.left = Some((0, left));
            sample.right = Some((0, right));
            sample.gl = left != 0;
            sample.gr = right != 0;
            model.update_at(sample, &p);
        };
        // Record multiple complete alternating forward pulses.
        for i in 0..120 {
            let left = if i % 40 < 24 { 1800 } else { 0 };
            let right = if (i + 20) % 40 < 24 { 1800 } else { 0 };
            advance(&mut model, &mut sample, left, right);
        }
        assert!(model.moving && model.stride_score().is_some());
        if let Some(reference) = &model.sprint_reference {
            assert!(reference.stride_score().is_some());
        }
        // One accepted sharp reversal must invalidate evidence from the old
        // forward episode, not merely clear the sprint engagement timer.
        advance(&mut model, &mut sample, -2100, -2100);
        assert!(model.moving && model.sprint_inhibited);
        assert_eq!(model.stride_score(), None, "pre-reversal stride leaked");
        assert_eq!(model.stride_complete, [None; 2]);
        assert_eq!(model.stride_start, [None; 2]);
        if let Some(reference) = &model.sprint_reference {
            assert_eq!(reference.stride_score(), None);
        }

        // A continuing reverse pulse is not a new completed pair.
        for _ in 0..22 {
            advance(&mut model, &mut sample, -2100, -2100);
            assert!(model.stride_score().is_none());
        }

        // Genuine new alternating motion can rebuild the feature.
        for i in 0..90 {
            let left = if i % 40 < 24 { -1800 } else { 0 };
            let right = if (i + 20) % 40 < 24 { -1800 } else { 0 };
            advance(&mut model, &mut sample, left, right);
        }
        assert!(model.stride_score().is_some());
        // A stale channel also invalidates all partial and completed strides.
        sample.fresh_left = false;
        advance(&mut model, &mut sample, -1800, -1800);
        assert_eq!(model.stride_score(), None);
        assert_eq!(model.stride_complete, [None; 2]);
    }
}

#[test]
fn calibrated_cadence_rejects_too_fast_opposite_contact_without_consuming_next_step() {
    let p = Params {
        pace_model: 1.0,
        deadzone: 20.0,
        ..Params::default()
    };
    for period in [5, 10] {
        let mut model = Model::default();
        let start = Instant::now();
        for ms in (0..=700_u64).step_by(period) {
            // True alternating contact starts at 0, 300 and 600 ms.
            // A brief opposite contact at 50 ms is too close to count.
            let gl = !(260..600).contains(&ms);
            let gr = (50..80).contains(&ms) || (300..560).contains(&ms);
            let sample = Sample {
                time: start + Duration::from_millis(ms),
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((0, if gl { 1400 } else { 0 })),
                right: Some((0, if gr { 1400 } else { 0 })),
                gl,
                gr,
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &p);
            if ms == 50 {
                assert_eq!(model.calibration_cadence.last_foot, Some(true));
                assert_eq!(model.calibration_cadence.last_step, Some(start));
            }
            if ms == 300 {
                assert!((model.cadence_hz() - 1.0 / 0.3).abs() < 1e-10);
            }
        }
        assert!((model.cadence_hz() - 1.0 / 0.3).abs() < 1e-10);
    }
}
#[test]
fn unrelated_params_do_not_reset_gait_state_but_motion_params_do() {
    let base = Params {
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
    let sample = |ms: u64, moving: bool| Sample {
        time: start + Duration::from_millis(ms),
        q: [1.0, 0.0, 0.0, 0.0],
        left: Some((0, if moving { 1800 } else { 0 })),
        right: Some((0, if moving { 1500 } else { 0 })),
        gl: (ms / 250).is_multiple_of(2),
        gr: !(ms / 250).is_multiple_of(2),
        fresh_left: true,
        fresh_right: true,
    };
    let mut model = Model::default();
    for ms in (0..2500).step_by(11) {
        model.update_at(&sample(ms, true), &base);
    }
    let before = model.out_speed;
    assert!(before > 0.2, "warmup must produce movement: {before}");
    let changed = Params {
        walking_vibration: 4.0,
        output_refresh_hz: 500.0,
        high_rate_output: 1.0,
        heading_mode: 1.0,
        player_height: 1.9,
        ..base.clone()
    };
    assert!(base.movement_equivalent(&changed));
    model.update_at(&sample(2508, true), &changed);
    assert!(
        model.out_speed > before * 0.5,
        "unrelated parameters reset movement: {before} -> {}",
        model.out_speed
    );
    let relevant = Params {
        deadzone: 120.0,
        ..changed
    };
    assert!(!base.movement_equivalent(&relevant));
    model.update_at(&sample(2517, false), &relevant);
    assert_eq!(model.out_speed, 0.0);
    assert!(!model.moving);
}

#[test]
fn cadence_recovers_from_stuck_historical_rate_to_high_running_cadence() {
    // Regression: a cadence estimate previously stuck near 1.778 steps/s
    // (half rate of a 3.0 steps/s run) must recover after two consistent
    // steps at the new rate instead of staying locked to its old history.
    let p = Params {
        pace_model: 1.0,
        deadzone: 20.0,
        ..Params::default()
    };
    let start = Instant::now();
    let mut model = Model::default();
    let mut ms = 0u64;
    let feed = |model: &mut Model, ms: &mut u64, step_period: f64, duration: f64| {
        let end = *ms as f64 + duration * 1000.0;
        while (*ms as f64) < end {
            let t = *ms as f64 / 1000.0;
            let phase = (t / (step_period * 2.0)).rem_euclid(1.0);
            let left_phase = phase;
            let right_phase = (phase + 0.5).rem_euclid(1.0);
            let gl = left_phase < 0.62;
            let gr = right_phase < 0.62;
            let sample = Sample {
                time: start + Duration::from_millis(*ms),
                q: [1.0, 0.0, 0.0, 0.0],
                left: Some((0, if gl { 1500 } else { 0 })),
                right: Some((0, if gr { 1500 } else { 0 })),
                gl,
                gr,
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &p);
            *ms += 4;
        }
    };
    // Establish a wrong historical estimate around 1.75 steps/s.
    feed(&mut model, &mut ms, 1.0 / 1.778, 2.5);
    let stuck = model.cadence_hz();
    assert!((stuck - 1.778).abs() < 0.15, "setup cadence {stuck}");
    // Now run at 3.001 steps/s. Two consistent intervals resynchronize.
    feed(&mut model, &mut ms, 1.0 / 3.001, 2.0);
    let recovered = model.cadence_hz();
    assert!(
        (recovered - 3.001).abs() < 0.08,
        "cadence failed to recover from {stuck} to 3.001 (got {recovered})"
    );
}
