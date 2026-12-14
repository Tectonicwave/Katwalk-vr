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
        let sprint = expected.update(&feature, &c);
        assert_eq!(
            live.sprinting,
            sprint && live.moving && !stale_l && !stale_r
        );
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
