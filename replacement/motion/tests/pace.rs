use katwalk_motion::{
    Config, CruiseConfig, CruiseState, Input, InputError, Motion, PaceConfig, PaceConfigError,
    PaceMode, Quaternion, ShoeSample, SprintConfig, Status, Timed, Vector2,
};
use std::time::Duration;

const ID: Quaternion = Quaternion {
    x: 0.0,
    y: 0.0,
    z: 0.0,
    w: 1.0,
};
const ZERO: Vector2 = Vector2::ZERO;
const FULL: Vector2 = Vector2 {
    right: 0.0,
    forward: 1.0,
};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn timed<T>(n: u64, value: T) -> Timed<T> {
    Timed { at: ms(n), value }
}

fn config() -> Config {
    Config {
        deadzone: 0.0,
        gain: 1.0,
        acceleration: 10.0,
        deceleration: 10.0,
        max_sample_age: ms(300),
        max_step_interval: ms(1000),
    }
}

fn sample(t: u64, intent: Vector2) -> Input {
    let shoe = Some(timed(
        t,
        ShoeSample {
            intent,
            contact: false,
        },
    ));
    Input {
        left: shoe,
        right: shoe,
        direction: Some(timed(t, ID)),
        headset: Some(timed(t, ID)),
    }
}

fn forward(n: f64) -> Vector2 {
    Vector2 {
        forward: n,
        right: 0.0,
    }
}

fn cruise_pace() -> PaceConfig {
    PaceConfig {
        cruise: Some(CruiseConfig {
            engage_threshold: 0.5,
            engagement_duration: ms(300),
        }),
        ..PaceConfig::PROPORTIONAL
    }
}

fn motion(config: Config, pace: PaceConfig) -> Motion {
    let mut motion = Motion::new(config).unwrap();
    motion.set_pace(pace).unwrap();
    motion.calibrate(ms(0), timed(0, ID), timed(0, ID)).unwrap();
    motion
}

fn tick(motion: &mut Motion, t: u64, intent: Vector2) -> Vector2 {
    let out = motion.update(ms(t), sample(t, intent));
    assert_eq!(out.status, Status::Active);
    assert!(out.world.magnitude() <= 1.0 + 1e-12);
    out.world
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-12, "{a} != {b}");
}

fn engage(motion: &mut Motion) {
    motion.enable_cruise().unwrap();
    for t in [0, 100, 200, 300] {
        tick(motion, t, forward(0.8));
    }
    assert_eq!(motion.cruise_state(), CruiseState::Engaged { intent: 0.8 });
}

#[test]
fn original_api_is_proportional_and_cruise_unavailable() {
    let mut motion = Motion::new(config()).unwrap();
    assert_eq!(motion.pace(), PaceConfig::PROPORTIONAL);
    assert_eq!(
        motion.enable_cruise(),
        Err(PaceConfigError::CruiseUnavailable)
    );
    motion.calibrate(ms(0), timed(0, ID), timed(0, ID)).unwrap();
    assert_eq!(tick(&mut motion, 0, forward(0.3)), ZERO);
    near(tick(&mut motion, 100, forward(0.3)).forward, 0.3);
    near(tick(&mut motion, 200, forward(0.7)).forward, 0.7);
}

#[test]
fn fixed_walking_is_directional_and_obeys_deadzone_gain_and_stop() {
    let pace = PaceConfig {
        mode: PaceMode::Fixed {
            walking_intent: 0.4,
        },
        ..PaceConfig::PROPORTIONAL
    };
    let mut motion = motion(
        Config {
            deadzone: 0.2,
            gain: 1.5,
            ..config()
        },
        pace,
    );
    tick(&mut motion, 0, ZERO);
    assert_eq!(tick(&mut motion, 100, forward(0.2)), ZERO);
    near(tick(&mut motion, 200, forward(0.21)).forward, 0.6);
    near(tick(&mut motion, 300, forward(0.99)).forward, 0.6);
    let right = Vector2 {
        right: 0.6,
        forward: 0.0,
    };
    let output = tick(&mut motion, 500, right);
    near(output.right, 0.6);
    near(output.forward, 0.0);
    assert_eq!(tick(&mut motion, 600, ZERO), ZERO);
}

#[test]
fn sprint_threshold_is_post_deadzone_pre_gain_and_inclusive() {
    let pace = PaceConfig {
        mode: PaceMode::Fixed {
            walking_intent: 0.3,
        },
        sprint: Some(SprintConfig {
            threshold: 0.5,
            intent: 0.9,
        }),
        cruise: None,
    };
    let mut motion = motion(
        Config {
            deadzone: 0.25,
            gain: 0.5,
            ..config()
        },
        pace,
    );
    tick(&mut motion, 0, ZERO);
    near(tick(&mut motion, 100, forward(0.624)).forward, 0.15);
    near(tick(&mut motion, 200, forward(0.625)).forward, 0.45);
    near(tick(&mut motion, 300, forward(0.624)).forward, 0.15);
}

#[test]
fn proportional_sprint_is_a_floor_and_saturates_with_gain() {
    let pace = PaceConfig {
        sprint: Some(SprintConfig {
            threshold: 0.5,
            intent: 0.8,
        }),
        ..PaceConfig::PROPORTIONAL
    };
    let mut model = motion(config(), pace);
    tick(&mut model, 0, ZERO);
    near(tick(&mut model, 100, forward(0.49)).forward, 0.49);
    near(tick(&mut model, 200, forward(0.5)).forward, 0.8);
    near(tick(&mut model, 300, forward(0.95)).forward, 0.95);
    let mut model = motion(
        Config {
            gain: f64::MAX,
            ..config()
        },
        pace,
    );
    tick(&mut model, 0, ZERO);
    near(tick(&mut model, 100, FULL).forward, 1.0);
}

#[test]
fn configured_cruise_never_engages_without_explicit_enable() {
    let mut motion = motion(config(), cruise_pace());
    for t in [0, 100, 200, 300, 400] {
        tick(&mut motion, t, FULL);
        assert_eq!(motion.cruise_state(), CruiseState::Disabled);
    }
    near(tick(&mut motion, 500, forward(0.2)).forward, 0.2);
}

#[test]
fn cruise_qualification_is_continuous_and_uses_elapsed_time() {
    let mut motion = motion(config(), cruise_pace());
    motion.enable_cruise().unwrap();
    assert_eq!(motion.cruise_state(), CruiseState::Armed);
    tick(&mut motion, 0, forward(0.5));
    assert_eq!(
        motion.cruise_state(),
        CruiseState::Qualifying { since: ms(0) }
    );
    tick(&mut motion, 200, forward(0.49));
    assert_eq!(motion.cruise_state(), CruiseState::Armed);
    tick(&mut motion, 220, forward(0.5));
    motion.enable_cruise().unwrap();
    assert_eq!(
        motion.cruise_state(),
        CruiseState::Qualifying { since: ms(220) }
    );
    tick(&mut motion, 519, forward(0.7));
    assert_eq!(
        motion.cruise_state(),
        CruiseState::Qualifying { since: ms(220) }
    );
    tick(&mut motion, 520, forward(0.7));
    assert_eq!(motion.cruise_state(), CruiseState::Engaged { intent: 0.7 });
}

#[test]
fn engaged_cruise_holds_magnitude_but_direction_and_stop_are_live() {
    let mut motion = motion(config(), cruise_pace());
    engage(&mut motion);
    near(tick(&mut motion, 400, forward(0.1)).forward, 0.8);
    let sideways = Vector2 {
        right: 0.2,
        forward: 0.0,
    };
    let out = tick(&mut motion, 600, sideways);
    near(out.right, 0.8);
    near(out.forward, 0.0);
    assert_eq!(tick(&mut motion, 700, ZERO), ZERO);
    assert_eq!(motion.cruise_state(), CruiseState::Disabled);
    for t in [800, 900, 1000, 1100, 1200] {
        near(tick(&mut motion, t, forward(0.6)).forward, 0.6);
    }
    assert_eq!(motion.cruise_state(), CruiseState::Disabled);
}

#[test]
fn stop_cancellation_respects_deceleration_and_cancel_releases_live_mapping() {
    let mut motion = motion(
        Config {
            deceleration: 2.0,
            ..config()
        },
        cruise_pace(),
    );
    engage(&mut motion);
    motion.cancel_cruise();
    assert_eq!(motion.cruise_state(), CruiseState::Disabled);
    near(tick(&mut motion, 400, forward(0.2)).forward, 0.6);
    near(tick(&mut motion, 500, ZERO).forward, 0.4);
    motion.enable_cruise().unwrap();
    tick(&mut motion, 600, FULL);
    motion.stop();
    assert_eq!(motion.cruise_state(), CruiseState::Disabled);
    assert_eq!(tick(&mut motion, 700, FULL), ZERO);
    near(tick(&mut motion, 800, FULL).forward, 1.0);
}

#[test]
fn invalid_stale_and_gap_cancel_cruise_and_require_explicit_rearm() {
    for reason in [
        InputError::Missing,
        InputError::InvalidShoe,
        InputError::Stale,
        InputError::NonMonotonicClock,
    ] {
        let mut motion = motion(config(), cruise_pace());
        engage(&mut motion);
        let mut input = sample(400, FULL);
        let mut now = 400;
        match reason {
            InputError::Missing => input.left = None,
            InputError::InvalidShoe => {
                input.left = Some(timed(
                    400,
                    ShoeSample {
                        intent: forward(f64::NAN),
                        contact: false,
                    },
                ))
            }
            InputError::Stale => {
                input.left = Some(timed(
                    99,
                    ShoeSample {
                        intent: FULL,
                        contact: false,
                    },
                ))
            }
            InputError::NonMonotonicClock => now = 299,
            _ => unreachable!(),
        }
        let out = motion.update(ms(now), input);
        assert_eq!(out.status, Status::Neutral(reason));
        assert_eq!(out.world, ZERO);
        assert_eq!(motion.cruise_state(), CruiseState::Disabled);
        assert_eq!(tick(&mut motion, 500, FULL), ZERO);
        for t in [600, 700, 800, 900] {
            tick(&mut motion, t, FULL);
        }
        assert_eq!(motion.cruise_state(), CruiseState::Disabled);
    }
    let mut model = motion(config(), cruise_pace());
    engage(&mut model);
    assert_eq!(tick(&mut model, 601, FULL), ZERO);
    assert_eq!(model.cruise_state(), CruiseState::Disabled);
}

#[test]
fn calibration_and_pace_changes_disarm_without_changing_basic_api() {
    let mut motion = motion(config(), cruise_pace());
    engage(&mut motion);
    motion
        .calibrate(ms(400), timed(400, ID), timed(400, ID))
        .unwrap();
    assert_eq!(motion.cruise_state(), CruiseState::Disabled);
    assert_eq!(tick(&mut motion, 400, FULL), ZERO);
    motion.enable_cruise().unwrap();
    tick(&mut motion, 500, FULL);
    motion.set_pace(PaceConfig::PROPORTIONAL).unwrap();
    assert_eq!(motion.cruise_state(), CruiseState::Disabled);
    assert_eq!(tick(&mut motion, 600, FULL), ZERO);
}

#[test]
fn zero_gain_cannot_create_fixed_sprint_or_cruise_movement() {
    let pace = PaceConfig {
        mode: PaceMode::Fixed {
            walking_intent: 1.0,
        },
        sprint: Some(SprintConfig {
            threshold: 0.5,
            intent: 1.0,
        }),
        ..cruise_pace()
    };
    let mut motion = motion(
        Config {
            gain: 0.0,
            ..config()
        },
        pace,
    );
    motion.enable_cruise().unwrap();
    for t in [0, 100, 200, 300, 400] {
        assert_eq!(tick(&mut motion, t, FULL), ZERO);
        assert_eq!(motion.cruise_state(), CruiseState::Disabled);
    }
}

#[test]
fn invalid_pace_config_is_rejected_without_mutation() {
    let mut motion = motion(config(), cruise_pace());
    engage(&mut motion);
    let good = motion.pace();
    let bad = [
        (
            PaceConfig {
                mode: PaceMode::Fixed {
                    walking_intent: f64::NAN,
                },
                ..good
            },
            PaceConfigError::WalkingIntent,
        ),
        (
            PaceConfig {
                sprint: Some(SprintConfig {
                    threshold: 0.0,
                    intent: 1.0,
                }),
                ..good
            },
            PaceConfigError::SprintThreshold,
        ),
        (
            PaceConfig {
                sprint: Some(SprintConfig {
                    threshold: 0.5,
                    intent: 1.1,
                }),
                ..good
            },
            PaceConfigError::SprintIntent,
        ),
        (
            PaceConfig {
                cruise: Some(CruiseConfig {
                    engage_threshold: f64::INFINITY,
                    engagement_duration: ms(1),
                }),
                ..good
            },
            PaceConfigError::CruiseThreshold,
        ),
        (
            PaceConfig {
                cruise: Some(CruiseConfig {
                    engage_threshold: 0.5,
                    engagement_duration: Duration::ZERO,
                }),
                ..good
            },
            PaceConfigError::CruiseDuration,
        ),
    ];
    for (pace, error) in bad {
        assert_eq!(motion.set_pace(pace), Err(error));
        assert_eq!(motion.pace(), good);
        assert_eq!(motion.cruise_state(), CruiseState::Engaged { intent: 0.8 });
    }
}
