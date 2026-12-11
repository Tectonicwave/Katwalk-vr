use katwalk_motion::{
    Config, ConfigError, Input, InputError, Motion, Output, Quaternion, ShoeSample, Status, Timed,
    Vector2,
};
use std::time::Duration;

const ZERO: Vector2 = Vector2::ZERO;
const FORWARD: Vector2 = Vector2 {
    right: 0.0,
    forward: 1.0,
};
const BACK: Vector2 = Vector2 {
    right: 0.0,
    forward: -1.0,
};
const RIGHT: Vector2 = Vector2 {
    right: 1.0,
    forward: 0.0,
};

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn config() -> Config {
    Config {
        deadzone: 0.0,
        gain: 1.0,
        acceleration: 2.0,
        deceleration: 4.0,
        max_sample_age: ms(2000),
        max_step_interval: ms(1000),
    }
}

fn yaw(degrees: f64) -> Quaternion {
    let half = degrees.to_radians() * 0.5;
    Quaternion {
        x: 0.0,
        y: -half.sin(),
        z: 0.0,
        w: half.cos(),
    }
}

fn timed<T>(time: u64, value: T) -> Timed<T> {
    Timed {
        at: ms(time),
        value,
    }
}

fn shoe(time: u64, intent: Vector2, contact: bool) -> Timed<ShoeSample> {
    timed(time, ShoeSample { intent, contact })
}

fn input(time: u64, left: Vector2, right: Vector2, body: f64, head: f64) -> Input {
    Input {
        left: Some(shoe(time, left, false)),
        right: Some(shoe(time, right, false)),
        direction: Some(timed(time, yaw(body))),
        headset: Some(timed(time, yaw(head))),
    }
}

fn calibrated(cfg: Config, body: f64, head: f64) -> Motion {
    let mut motion = Motion::new(cfg).unwrap();
    motion
        .calibrate(ms(0), timed(0, yaw(body)), timed(0, yaw(head)))
        .unwrap();
    motion
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() <= 1e-10, "{actual} != {expected}");
}

fn vector(actual: Vector2, expected: Vector2) {
    close(actual.right, expected.right);
    close(actual.forward, expected.forward);
}

fn neutral(out: Output, error: InputError) {
    assert_eq!(out.status, Status::Neutral(error));
    assert_eq!(out.world, ZERO);
    assert_eq!(out.headset, ZERO);
    assert_eq!(out.cadence, None);
}

#[test]
fn starts_uncalibrated_and_zero_is_neutral_after_calibration() {
    let mut motion = Motion::new(config()).unwrap();
    neutral(
        motion.update(ms(0), input(0, ZERO, ZERO, 0.0, 0.0)),
        InputError::Uncalibrated,
    );
    motion
        .calibrate(ms(1), timed(1, yaw(0.0)), timed(1, yaw(0.0)))
        .unwrap();
    for t in [1, 100, 500] {
        let result = motion.update(ms(t), input(t, ZERO, ZERO, 0.0, 0.0));
        assert_eq!(result.status, Status::Active);
        assert_eq!(result.world, ZERO);
    }
}

#[test]
fn one_active_shoe_contributes_half_and_both_contribute_full() {
    let mut motion = calibrated(config(), 0.0, 0.0);
    motion.update(ms(0), input(0, FORWARD, ZERO, 0.0, 0.0));
    vector(
        motion
            .update(ms(500), input(500, FORWARD, ZERO, 0.0, 0.0))
            .world,
        Vector2 {
            right: 0.0,
            forward: 0.5,
        },
    );
    vector(
        motion
            .update(ms(1000), input(1000, FORWARD, FORWARD, 0.0, 0.0))
            .world,
        FORWARD,
    );
    vector(
        motion
            .update(ms(1500), input(1500, FORWARD, BACK, 0.0, 0.0))
            .world,
        ZERO,
    );
}

#[test]
fn deadzone_gain_and_diagonal_saturation() {
    let mut motion = calibrated(
        Config {
            deadzone: 0.2,
            gain: 2.0,
            ..config()
        },
        0.0,
        0.0,
    );
    let small = Vector2 {
        right: 0.0,
        forward: 0.19,
    };
    motion.update(ms(0), input(0, small, small, 0.0, 0.0));
    vector(
        motion
            .update(ms(500), input(500, small, small, 0.0, 0.0))
            .world,
        ZERO,
    );
    let mid = Vector2 {
        right: 0.0,
        forward: 0.4,
    };
    close(
        motion
            .update(ms(1000), input(1000, mid, mid, 0.0, 0.0))
            .world
            .forward,
        0.5,
    );
    let diagonal = Vector2 {
        right: 1.0,
        forward: 1.0,
    };
    let out = motion.update(ms(2000), input(2000, diagonal, diagonal, 0.0, 0.0));
    close(out.world.magnitude(), 1.0);
    close(out.world.right, 1.0 / 2.0_f64.sqrt());
    close(out.world.forward, out.world.right);
}

#[test]
fn independent_head_turn_and_calibrated_body_turn() {
    let mut motion = calibrated(config(), 30.0, 0.0);
    motion.update(ms(0), input(0, FORWARD, FORWARD, 30.0, 0.0));
    let out = motion.update(ms(500), input(500, FORWARD, FORWARD, 30.0, 90.0));
    vector(out.world, FORWARD);
    vector(
        out.headset,
        Vector2 {
            right: -1.0,
            forward: 0.0,
        },
    );
    let out = motion.update(ms(1500), input(1500, FORWARD, FORWARD, 120.0, 90.0));
    vector(out.world, RIGHT);
    vector(out.headset, FORWARD);
}

#[test]
fn wraparound_yaw_is_continuous() {
    let mut motion = calibrated(config(), 179.0, 0.0);
    motion.update(ms(0), input(0, FORWARD, FORWARD, 179.0, 0.0));
    let a = motion.update(ms(500), input(500, FORWARD, FORWARD, 179.0, 0.0));
    let b = motion.update(ms(600), input(600, FORWARD, FORWARD, -179.0, 0.0));
    vector(a.world, FORWARD);
    close(b.world.right, 2.0_f64.to_radians().sin());
    close(b.world.forward, 2.0_f64.to_radians().cos());
}

#[test]
fn elapsed_time_acceleration_braking_and_reversal_are_partition_independent() {
    let mut coarse = calibrated(config(), 0.0, 0.0);
    let mut fine = calibrated(config(), 0.0, 0.0);
    for motion in [&mut coarse, &mut fine] {
        motion.update(ms(0), input(0, FORWARD, FORWARD, 0.0, 0.0));
    }
    let a = coarse.update(ms(300), input(300, FORWARD, FORWARD, 0.0, 0.0));
    for t in [100, 200] {
        fine.update(ms(t), input(t, FORWARD, FORWARD, 0.0, 0.0));
    }
    let b = fine.update(ms(300), input(300, FORWARD, FORWARD, 0.0, 0.0));
    close(a.world.forward, 0.6);
    vector(a.world, b.world);
    let a = coarse.update(ms(600), input(600, BACK, BACK, 0.0, 0.0));
    for t in [350, 400, 450, 500, 550] {
        fine.update(ms(t), input(t, BACK, BACK, 0.0, 0.0));
    }
    let b = fine.update(ms(600), input(600, BACK, BACK, 0.0, 0.0));
    close(a.world.forward, -0.3);
    vector(a.world, b.world);
    let stopped = coarse.update(ms(650), input(650, ZERO, ZERO, 0.0, 0.0));
    close(stopped.world.forward, -0.1);
    vector(
        coarse
            .update(ms(700), input(700, ZERO, ZERO, 0.0, 0.0))
            .world,
        ZERO,
    );
}

#[test]
fn missing_stale_and_future_samples_clear_motion_immediately() {
    let mut motion = calibrated(
        Config {
            max_sample_age: ms(200),
            ..config()
        },
        0.0,
        0.0,
    );
    motion.update(ms(0), input(0, FORWARD, FORWARD, 0.0, 0.0));
    assert!(
        motion
            .update(ms(100), input(100, FORWARD, FORWARD, 0.0, 0.0))
            .world
            .forward
            > 0.0
    );
    let mut missing = input(110, FORWARD, FORWARD, 0.0, 0.0);
    missing.right = None;
    neutral(motion.update(ms(110), missing), InputError::Missing);
    vector(
        motion
            .update(ms(120), input(120, FORWARD, FORWARD, 0.0, 0.0))
            .world,
        ZERO,
    );
    let mut stale = input(321, FORWARD, FORWARD, 0.0, 0.0);
    stale.left = Some(shoe(120, FORWARD, false));
    neutral(motion.update(ms(321), stale), InputError::Stale);
    neutral(
        motion.update(ms(322), input(323, FORWARD, FORWARD, 0.0, 0.0)),
        InputError::FutureSample,
    );
    vector(
        motion
            .update(ms(323), input(323, FORWARD, FORWARD, 0.0, 0.0))
            .world,
        ZERO,
    );
}

#[test]
fn fresh_replacements_after_long_gap_do_not_bridge_unknown_input() {
    let mut motion = calibrated(
        Config {
            max_sample_age: ms(100),
            ..config()
        },
        0.0,
        0.0,
    );
    motion.update(ms(0), input(0, FORWARD, FORWARD, 0.0, 0.0));
    assert!(
        motion
            .update(ms(100), input(100, FORWARD, FORWARD, 0.0, 0.0))
            .world
            .forward
            > 0.0
    );
    vector(
        motion
            .update(ms(201), input(201, FORWARD, FORWARD, 0.0, 0.0))
            .world,
        ZERO,
    );
    close(
        motion
            .update(ms(251), input(251, FORWARD, FORWARD, 0.0, 0.0))
            .world
            .forward,
        0.1,
    );
}

#[test]
fn timestamp_regression_and_same_stamp_mutation_are_rejected() {
    let mut motion = calibrated(config(), 0.0, 0.0);
    motion.update(ms(10), input(10, FORWARD, FORWARD, 0.0, 0.0));
    neutral(
        motion.update(ms(9), input(9, FORWARD, FORWARD, 0.0, 0.0)),
        InputError::NonMonotonicClock,
    );
    neutral(
        motion.update(ms(11), input(9, FORWARD, FORWARD, 0.0, 0.0)),
        InputError::NonMonotonicSample,
    );
    neutral(
        motion.update(ms(12), input(10, BACK, FORWARD, 0.0, 0.0)),
        InputError::ChangedSample,
    );
    vector(
        motion
            .update(ms(13), input(10, FORWARD, FORWARD, 0.0, 0.0))
            .world,
        ZERO,
    );
}

#[test]
fn invalid_shoe_and_orientation_are_neutral() {
    let mut motion = calibrated(config(), 0.0, 0.0);
    for value in [f64::NAN, f64::INFINITY, -1.01] {
        let invalid = Vector2 {
            right: value,
            forward: 0.0,
        };
        neutral(
            motion.update(ms(10), input(10, invalid, FORWARD, 0.0, 0.0)),
            InputError::InvalidShoe,
        );
    }
    for bad in [
        Quaternion {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 0.0,
        },
        Quaternion {
            x: f64::NAN,
            ..yaw(0.0)
        },
        Quaternion {
            x: 2.0_f64.sqrt() / 2.0,
            y: 0.0,
            z: 0.0,
            w: 2.0_f64.sqrt() / 2.0,
        },
    ] {
        let mut snapshot = input(10, FORWARD, FORWARD, 0.0, 0.0);
        snapshot.direction = Some(timed(10, bad));
        neutral(
            motion.update(ms(10), snapshot),
            InputError::InvalidOrientation,
        );
    }
}

#[test]
fn failed_calibration_disables_old_alignment() {
    let mut motion = calibrated(config(), 0.0, 0.0);
    let bad = Quaternion { w: 0.0, ..yaw(0.0) };
    assert_eq!(
        motion.calibrate(ms(10), timed(10, bad), timed(10, yaw(0.0))),
        Err(InputError::InvalidOrientation)
    );
    neutral(
        motion.update(ms(11), input(11, FORWARD, FORWARD, 0.0, 0.0)),
        InputError::Uncalibrated,
    );
}

fn contacts(t: u64, left: bool, right: bool) -> Input {
    Input {
        left: Some(shoe(t, ZERO, left)),
        right: Some(shoe(t, ZERO, right)),
        ..input(t, ZERO, ZERO, 0.0, 0.0)
    }
}

#[test]
fn cadence_requires_alternating_rising_contacts_and_expires() {
    let mut motion = calibrated(config(), 0.0, 0.0);
    assert_eq!(motion.update(ms(0), contacts(0, true, false)).cadence, None);
    assert_eq!(
        motion.update(ms(100), contacts(100, false, false)).cadence,
        None
    );
    assert_eq!(
        motion.update(ms(200), contacts(200, true, false)).cadence,
        None
    );
    assert_eq!(
        motion.update(ms(300), contacts(300, false, false)).cadence,
        None
    );
    close(
        motion
            .update(ms(700), contacts(700, false, true))
            .cadence
            .unwrap(),
        120.0,
    );
    close(
        motion
            .update(ms(800), contacts(800, false, true))
            .cadence
            .unwrap(),
        120.0,
    );
    assert_eq!(
        motion.update(ms(900), contacts(900, false, false)).cadence,
        Some(120.0)
    );
    assert_eq!(
        motion.update(ms(1000), contacts(1000, false, true)).cadence,
        None
    );
    assert_eq!(
        motion
            .update(ms(1100), contacts(1100, false, false))
            .cadence,
        None
    );
    close(
        motion
            .update(ms(1500), contacts(1500, true, false))
            .cadence
            .unwrap(),
        120.0,
    );
    assert_eq!(
        motion.update(ms(2501), contacts(2501, true, false)).cadence,
        None
    );
}

#[test]
fn cadence_discards_simultaneous_and_late_cross_foot_edges() {
    let mut motion = calibrated(config(), 0.0, 0.0);
    motion.update(ms(0), contacts(0, false, false));
    motion.update(ms(100), contacts(100, true, false));
    motion.update(ms(200), contacts(200, false, false));
    assert_eq!(
        motion.update(ms(300), contacts(300, false, true)).cadence,
        Some(300.0)
    );
    motion.update(ms(400), contacts(400, false, false));
    let simultaneous = motion.update(ms(500), contacts(500, true, true));
    assert_eq!(simultaneous.status, Status::Active);
    assert_eq!(simultaneous.cadence, None);

    let mut async_motion = calibrated(config(), 0.0, 0.0);
    async_motion.update(ms(400), contacts(400, false, false));
    let mut left_edge = contacts(500, true, false);
    // The right shoe has not reported a new sample yet.
    left_edge.right = Some(shoe(400, ZERO, false));
    async_motion.update(ms(500), left_edge);
    let mut late = contacts(600, false, true);
    late.right = Some(shoe(450, ZERO, true));
    let late = async_motion.update(ms(600), late);
    assert_eq!(late.status, Status::Active);
    assert_eq!(late.cadence, None);
}

#[test]
fn distinct_asynchronous_contacts_use_sample_times_and_cannot_be_recounted() {
    let mut motion = calibrated(config(), 0.0, 0.0);
    motion.update(ms(0), contacts(0, false, false));
    let mut both = contacts(400, true, true);
    both.left = Some(shoe(300, ZERO, true));
    both.right = Some(shoe(100, ZERO, true));
    let first = motion.update(ms(400), both);
    assert_eq!(first.status, Status::Active);
    assert_eq!(first.cadence, Some(300.0));
    let repeat = motion.update(ms(500), both);
    assert_eq!(repeat.status, Status::Active);
    assert_eq!(repeat.cadence, Some(300.0));
}

#[test]
fn finite_extreme_gain_and_quaternion_scales_remain_bounded() {
    let mut motion = calibrated(
        Config {
            gain: f64::MAX,
            ..config()
        },
        0.0,
        0.0,
    );
    let tiny = Vector2 {
        right: f64::from_bits(1),
        forward: 0.0,
    };
    motion.update(ms(0), input(0, tiny, tiny, 0.0, 0.0));
    for t in [100, 200, 300, 400, 500] {
        let mut snapshot = input(t, tiny, tiny, 0.0, 0.0);
        snapshot.direction = Some(timed(
            t,
            Quaternion {
                w: f64::MAX,
                ..yaw(0.0)
            },
        ));
        snapshot.headset = Some(timed(
            t,
            Quaternion {
                w: f64::from_bits(1),
                ..yaw(0.0)
            },
        ));
        let out = motion.update(ms(t), snapshot);
        assert_eq!(out.status, Status::Active);
        for v in [out.world, out.headset] {
            assert!(v.right.is_finite() && v.forward.is_finite());
            assert!(v.magnitude() <= 1.0 + 1e-12);
        }
        assert!(out.world.right > 0.0);
    }
}

#[test]
fn invalid_configuration_is_rejected() {
    assert!(matches!(
        Motion::new(Config {
            deadzone: 1.0,
            ..config()
        }),
        Err(ConfigError::Deadzone)
    ));
    assert!(matches!(
        Motion::new(Config {
            gain: f64::INFINITY,
            ..config()
        }),
        Err(ConfigError::Gain)
    ));
    assert!(matches!(
        Motion::new(Config {
            acceleration: 0.0,
            ..config()
        }),
        Err(ConfigError::Acceleration)
    ));
    assert!(matches!(
        Motion::new(Config {
            deceleration: -1.0,
            ..config()
        }),
        Err(ConfigError::Deceleration)
    ));
    assert!(matches!(
        Motion::new(Config {
            max_sample_age: Duration::ZERO,
            ..config()
        }),
        Err(ConfigError::SampleAge)
    ));
    assert!(matches!(
        Motion::new(Config {
            max_step_interval: Duration::ZERO,
            ..config()
        }),
        Err(ConfigError::StepInterval)
    ));
}
