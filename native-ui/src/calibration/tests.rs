use super::*;
use proptest::prelude::*;

/// Run against an explicitly supplied physical calibration recording.
/// This does not invent missing individual shoe events or open a receiver.
#[test]
#[ignore = "explicit local capture path required"]
fn replay_responsive_on_recorded_movement() {
    let path = std::env::var_os("KATWALK_REPLAY_CAPTURE").expect("set KATWALK_REPLAY_CAPTURE");
    let (run, base) = load_saved(Path::new(&path)).unwrap();

    assert!(run.fault.is_none());
    assert!(!run.samples.is_empty());

    eprintln!("Physical recording: {} accepted samples", run.samples.len());

    for mode in [0.0, 2.0] {
        let params = Params {
            pace_model: mode,
            ..base.clone()
        };
        let mut model = Model::default();
        let mut counts = [0usize; STAGE_COUNT];
        let mut sums = [0.0; STAGE_COUNT];
        let mut maximum: [f64; STAGE_COUNT] = [0.0; STAGE_COUNT];
        let mut clipped = [0usize; STAGE_COUNT];
        let mut final_active = None;
        let mut final_motion = None;

        for r in &run.samples {
            model.update_at(&r.sample, &params);
            let (x, y) = model.stick(0.0);
            let mag = x.hypot(y);

            assert!(mag.is_finite() && mag <= 1.000001);

            counts[r.stage] += 1;
            sums[r.stage] += mag;
            maximum[r.stage] = maximum[r.stage].max(mag);
            clipped[r.stage] += usize::from(mag >= 0.999);

            if r.stage == STOP {
                if r.sample.magnitude() >= params.deadzone as f64 {
                    final_active = Some(r.second);
                }
                if mag >= 0.05 {
                    final_motion = Some(r.second);
                }
            }
        }

        assert_eq!(maximum[0], 0.0, "stationary drift");
        assert!(sums[2] > sums[0] && counts.iter().all(|&n| n > 0));

        let tail = final_motion.unwrap() - final_active.unwrap();
        eprintln!(
            "mode={mode} stop tail after last above-deadzone measurement: {:.1} ms",
            tail * 1000.0
        );

        for (stage, name) in STAGES.iter().enumerate() {
            eprintln!(
                "  {}: mean {:.3}, peak {:.3}, saturation {}/{}",
                name.name,
                sums[stage] / counts[stage] as f64,
                maximum[stage],
                clipped[stage],
                counts[stage]
            );
        }
    }
}

#[test]
#[ignore = "explicit local capture path required"]
fn replay_walk_stability() {
    let path = std::env::var_os("KATWALK_REPLAY_CAPTURE").expect("set capture");
    let (run, _) = load_saved(Path::new(&path)).unwrap();
    let config = Store::load();
    let base = config.effective(None);

    for mode in [0.0, 1.0, 2.0] {
        let params = Params {
            pace_model: mode,
            ..base.clone()
        };
        let mut model = Model::default();
        let mut stats: [Vec<(f64, f64, f64, f64)>; STAGE_COUNT] =
            std::array::from_fn(|_| Vec::new());
        let mut previous: Option<(usize, f64, f64)> = None;

        for r in &run.samples {
            model.update_at(&r.sample, &params);
            // Isolate shoe-direction jitter from deliberate body turning and HMD yaw.
            let (x, y) = model.stick(model.heading);
            let mag = x.hypot(y);

            if let Some((stage, old_x, old_y)) = previous
                && stage == r.stage
                && r.second > 1.0
            {
                let delta = (x - old_x).hypot(y - old_y);
                stats[r.stage].push((
                    mag,
                    x.abs(),
                    delta,
                    if mag > 0.05 {
                        x.atan2(y).to_degrees().abs()
                    } else {
                        0.0
                    },
                ));
            }
            previous = Some((r.stage, x, y));
        }
        for (i, rows) in stats.iter().enumerate() {
            if rows.is_empty() {
                continue;
            }

            let mean = |f: fn(&(f64, f64, f64, f64)) -> f64| {
                rows.iter().map(f).sum::<f64>() / rows.len() as f64
            };
            let angles: Vec<_> = rows.iter().filter(|r| r.0 > 0.05).map(|r| r.3).collect();
            let ripple = (mean(|r| r.0 * r.0) - mean(|r| r.0).powi(2))
                .max(0.0)
                .sqrt();
            eprintln!(
                "mode={mode} {} mean={:.4} speed_sd={:.4} lateral_abs={:.4} step_delta={:.4} angle_p90={:.2} dropout={:.3}",
                STAGES[i].name,
                mean(|r| r.0),
                ripple,
                mean(|r| r.1),
                mean(|r| r.2),
                quantile(angles, 0.9),
                rows.iter().filter(|r| r.0 < 0.05).count() as f64 / rows.len() as f64
            );
        }
    }
}

/// Replay only recorded published snapshots. This cannot recover the
/// original individual HID event timing or actual in-game displacement.
#[test]
#[ignore = "explicit live capture path required"]
fn replay_live_skyrim_snapshot() {
    use std::io::{BufRead, BufReader};
    let path = std::env::var_os("KATWALK_LIVE_CAPTURE").expect("set live capture");
    let input = BufReader::new(std::fs::File::open(path).unwrap());
    let mut frames = Vec::new();
    let mut last_mtime = None;
    let mut base = None;
    let start = Instant::now();
    let mut origin = None;

    for line in input.lines() {
        let row: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
        let s = &row["state"];

        if s["game_appid"].as_str() != Some("611670") {
            continue;
        }

        let mtime = row["state_mtime_ns"].as_u64().unwrap();

        if last_mtime == Some(mtime) {
            continue;
        }

        last_mtime = Some(mtime);

        if base.is_none() {
            base = Some(serde_json::from_value::<Params>(s["params"].clone()).unwrap());
        }

        let t = row["t"].as_f64().unwrap();
        let origin = *origin.get_or_insert(t);
        let shoe = |key: &str| {
            let a = s[key].as_array().unwrap();

            Some((a[0].as_i64().unwrap() as i16, a[1].as_i64().unwrap() as i16))
        };
        let sample = Sample {
            time: start + Duration::from_secs_f64(t - origin),
            q: [1.0, 0.0, 0.0, 0.0], // local shoe vector only; no reconstructed pose
            left: shoe("footL"),
            right: shoe("footR"),
            gl: s["groundedL"].as_bool().unwrap(),
            gr: s["groundedR"].as_bool().unwrap(),
            fresh_left: s["left_ready"].as_bool().unwrap(),
            fresh_right: s["right_ready"].as_bool().unwrap(),
        };
        let old = s["stick"].as_array().unwrap();
        let old_mag = old[0].as_f64().unwrap().hypot(old[1].as_f64().unwrap());
        frames.push((sample, old_mag));
    }

    let base = base.expect("game recorded");

    assert!(frames.len() > 100);

    for (scale, deadzone, headroom) in [(0.72, 20.0, 1.0), (0.72, 20.0, 1.2)] {
        let p = Params {
            heading_mode: 1.0,
            pace_model: 1.0,
            speed_scale: scale,
            speed_headroom: headroom,
            deadzone,
            ..base.clone()
        };
        let mut m = Model::default();
        let (mut old_sat, mut new_sat, mut fine_count, mut old_fine, mut new_fine) =
            (0, 0, 0, 0, 0);
        let mut new_speeds = Vec::new();
        let (mut quiet, mut micro, mut old_micro, mut new_micro) = (0, 0, 0, 0);

        for (s, old_mag) in &frames {
            m.update_at(s, &p);
            let (x, y) = m.stick_for_game(None, &p);
            let mag = x.hypot(y);

            assert!(mag.is_finite() && mag <= 1.000001);

            old_sat += usize::from(*old_mag >= 0.999);
            new_sat += usize::from(mag >= 0.999);

            if mag > 0.05 {
                new_speeds.push(m.out_speed);
            }

            let l = if s.gl && s.fresh_left {
                s.left.unwrap()
            } else {
                (0, 0)
            };
            let r = if s.gr && s.fresh_right {
                s.right.unwrap()
            } else {
                (0, 0)
            };
            let lm = f64::from(l.0).hypot(f64::from(l.1));
            let rm = f64::from(r.0).hypot(f64::from(r.1));
            let (one, other, v) = if lm >= rm { (lm, rm, l) } else { (rm, lm, r) };

            if s.time.duration_since(start) < Duration::from_secs(28) {
                quiet += usize::from(mag > 0.0);
            }
            if (20.0..60.0).contains(&one) && other < 20.0 {
                micro += 1;
                old_micro += usize::from(*old_mag > 0.005);
                new_micro += usize::from(mag > 0.005);
            }
            if (60.0..=400.0).contains(&one)
                && other < 60.0
                && i32::from(v.0).abs() > i32::from(v.1).abs()
            {
                fine_count += 1;
                old_fine += usize::from(*old_mag >= 0.025);
                new_fine += usize::from(mag >= 0.025 && x * f64::from(v.0) < 0.0);
            }
        }

        eprintln!(
            "live snapshot replay scale={scale} headroom={headroom}: samples={} old_clip={old_sat} new_clip={new_sat} fine_candidates={fine_count} old_above_0.025={old_fine} new_above_0.025_correct_lateral_sign={new_fine} new_unclipped_speed_p99={:.4}",
            frames.len(),
            quantile(new_speeds, 0.99)
        );
        eprintln!(
            "deadzone={deadzone}: first_28s_nonzero={quiet}, micro_candidates={micro}, old_nonzero={old_micro}, new_nonzero={new_micro}"
        );
    }
}

// Replays the production movement model, not an approximate simulation.
// Real calibration stages are labeled by task, not measured trajectories.
// The latest live-game windows are inferred from recorded rotation rate.
#[test]
#[ignore = "explicit calibration and live capture required"]
fn compare_paired_steering_and_turning() {
    use std::io::{BufRead, BufReader};
    let path = std::env::var_os("KATWALK_REPLAY_CAPTURE").unwrap();
    let (run, _) = load_saved(Path::new(&path)).unwrap();
    let path = std::env::var_os("KATWALK_LIVE_CAPTURE").unwrap();
    let file = BufReader::new(std::fs::File::open(path).unwrap());
    let start = Instant::now();
    let mut origin = None;
    let mut last_mtime = None;
    let mut live = Vec::new();

    for line in file.lines() {
        let row: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
        let s = &row["state"];

        if s["game_appid"].as_str() != Some("611670") {
            continue;
        }

        let mt = row["state_mtime_ns"].as_u64().unwrap();

        if last_mtime == Some(mt) {
            continue;
        }

        last_mtime = Some(mt);
        let t = row["t"].as_f64().unwrap();
        let zero = *origin.get_or_insert(t);
        let t = t - zero;
        let h = -s["heading"].as_f64().unwrap().to_radians() / 2.;
        let shoe = |k: &str| {
            let a = s[k].as_array().unwrap();

            Some((a[0].as_i64().unwrap() as i16, a[1].as_i64().unwrap() as i16))
        };
        live.push((
            t,
            Sample {
                time: start + Duration::from_secs_f64(t),
                q: [h.cos(), 0., h.sin(), 0.],
                left: shoe("footL"),
                right: shoe("footR"),
                gl: s["groundedL"].as_bool().unwrap(),
                gr: s["groundedR"].as_bool().unwrap(),
                fresh_left: s["left_ready"].as_bool().unwrap(),
                fresh_right: s["right_ready"].as_bool().unwrap(),
            },
        ));
    }

    let base = Params {
        pace_model: 1.,
        heading_mode: 1.,
        deadzone: 20.,
        accuracy: 0.34,
        speed_scale: 0.72,
        speed_headroom: 1.2,
        ..Params::default()
    };
    use crate::runtime::movement::DirectionResponse;
    for (paired, turn, policy) in [
        (1., 0.25, DirectionResponse::BASELINE),
        (1., 0.25, DirectionResponse::ACTIVE),
        (
            1.,
            0.25,
            DirectionResponse {
                weak_bilateral: true,
                ..DirectionResponse::ACTIVE
            },
        ),
    ] {
        let p = Params {
            paired_steering: paired,
            turn_slowdown: turn,
            ..base.clone()
        };
        let mut model = Model::default();
        let mut real: [Vec<(f64, f64, f64)>; STAGE_COUNT] = std::array::from_fn(|_| Vec::new());

        for r in &run.samples {
            model.update_with_direction_response(&r.sample, &p, policy);
            let (x, y) = model.stick_for_game(None, &p);
            let mag = x.hypot(y);

            if r.second >= 1. {
                real[r.stage].push((mag, x.abs(), x.atan2(y).to_degrees().abs()));
            }
        }

        eprintln!("CALIBRATION paired={paired} turn={turn} policy={policy:?}");

        for (i, a) in real.iter().enumerate() {
            let n = a.len() as f64;
            let mean = a.iter().map(|v| v.0).sum::<f64>() / n;
            let angle = quantile(a.iter().filter(|v| v.0 > 0.05).map(|v| v.2).collect(), 0.9);
            let sd = (a.iter().map(|v| v.0 * v.0).sum::<f64>() / n - mean * mean)
                .max(0.)
                .sqrt();
            eprintln!(
                "{} mean={mean:.4} sd={sd:.4} lateral_mean={:.4} local_angle_p90={angle:.2}",
                STAGES[i].name,
                a.iter().map(|v| v.1).sum::<f64>() / n
            );
        }

        let mut model = Model::default();
        let mut all = Vec::new();
        let mut previous = 0.0f64;
        let mut stats: [Vec<(f64, f64)>; 6] = std::array::from_fn(|_| Vec::new());

        for (t, s) in &live {
            model.update_with_direction_response(s, &p, policy);
            let (x, y) = model.stick_for_game(None, &p);
            let mag = x.hypot(y);
            all.push((mag, (mag - previous).abs(), s.magnitude() >= 20.));
            previous = mag;
            let windows = [
                (51., 57.),
                (60., 63.),
                (66., 78.),
                (81., 87.),
                (93., 99.),
                (129., 135.),
            ];

            for (i, (a, b)) in windows.iter().enumerate() {
                if *t >= *a && *t < *b {
                    stats[i].push((mag, x.atan2(y).to_degrees().abs()));
                }
            }
        }

        eprintln!("LIVE paired={paired} turn={turn} policy={policy:?}");
        let n = all.len() as f64;
        let measured = all.iter().filter(|v| v.2).count().max(1) as f64;
        eprintln!(
            "FULL frames={} mean_pace={:.6} mean_delta={:.6} measured_dropout={:.6} clipping={}",
            all.len(),
            all.iter().map(|v| v.0).sum::<f64>() / n,
            all.iter().map(|v| v.1).sum::<f64>() / n,
            all.iter().filter(|v| v.2 && v.0 < 0.005).count() as f64 / measured,
            all.iter().filter(|v| v.0 >= 0.999).count()
        );

        for (i, a) in stats.iter().enumerate() {
            if a.is_empty() {
                continue;
            }

            let n = a.len() as f64;
            let mean = a.iter().map(|v| v.0).sum::<f64>() / n;
            eprintln!(
                "window={i} mean={mean:.4} angle_p90={:.2} active={}",
                quantile(a.iter().filter(|v| v.0 > 0.05).map(|v| v.1).collect(), 0.9),
                a.iter().filter(|v| v.0 > 0.005).count()
            );
        }
    }
}

#[test]
fn varied_gait_direction_and_turning_scenarios() {
    // Deterministic coverage of varying pace, contact asymmetry, shoe
    // angle and friction, not an assertion that height/mass predict counts.
    // Smaller profiles include weaker amplitudes and higher cadences,
    // but the ranges deliberately overlap.
    let mut stats = [[[0.0f64; 9]; 3]; 2];
    let mut samples = 0usize;

    for group in 0..3usize {
        for seed in 0..120usize {
            let mut rng = (1 + (group * 120 + seed) as u64).wrapping_mul(73129);
            let mut draw = || {
                rng = rng
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);

                ((rng >> 32) as f64) / (u32::MAX as f64)
            };
            let height = [1.55, 1.70, 1.85][group] + draw() * 0.15;
            let weight = [45., 55., 80.][group] + draw() * [25., 45., 45.][group];
            let hz = [55., 85., 90., 133., 250.][seed % 5];
            let dt = 1. / hz;
            let freq = [0.9, 0.75, 0.65][group] + draw() * 0.8;
            let amplitude = [280., 350., 450.][group] + draw() * [2200., 2800., 3300.][group];
            let duty = 0.43 + draw() * 0.3;
            let bias = [draw() * 20., -draw() * 20.];
            let asymmetry = 0.65 + draw() * 0.85;
            let wobble = draw() * 8.;
            let lag = draw() * 0.11;
            let phase = draw();
            let micro = 30. + draw() * 75.;
            let p = Params {
                pace_model: 1.,
                heading_mode: 1.,
                deadzone: 20.,
                accuracy: 0.34,
                speed_scale: 0.72,
                speed_headroom: 1.2,
                player_height: height as f32,
                ..Params::default()
            };
            let candidate = Params {
                paired_steering: 1.,
                turn_slowdown: 0.25,
                ..p.clone()
            };
            let mut models = [Model::default(), Model::default()];
            let start = Instant::now();

            for i in 0..(13. * hz) as usize {
                let t = i as f64 * dt;
                let (a, pace) = if t < 0.6 {
                    (0., 0.)
                } else if t < 1.5 {
                    (90., micro)
                } else if t < 4.5 {
                    (0., amplitude)
                } else if t < 6. {
                    (45., amplitude)
                } else if t < 7. {
                    (90., amplitude)
                } else if t < 8. {
                    (180., amplitude)
                } else if t < 11. {
                    (0., amplitude)
                } else {
                    (0., 0.)
                };
                // Sensor is on a compliant harness, not rigidly fixed
                // to the pelvis. Repeated sway plus delayed turn.
                let body = ((t - 8.5 - lag) * 105.).clamp(0., 210.);
                let h =
                    -(body + wobble * (t * std::f64::consts::TAU * freq).sin()).to_radians() / 2.;
                let mut feet = [None, None];
                let mut contacts = [false, false];

                for k in 0..2 {
                    let x = (t * freq + phase + k as f64 * 0.5).rem_euclid(1.);
                    let strength = if t < 0.6 || t >= 11. {
                        0.
                    } else if t < 1.5 {
                        if k == 1 { pace } else { 0. }
                    } else if x < duty {
                        pace * (std::f64::consts::PI * x / duty).sin()
                            * if k == 1 { asymmetry } else { 1. }
                    } else {
                        0.
                    };
                    contacts[k] = strength > 0. || t < 0.6 || t >= 11.;
                    let dir = (a + if (1.5..11.).contains(&t) {
                        bias[k] + (draw() - 0.5) * 8.
                    } else {
                        0.
                    })
                    .to_radians();
                    let sx = -strength * dir.sin() + (draw() - 0.5) * 4.;
                    let sy = strength * dir.cos() + (draw() - 0.5) * 4.;
                    feet[k] = Some((sx.round() as i16, sy.round() as i16));
                }

                let fresh = t < 12.;
                let sample = Sample {
                    time: start + Duration::from_secs_f64(t),
                    q: [h.cos(), 0., h.sin(), 0.],
                    left: feet[0],
                    right: feet[1],
                    gl: contacts[0],
                    gr: contacts[1],
                    fresh_left: fresh,
                    fresh_right: fresh,
                };

                for (m, params) in [&p, &candidate].into_iter().enumerate() {
                    let model = &mut models[m];
                    model.update_at(&sample, params);
                    let (x, y) = model.stick_for_game(None, params);
                    let mag = x.hypot(y);

                    assert!(mag.is_finite() && mag <= 1.000001);

                    if t < 0.6 || t >= 11.3 {
                        assert!(
                            mag <= 1e-9,
                            "unexpected motion group={group} seed={seed} t={t} model={m} height={height} weight={weight}"
                        );
                    }

                    let st = &mut stats[m][group];

                    if (0.9..1.45).contains(&t) {
                        st[6] += mag;
                        st[7] += 1.;

                        assert!(x >= -1e-9, "small lateral input reversed");
                    }

                    let stable = (2.2..4.4).contains(&t)
                        || (5.1..5.9).contains(&t)
                        || (6.5..6.9).contains(&t)
                        || (7.5..7.9).contains(&t)
                        || (8.5..10.9).contains(&t);
                    let transition = (4.5..5.0).contains(&t)
                        || (6.0..6.5).contains(&t)
                        || (7.0..7.5).contains(&t)
                        || (8.0..8.5).contains(&t);

                    if mag > 0.025 && (stable || transition) {
                        let err = (x.atan2(y).to_degrees() - a + 180.).rem_euclid(360.) - 180.;
                        let k = if stable { 0 } else { 2 };
                        st[k] += err * err;
                        st[k + 1] += 1.;
                    }
                    if (9.0..10.3).contains(&t) {
                        st[4] += mag;
                        st[5] += 1.;
                    }
                    if (2.2..4.4).contains(&t) {
                        st[8] += mag;
                    }
                }

                samples += 1;
            }
        }
    }

    eprintln!("SYNTHETIC 360 scenarios, {samples} frames per variant (720 model replays)");

    for g in 0..3 {
        for (m, group_stats) in stats.iter().enumerate() {
            let a = group_stats[g];
            eprintln!(
                "group={g} model={m} steady_rmse={:.3} transition_rmse={:.3} turn_mean={:.5} fine_mean={:.6} straight_integral={:.4}",
                (a[0] / a[1]).sqrt(),
                (a[2] / a[3]).sqrt(),
                a[4] / a[5],
                a[6] / a[7],
                a[8]
            );
        }

        let a = stats[0][g];
        let b = stats[1][g];

        assert!((b[6] - a[6]).abs() < 1e-6, "fine sensitivity changed");
        assert!(
            (b[8] - a[8]).abs() <= 1e-5 * a[8].max(1.0),
            "straight pace changed"
        );
        assert!(b[4] / b[5] < a[4] / a[5], "turn correction not effective");
        assert!(
            (b[0] / b[1]).sqrt() < (a[0] / a[1]).sqrt(),
            "steady direction regressed"
        );
        assert!(
            (b[2] / b[3]).sqrt() < (a[2] / a[3]).sqrt() + 5.0,
            "transition direction regressed"
        );
    }
}

/// A second independent suite with variable packet cadence, shorter and
/// longer strides, biased/asymmetric shoes, and continuously changing
/// intentional directions. Every candidate runs the production model.
#[test]
#[ignore = "offline parameter comparison"]
fn sweep_direction_response() {
    use crate::runtime::movement::DirectionResponse;

    #[derive(Clone, Copy)]
    struct Frame {
        sample: Sample,
        target: f64,
        transition: bool,
        measured: bool,
        head: f64,
    }

    fn cases(first: u64, count: usize) -> Vec<(usize, Params, Vec<Frame>)> {
        let mut cases = Vec::new();
        let start = Instant::now();

        for seed in first..first + count as u64 {
            let group = seed as usize % 3;
            let mut rng = (seed + 1).wrapping_mul(0x9e3779b97f4a7c15);
            let mut rand = || {
                rng = rng
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);

                (rng >> 32) as f64 / u32::MAX as f64
            };
            let hz = [48., 70., 87., 120., 185., 260.][seed as usize % 6];
            let freq = 0.55 + 1.30 * rand();
            let duty = 0.38 + 0.38 * rand();
            let phase = rand();
            let amplitude = [170., 250., 350.][group] + rand() * [2400., 2900., 3550.][group];
            let asym = 0.45 + 1.2 * rand();
            let biases = [rand() * 22. - 4., 4. - rand() * 22.];
            let noise = 1. + rand() * 9.;
            let wobble = rand() * 14.;
            let lag = rand() * 0.16;
            let (d1, d2) = (
                [15., 30., 45., 60., 90., 135.][seed as usize % 6],
                [30., 45., 90., 135., 180.][seed as usize % 5],
            );
            let sign = if seed % 2 == 0 { 1. } else { -1. };
            let smooth = seed % 3 == 0;
            let height = [1.55, 1.70, 1.85][group] + rand() * 0.15;
            let p = Params {
                pace_model: 1.,
                heading_mode: 1.,
                deadzone: 20.,
                accuracy: 0.34,
                speed_scale: 0.72,
                speed_headroom: 1.2,
                paired_steering: 1.,
                turn_slowdown: 0.25,
                player_height: height as f32,
                ..Params::default()
            };
            let mut t = 0.0f64;
            let mut rows = Vec::new();

            while t < 12. {
                let (a, scale, transition) = if t < 0.5 {
                    (0., 0., false)
                } else if t < 2.6 {
                    (0., 1., false)
                } else if t < 4.3 {
                    (
                        sign * d1
                            * if smooth {
                                ((t - 2.6) / 0.3).min(1.)
                            } else {
                                1.
                            },
                        1.,
                        t < 3.1,
                    )
                } else if t < 6.0 {
                    (sign * (d1 + d2), 0.7, t < 4.8)
                } else if t < 7.7 {
                    (-sign * 45., 0.45, t < 6.5)
                } else if t < 9.5 {
                    (0., 1.2, t < 8.2)
                } else if t < 10.2 {
                    (90., 0.05, true)
                } else {
                    (0., 0., false)
                };
                let true_body = ((t - 7.7) * 110.).clamp(0., 190.);
                let observed_body = ((t - 7.7 - lag) * 110.).clamp(0., 190.)
                    + wobble * (t * freq * std::f64::consts::TAU).sin();
                let q = -observed_body.to_radians() / 2.;
                let head = true_body + 60. * (1.1 * t).sin();
                let mut feet = [None, None];
                let mut active = [false, false];

                for k in 0..2 {
                    let ph = (t * freq + phase + k as f64 * 0.5).rem_euclid(1.);
                    let contact = ph < duty;
                    let amp = if scale > 0. && contact {
                        amplitude
                            * scale
                            * (std::f64::consts::PI * ph / duty).sin()
                            * if k == 1 { asym } else { 1. }
                    } else {
                        0.
                    };
                    let theta = (a + biases[k] + (rand() - 0.5) * noise * 2.).to_radians();
                    feet[k] = Some((
                        (-amp * theta.sin() + (rand() - 0.5) * 4.).round() as i16,
                        (amp * theta.cos() + (rand() - 0.5) * 4.).round() as i16,
                    ));
                    active[k] = contact || scale == 0.;
                }

                let s = Sample {
                    time: start + Duration::from_secs_f64(t),
                    q: [q.cos(), 0., q.sin(), 0.],
                    left: feet[0],
                    right: feet[1],
                    gl: active[0],
                    gr: active[1],
                    fresh_left: t < 11.6,
                    fresh_right: t < 11.6,
                };
                rows.push(Frame {
                    sample: s,
                    target: a,
                    transition,
                    measured: s.magnitude() >= 20.,
                    head,
                });
                t += (0.65 + 0.7 * rand()) / hz;
            }

            cases.push((group, p, rows));
        }

        cases
    }

    fn evaluate(cases: &[(usize, Params, Vec<Frame>)], r: DirectionResponse) -> [[f64; 10]; 3] {
        let mut result = [[0.0f64; 10]; 3];

        for (group, p, rows) in cases {
            let mut model = Model::default();

            for (i, f) in rows.iter().enumerate() {
                model.update_with_direction_response(&f.sample, p, r);
                let (x, y) = model.stick_for_game(None, p);
                let mag = x.hypot(y);
                let t = f
                    .sample
                    .time
                    .duration_since(rows[0].sample.time)
                    .as_secs_f64();

                assert!(mag.is_finite() && mag <= 1.000001);

                if t < 0.5 || t >= 10.5 {
                    assert!(mag < 1e-9, "unexpected motion t={t} policy={r:?}");
                }
                if i == 0 {
                    model.recenter(Some(f.head));
                }

                let st = &mut result[*group];

                if (0.9..9.5).contains(&t) && f.measured {
                    let err = if mag > 0.005 {
                        (x.atan2(y).to_degrees() - f.target + 180.).rem_euclid(360.) - 180.
                    } else {
                        90.
                    };
                    let j = if f.transition { 2 } else { 0 };
                    st[j] += err * err;
                    st[j + 1] += 1.;
                    st[4] += mag;
                    st[5] += 1.;
                    if mag <= 0.005 {
                        st[6] += 1.;
                    }
                }
                if (9.65..10.2).contains(&t) && f.measured {
                    st[7] += mag;
                    st[8] += 1.;
                }

                // Independent head motion must not alter the reconstructed
                // body-relative direction after HMD compensation.
                let body = Params {
                    heading_mode: 0.,
                    ..p.clone()
                };
                let (a, b) = model.stick_for_game(Some(f.head), &body);
                let (c, d) = model.stick_for_game(Some(f.head + 90.), &body);

                if mag > 0.005 {
                    let diff = (c.atan2(d).to_degrees() - a.atan2(b).to_degrees() - 90. + 180.)
                        .rem_euclid(360.)
                        - 180.;

                    assert!(diff.abs() < 1e-7);
                }

                st[9] += 1.;
            }
        }

        result
    }
    let train = cases(31000, 120);
    let held = cases(97000, 360);
    let metrics = |s: &[[f64; 10]; 3]| {
        let mut v = [0.0f64; 10];

        for a in s {
            for i in 0..10 {
                v[i] += a[i];
            }
        }

        let steady = (v[0] / v[1]).sqrt();
        let trans = (v[2] / v[3]).sqrt();

        [
            steady,
            trans,
            v[4] / v[5],
            v[6] / v[5],
            v[7] / v[8],
            steady + trans,
        ]
    };
    // A candidate must preserve the actual prompted forward-gait trace,
    // in addition to performing well on invented changes of direction.
    let path = std::env::var_os("KATWALK_REPLAY_CAPTURE").expect("set real calibration capture");
    let (real, _) = load_saved(Path::new(&path)).unwrap();
    let real_p = Params {
        pace_model: 1.,
        heading_mode: 1.,
        paired_steering: 1.,
        turn_slowdown: 0.25,
        deadzone: 20.,
        speed_scale: 0.72,
        speed_headroom: 1.2,
        accuracy: 0.34,
        ..Params::default()
    };
    let real_eval = |policy: DirectionResponse| {
        let mut model = Model::default();
        let mut data: [[Vec<(f64, f64, f64)>; STAGE_COUNT]; 2] =
            std::array::from_fn(|_| std::array::from_fn(|_| Vec::new()));

        for r in &real.samples {
            model.update_with_direction_response(&r.sample, &real_p, policy);

            if r.second < 1.0 {
                continue;
            }

            let (x, y) = model.stick_for_game(None, &real_p);
            let half = usize::from(r.second >= STAGES[r.stage].seconds as f64 / 2.);
            data[half][r.stage].push((x.hypot(y), x.abs(), x.atan2(y).to_degrees().abs()));
        }

        let result: [[[f64; 3]; STAGE_COUNT]; 2] = std::array::from_fn(|h| {
            std::array::from_fn(|i| {
                let a = &data[h][i];
                let n = a.len().max(1) as f64;

                [
                    a.iter().map(|v| v.0).sum::<f64>() / n,
                    a.iter().map(|v| v.1).sum::<f64>() / n,
                    quantile(a.iter().filter(|v| v.0 > 0.05).map(|v| v.2).collect(), 0.9),
                ]
            })
        });

        result
    };
    let baseline = DirectionResponse::BASELINE;
    let real_base = real_eval(baseline);
    let real_ok = |v: &[[[f64; 3]; STAGE_COUNT]; 2], half: usize| {
        (1..6).all(|i| {
            (v[half][i][0] - real_base[half][i][0]).abs() <= 0.002
                && v[half][i][1] <= real_base[half][i][1] + 0.002
                && v[half][i][2] <= real_base[half][i][2] + 0.5
        })
    };
    let base = evaluate(&train, baseline);
    let bm = metrics(&base);
    let mut rank = vec![(bm[5], baseline, bm)];

    for threshold in [10., 20., 25., 35., 45.] {
        for factor in [0.15, 0.3, 0.5, 0.7] {
            for corroborated_only in [false, true] {
                let policy = DirectionResponse {
                    start_deg: threshold,
                    fast_factor: factor,
                    corroborated_only,
                    weak_bilateral: false,
                };
                let m = metrics(&evaluate(&train, policy));
                let real_candidate = real_eval(policy);

                if real_ok(&real_candidate, 0)
                    && m[0] <= bm[0] * 1.01
                    && (m[2] - bm[2]).abs() <= bm[2] * 0.01
                    && m[3] <= bm[3] + 0.001
                    && (m[4] - bm[4]).abs() < 0.005
                {
                    rank.push((m[5], policy, m));
                }
            }
        }
    }

    rank.sort_by(|a, b| a.0.total_cmp(&b.0));
    eprintln!("DIRECTION SWEEP candidates=41 training_cases=120 holdout_cases=360");
    eprintln!("BASELINE TRAIN {bm:?}");

    for x in rank.iter().take(10) {
        eprintln!("TRAIN {x:?}");
    }

    let chosen = rank[0].1;
    let real_chosen = real_eval(chosen);
    eprintln!(
        "REAL baseline={real_base:?} candidate={real_chosen:?} held_gate={}",
        real_ok(&real_chosen, 1)
    );
    let b = evaluate(&held, baseline);
    let c = evaluate(&held, chosen);

    assert_eq!(
        chosen,
        DirectionResponse::ACTIVE,
        "selected production policy changed"
    );
    assert!(real_ok(&real_chosen, 1), "held-out calibration regression");

    let weak = evaluate(
        &held,
        DirectionResponse {
            weak_bilateral: true,
            ..chosen
        },
    );
    eprintln!("HELD WEAK COMBINED {:?}", metrics(&weak));
    eprintln!(
        "HELD BASELINE {:?} CANDIDATE {:?} SELECTED {chosen:?}",
        metrics(&b),
        metrics(&c)
    );

    for g in 0..3 {
        let a = b[g];
        let z = c[g];

        assert!(
            (z[0] / z[1]).sqrt() <= (a[0] / a[1]).sqrt() + 0.01,
            "steady group={g}"
        );
        assert!(
            (z[2] / z[3]).sqrt() < (a[2] / a[3]).sqrt(),
            "transition group={g}"
        );
        assert!((z[4] / z[5] - a[4] / a[5]).abs() < 0.001, "pace group={g}");
        assert!(z[6] / z[5] <= a[6] / a[5] + 0.0001, "dropout group={g}");
        assert!((z[7] / z[8] - a[7] / a[8]).abs() < 0.001, "fine group={g}");

        eprintln!(
            "HELD group={g} steady={:.4}->{:.4} transition={:.4}->{:.4} mean_pace={:.6}->{:.6} dropout={:.6}->{:.6} fine={:.6}->{:.6} frames={}",
            (a[0] / a[1]).sqrt(),
            (z[0] / z[1]).sqrt(),
            (a[2] / a[3]).sqrt(),
            (z[2] / z[3]).sqrt(),
            a[4] / a[5],
            z[4] / z[5],
            a[6] / a[5],
            z[6] / z[5],
            a[7] / a[8],
            z[7] / z[8],
            a[9]
        );
    }
}

#[test]
#[ignore = "offline weak-gait experiment"]
fn compare_weak_gait() {
    use crate::runtime::movement::DirectionResponse;
    let base = DirectionResponse {
        weak_bilateral: false,
        ..DirectionResponse::ACTIVE
    };
    let candidate = DirectionResponse {
        weak_bilateral: true,
        ..base
    };
    let start = Instant::now();
    let mut results = [[0.0f64; 8]; 2];
    let heldout = std::env::var_os("KATWALK_WEAK_HOLDOUT").is_some();
    let (first, count) = if heldout {
        (830001u64, 480u64)
    } else {
        (0, 240)
    };

    for seed in first..first + count {
        let mut rng = seed + 420001;
        let mut draw = || {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);

            (rng >> 32) as f64 / u32::MAX as f64
        };
        let hz = [55., 85., 133., 250.][seed as usize % 4];
        let amplitude = if heldout {
            65. + draw() * 330.
        } else {
            85. + draw() * 290.
        };
        let cadence = 0.55 + draw() * 1.3;
        let duty = 0.42 + draw() * 0.30;
        let phase = draw();
        let asym = if heldout {
            0.55 + draw() * 0.8
        } else {
            0.75 + draw() * 0.5
        };
        let fine_start = if heldout { 6.25 + draw() * 0.45 } else { 7.0 };
        let p = Params {
            pace_model: 1.,
            heading_mode: 1.,
            paired_steering: 1.,
            deadzone: 20.,
            speed_scale: 0.72,
            ..Params::default()
        };
        let mut models = [Model::default(), Model::default()];
        let mut prev = [0.; 2];

        for i in 0..(10. * hz) as usize {
            let t = i as f64 / hz;
            let mut feet = [None, None];
            let mut gl = [false, false];

            for k in 0..2 {
                let f = (t * cadence + phase + k as f64 * 0.5).rem_euclid(1.);
                let m = if (0.5..6.0).contains(&t) && f < duty {
                    amplitude
                        * (std::f64::consts::PI * f / duty).sin()
                        * if k == 1 { asym } else { 1. }
                } else if (fine_start..fine_start + 0.3).contains(&t) && k == 1 {
                    55.
                } else {
                    0.
                };
                let a = (if t >= fine_start {
                    90.
                } else if k == 0 {
                    8.
                } else {
                    -8.
                }) * std::f64::consts::PI
                    / 180.;
                feet[k] = Some((
                    (-m * a.sin() + draw() * 2. - 1.).round() as i16,
                    (m * a.cos() + draw() * 2. - 1.).round() as i16,
                ));
                gl[k] = m > 0.;
            }

            let s = Sample {
                time: start + Duration::from_secs_f64(t),
                q: [1., 0., 0., 0.],
                left: feet[0],
                right: feet[1],
                gl: gl[0],
                gr: gl[1],
                fresh_left: true,
                fresh_right: true,
            };

            for (m, policy) in [base, candidate].into_iter().enumerate() {
                models[m].update_with_direction_response(&s, &p, policy);
                let (x, y) = models[m].stick_for_game(None, &p);
                let mag = x.hypot(y);

                assert!(mag.is_finite() && mag <= 1.);

                if t < 0.5 || (6.25..fine_start).contains(&t) || t > fine_start + 0.55 {
                    assert_eq!(mag, 0., "idle drift seed={seed} t={t}");
                }
                if (2.5..5.9).contains(&t) {
                    let a = &mut results[m];
                    a[0] += mag;
                    a[1] += mag * mag;
                    a[2] += 1.;
                    a[3] += (mag - prev[m]).abs();
                    a[4] += f64::from(mag < 0.005);

                    if s.magnitude() >= 20. {
                        a[5] += f64::from(mag < 0.005);
                    }
                }
                if (fine_start..fine_start + 0.3).contains(&t) {
                    results[m][6] += x;
                    results[m][7] += 1.;
                }

                prev[m] = mag;
            }
        }
    }

    eprintln!("WEAK GAIT heldout={heldout} scenarios={count}");

    for (i, a) in results.iter().enumerate() {
        eprintln!(
            "WEAK GAIT variant={i} mean={:.6} sd={:.6} mean_delta={:.6} dropout={:.6} measured_drop={:.6} fine={:.6}",
            a[0] / a[2],
            (a[1] / a[2] - (a[0] / a[2]).powi(2)).sqrt(),
            a[3] / a[2],
            a[4] / a[2],
            a[5] / a[2],
            a[6] / a[7]
        );
    }
}

#[test]
fn shoe_steering_selection_is_independent_of_previous_stage_holdout() {
    let mut run = synthetic(false, true);
    for r in &mut run.samples {
        for (x, y) in [&mut r.sample.left, &mut r.sample.right]
            .into_iter()
            .flatten()
        {
            *x = *y / 8;
            *y *= 3;
        }
    }
    let base = Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        heading_mode: 1.0,
        deadzone: 20.0,
        ..Params::default()
    };
    validate_capture(&run).unwrap();
    let original = select_shoe_steering(&run.samples, &base).unwrap();
    for r in &mut run.samples {
        if r.stage == BRISK && r.second >= STAGES[BRISK].seconds as f64 / 2.0 {
            r.sample.left = Some((0, 3000));
            r.sample.right = Some((0, 3000));
        }
    }
    validate_capture(&run).unwrap();
    let changed = select_shoe_steering(&run.samples, &base).unwrap();
    assert_eq!(
        original, changed,
        "held-out brisk gait changed training selection"
    );
}

#[test]
fn shoe_steering_preserves_better_existing_correction() {
    let mut run = synthetic(false, true);
    for r in &mut run.samples {
        let angle = if r.second < STAGES[r.stage].seconds as f64 / 2.0 {
            5.0f64
        } else {
            10.0f64
        }
        .to_radians();
        let travel = prompt_direction(r.stage, r.second).to_radians() - angle;
        for (x, y) in [&mut r.sample.left, &mut r.sample.right]
            .into_iter()
            .flatten()
        {
            let magnitude = f64::from(*x).hypot(f64::from(*y)) * 3.0;
            *x = -(magnitude * travel.sin()).round() as i16;
            *y = (magnitude * travel.cos()).round() as i16;
        }
    }
    let base = Params {
        pace_model: 1.0,
        paired_steering: 1.0,
        heading_mode: 1.0,
        deadzone: 20.0,
        ..Params::default()
    };
    let existing = Params {
        left_gait_yaw: -10.0,
        left_gait_yaw_fast: -10.0,
        right_gait_yaw: -10.0,
        right_gait_yaw_fast: -10.0,
        gait_yaw_fade_start: 4.5,
        gait_yaw_fade_end: 5.5,
        ..base.clone()
    };
    let fit = fit_shoe_steering(&run, &base).expect("new fit improves uncorrected steering");
    let candidate = evaluate_shoe_steering(
        &run.samples,
        &base,
        [[fit[0], fit[1]], [fit[2], fit[3]]],
        [fit[4], fit[5]],
    );
    let current = evaluate_shoe_steering(&run.samples, &base, [[-10.0; 2]; 2], [4.5, 5.5]);
    assert!(candidate[1][WALK].angle_rmse > current[1][WALK].angle_rmse + 0.5);
    let error = fit_shoe_steering(&run, &existing).unwrap_err();
    assert!(error.contains("existing correction"), "{error}");
    // A genuinely weaker valid correction may still be replaced. Its values
    // cannot change which candidate was selected on the training half.
    let weaker = Params {
        left_gait_yaw: fit[0] * 0.25,
        left_gait_yaw_fast: fit[1] * 0.25,
        right_gait_yaw: fit[2] * 0.25,
        right_gait_yaw_fast: fit[3] * 0.25,
        gait_yaw_fade_start: fit[4],
        gait_yaw_fade_end: fit[5],
        ..base
    };
    assert_eq!(fit_shoe_steering(&run, &weaker).unwrap(), fit);
}

#[test]
fn personal_shoe_steering_calibration_varied_gaits() {
    // Synthetic body-size groups with overlapping gait and shoe-angle
    // distributions. Fit each simulated person independently, including
    // a different gait realization in the held-out half.
    let start = Instant::now();
    let mut accepted = [0usize; 3];
    let mut rejected = [0usize; 3];

    for seed in 0..180u64 {
        let group = (seed % 3) as usize;
        let mut rng = (seed + 901).wrapping_mul(11400714819323198485);
        let mut random = || {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);

            (rng >> 32) as f64 / u32::MAX as f64
        };
        let amp = [0.65, 0.85, 1.05][group] + random() * 0.45;
        let hz = [60., 85., 133.][(seed / 3 % 3) as usize];
        let base_freq = 0.7 + random() * 0.55;
        let asym = 0.75 + random() * 0.5;
        let biases = [
            [6. + random() * 12., random() * 5.],
            [-6. - random() * 13., -random() * 7.],
        ];
        let phase = random();
        let mut run = Run {
            start,
            preparation: 0,
            samples: Vec::new(),
            rejected_samples: Vec::new(),
            rejected: [Rejected::default(); STAGE_COUNT],
            fault: None,
            version: 2,
            available: [true; STAGE_COUNT],
        };
        let mut elapsed = 0.0;

        for (stage, info) in CAPTURE_ORDER.into_iter().map(|s| (s, &STAGES[s])) {
            for i in 0..(info.seconds as f64 * hz) as usize {
                let t = i as f64 / hz;
                let pace = [
                    0., 650., 1500., 1500., 2350., 3650., 0., 650., 1500., 1500., 1500., 4200.,
                ][stage]
                    * amp;
                let freq =
                    base_freq * [1., 0.8, 1., 1., 1.2, 1.45, 1., 0.8, 1., 1., 1., 1.5][stage];
                let body = if stage == TURN {
                    45.0f64 * (t * 0.7).sin()
                } else {
                    0.
                };
                let yaw = -body.to_radians() / 2.;
                let mut feet = [None, None];
                let mut ground = [false, false];

                for k in 0..2 {
                    let ph = (t * freq + phase + k as f64 * 0.5).rem_euclid(1.);
                    let m = if ph < 0.62 {
                        pace * (std::f64::consts::PI * ph / 0.62).sin()
                            * if k == 1 { asym } else { 1. }
                    } else {
                        0.
                    };
                    let u = ((m.max(200.) / 200.).ln() / 15.0f64.ln()).clamp(0., 1.);
                    let a = (biases[k][0] * (1. - u) + biases[k][1] * u + 6. * (random() - 0.5))
                        .to_radians();
                    feet[k] = Some((
                        (-m * a.sin() + 2. * random() - 1.).round() as i16,
                        (m * a.cos() + 2. * random() - 1.).round() as i16,
                    ));
                    ground[k] = m > 0. || pace == 0.;
                }

                run.samples.push(Recorded {
                    stage,
                    second: t,
                    gait_contact: Some(ground),
                    sample: Sample {
                        time: start + Duration::from_secs_f64(elapsed + t),
                        q: [yaw.cos(), 0., yaw.sin(), 0.],
                        left: feet[0],
                        right: feet[1],
                        gl: ground[0],
                        gr: ground[1],
                        fresh_left: true,
                        fresh_right: true,
                    },
                });
            }

            elapsed += info.seconds as f64;
        }

        let base = Params {
            pace_model: 1.,
            paired_steering: 1.,
            heading_mode: 1.,
            deadzone: 20.,
            accuracy: 0.34,
            speed_scale: 0.72,
            speed_headroom: 1.2,
            turn_slowdown: 0.25,
            ..Params::default()
        };
        let values = match fit_shoe_steering(&run, &base) {
            Ok(v) => v,
            Err(_) => {
                rejected[group] += 1;

                continue;
            }
        };
        accepted[group] += 1;
        let mut candidate = base.clone();

        for (key, value) in SHOE_STEERING_KEYS.into_iter().zip(values) {
            candidate.set(key, value);
        }
        // Direct deliberate 90/180 degree inputs, after quiet, are outside
        // the calibrated forward-gait domain. Check both actual outputs.
        for angle in [90.0f64, -90., 180.] {
            let mut a = Model::default();
            let mut b = Model::default();

            for i in 0..250 {
                let t = i as f64 / 100.;
                let m: f64 = if (0.4..1.8).contains(&t) {
                    if i % 2 == 0 { 1100. } else { 900. }
                } else {
                    0.
                };
                let shoe = Some((
                    (-m * angle.to_radians().sin()).round() as i16,
                    (m * angle.to_radians().cos()).round() as i16,
                ));
                let sample = Sample {
                    time: start + Duration::from_secs_f64(t),
                    q: [1., 0., 0., 0.],
                    left: shoe,
                    right: shoe,
                    gl: true,
                    gr: true,
                    fresh_left: t < 2.3,
                    fresh_right: t < 2.3,
                };
                a.update_at(&sample, &base);
                b.update_at(&sample, &candidate);

                assert_eq!(
                    a.stick_for_game(None, &base),
                    b.stick_for_game(None, &candidate)
                );
            }
        }
    }

    eprintln!(
        "SYNTHETIC SHOE FIT 180 independent profiles accepted={accepted:?} rejected={rejected:?}"
    );

    assert!(
        accepted.iter().all(|&n| n > 0),
        "no useful validated calibration in one size group"
    );
}

#[test]
#[ignore = "explicit saved calibration and local profile required"]
fn fit_current_skyrim_shoe_profile() {
    let path = std::env::var_os("KATWALK_REPLAY_CAPTURE").unwrap();
    let (run, _) = load_saved(Path::new(&path)).unwrap();
    let store = Store::load_checked().unwrap();
    let base = store.effective(Some("611670"));
    let fit = fit_shoe_steering(&run, &base).unwrap();
    let values: std::collections::BTreeMap<_, _> =
        SHOE_STEERING_KEYS.into_iter().zip(fit).collect();
    eprintln!(
        "SHOE FIT JSON {}",
        serde_json::json!({"base":base,"fit":values})
    );
}

#[test]
#[ignore = "explicit real calibration required"]
fn compare_calibrated_shoe_yaw() {
    let path = std::env::var_os("KATWALK_REPLAY_CAPTURE").unwrap();
    let (run, _) = load_saved(Path::new(&path)).unwrap();
    let base = Params {
        pace_model: 1.,
        heading_mode: 1.,
        paired_steering: 1.,
        turn_slowdown: 0.25,
        deadzone: 20.,
        accuracy: 0.34,
        speed_scale: 0.72,
        speed_headroom: 1.2,
        ..Params::default()
    };
    let fit = fit_shoe_steering(&run, &base).unwrap();
    eprintln!("SHOE ACCEPTED {fit:?}");

    if let Some(path) = std::env::var_os("KATWALK_LIVE_CAPTURE") {
        use std::io::{BufRead, BufReader};
        let file = BufReader::new(std::fs::File::open(path).unwrap());
        let mut p = base.clone();

        for (key, value) in SHOE_STEERING_KEYS.into_iter().zip(fit) {
            p.set(key, value);
        }

        let mut models = [Model::default(), Model::default()];
        let start = Instant::now();
        let mut origin = None;
        let mut last = None;
        let mut n = 0usize;
        let mut active = 0usize;
        let mut angular_delta_sq = 0.0;
        let mut max_angle = 0.0f64;
        let mut clip = [0usize; 2];
        let mut dropped = [0usize; 2];
        let mut pace = [0.0; 2];

        for line in file.lines() {
            let r: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            let s = &r["state"];

            if s["game_appid"].as_str() != Some("611670") {
                continue;
            }

            let stamp = r["state_mtime_ns"].as_u64().unwrap();

            if last == Some(stamp) {
                continue;
            }

            last = Some(stamp);
            let t = r["t"].as_f64().unwrap();
            let zero = *origin.get_or_insert(t);
            let t = t - zero;
            let q = -s["heading"].as_f64().unwrap().to_radians() / 2.;
            let shoe = |k: &str| {
                let v = s[k].as_array().unwrap();

                Some((v[0].as_i64().unwrap() as i16, v[1].as_i64().unwrap() as i16))
            };
            let sample = Sample {
                time: start + Duration::from_secs_f64(t),
                q: [q.cos(), 0., q.sin(), 0.],
                left: shoe("footL"),
                right: shoe("footR"),
                gl: s["groundedL"].as_bool().unwrap(),
                gr: s["groundedR"].as_bool().unwrap(),
                fresh_left: s["left_ready"].as_bool().unwrap(),
                fresh_right: s["right_ready"].as_bool().unwrap(),
            };
            let mut values = [(0., 0.); 2];

            for (i, params) in [&base, &p].into_iter().enumerate() {
                models[i].update_at(&sample, params);
                let (x, y) = models[i].stick_for_game(None, params);
                let m = x.hypot(y);

                assert!(m.is_finite() && m <= 1.000001);

                values[i] = (x, y);
                pace[i] += m;
                clip[i] += usize::from(m >= 0.999);

                if sample.magnitude() >= 20. {
                    dropped[i] += usize::from(m < 0.005);
                }
            }

            n += 1;
            if values[0].0.hypot(values[0].1) > 0.05 && values[1].0.hypot(values[1].1) > 0.05 {
                let err = wrap(
                    values[1].0.atan2(values[1].1).to_degrees()
                        - values[0].0.atan2(values[0].1).to_degrees(),
                );
                angular_delta_sq += err * err;
                max_angle = max_angle.max(err.abs());
                active += 1;
            }
        }

        eprintln!(
            "SHOE LIVE frames={n} mean_pace={:?} clip={clip:?} measured_drops={dropped:?} command_change_rmse={:.3} max={max_angle:.3}",
            pace.map(|v| v / n.max(1) as f64),
            (angular_delta_sq / active.max(1) as f64).sqrt()
        );

        // An unlabeled game recording cannot prove directional accuracy.
        // Use it only to prevent accidental pace/dropout regressions.
        assert!((pace[1] - pace[0]).abs() / (n.max(1) as f64) < 0.005);
        assert!(dropped[1] <= dropped[0] + n / 1000 + 1);
    }
}

// Offline research harness. All targets below are relative joystick
// travel; no claim of measured human metres/second. Train on the first
// half of the explicitly prompted calibration, validate on the second.
#[test]
#[ignore = "explicit calibration capture path required"]
fn simulate_pace_candidates() {
    let path = std::env::var_os("KATWALK_REPLAY_CAPTURE").expect("set capture");
    let (run, _) = load_saved(Path::new(&path)).unwrap();
    let baseline = Params {
        pace_model: 1.0,
        deadzone: 20.0,
        accuracy: 0.34,
        speed_scale: 0.72,
        accel_up: 0.15,
        accel_down: 0.30,
        ..Params::default()
    };
    let shape =
        |raw: f64, knee: f64| crate::runtime::movement::pace_to_stick(raw * 5.0, 2.0 - knee);
    let eval = |p: &Params, knee: f64| {
        let mut m = Model::default();
        let mut sum = [[0.; STAGE_COUNT]; 2];
        let mut sq = [[0.; STAGE_COUNT]; 2];
        let mut n = [[0usize; STAGE_COUNT]; 2];
        let mut sat = [0usize; 2];
        let mut total = [0usize; 2];
        let mut stop = 0.;
        let last_motion = run
            .samples
            .iter()
            .filter(|r| r.stage == STOP && r.sample.magnitude() > 20.)
            .map(|r| r.second)
            .next_back()
            .unwrap_or(0.);

        for r in &run.samples {
            m.update_at(&r.sample, p);
            let v = shape(m.out_speed / 5., knee);

            if r.stage == STOP && r.second >= last_motion && v > 0.025 {
                stop = r.second - last_motion;
            }
            if r.second < 1. {
                continue;
            }

            let half = usize::from(r.second >= STAGES[r.stage].seconds as f64 / 2.);
            sum[half][r.stage] += v;
            sq[half][r.stage] += v * v;
            n[half][r.stage] += 1;
            if (1..=5).contains(&r.stage) {
                sat[half] += usize::from(v >= 0.999);
                total[half] += 1;
            }
        }

        let mean: [[f64; STAGE_COUNT]; 2] =
            std::array::from_fn(|h| std::array::from_fn(|i| sum[h][i] / n[h][i].max(1) as f64));
        let sd: [[f64; STAGE_COUNT]; 2] = std::array::from_fn(|h| {
            std::array::from_fn(|i| {
                (sq[h][i] / n[h][i].max(1) as f64 - mean[h][i].powi(2))
                    .max(0.)
                    .sqrt()
            })
        });
        let score: [f64; 2] = std::array::from_fn(|h| {
            let e = (1..6)
                .map(|i| (mean[h][i] - STAGES[i].target).powi(2) + 0.18 * sd[h][i].powi(2))
                .sum::<f64>();

            e + 4. * mean[h][0].powi(2) + 0.4 * (sat[h] as f64 / total[h].max(1) as f64).powi(2)
        });

        (score, mean, sd, sat, stop)
    };
    let mut ranked = Vec::new();

    for dz in [10., 20., 30.] {
        for acc in [0.15, 0.34, 0.55, 0.75, 0.95] {
            for (up, down) in [(0.15, 0.3), (0.25, 0.45), (0.35, 0.6), (0.5, 0.75)] {
                for gain in [0.55, 0.65, 0.72, 0.8, 0.9, 1.0] {
                    for knee in [0.65, 0.75, 0.85, 1.0] {
                        let p = Params {
                            deadzone: dz,
                            accuracy: acc,
                            accel_up: up,
                            accel_down: down,
                            speed_scale: gain,
                            ..baseline.clone()
                        };
                        let e = eval(&p, knee);

                        if e.4 <= 0.35
                            && e.1[0][0] == 0.
                            && e.1[0][1] < e.1[0][2]
                            && e.1[0][2] < e.1[0][4]
                            && e.1[0][4] < e.1[0][5]
                        {
                            ranked.push((e.0[0], p, knee, e));
                        }
                    }
                }
            }
        }
    }

    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
    eprintln!("PACE BASELINE {:?}", eval(&baseline, 1.0));
    eprintln!("PACE BASELINE HEADROOM 1.2 {:?}", eval(&baseline, 0.8));
    eprintln!("PACE candidates tested=1440 eligible={}", ranked.len());

    for (score, p, knee, e) in ranked.iter().take(10) {
        eprintln!(
            "PACE train={score:.5} dz={} accuracy={} up={} down={} gain={} knee={knee} metrics={e:?}",
            p.deadzone, p.accuracy, p.accel_up, p.accel_down, p.speed_scale
        );
    }

    assert!(!ranked.is_empty());
}

#[test]
fn phase_boundaries() {
    assert_eq!(phase_at(Duration::from_secs(14), 15), (Phase::Prepare, 1.0));
    assert_eq!(
        phase_at(Duration::from_secs(15), 15),
        (Phase::Measure(0), 6.0)
    );
    assert_eq!(
        phase_at(Duration::from_secs(21), 15),
        (Phase::Measure(1), 10.0)
    );
    assert_eq!(
        phase_at(Duration::from_secs(15 + duration()), 15),
        (Phase::Done, 0.0)
    );
}

fn synthetic(same_pace: bool, rotate: bool) -> Run {
    let start = Instant::now();
    let mut t = 0.0;
    let mut samples = Vec::new();

    for i in CAPTURE_ORDER {
        let s = &STAGES[i];
        for n in 0..s.seconds * 50 {
            let sec = n as f64 / 50.0;
            let y = match i {
                STILL | STOP => 0,
                FINE | SHUFFLE => 75,
                WALK | TURN | DIAGONAL | CIRCLE | REVERSE => 200,
                BRISK => 325,
                RUN => {
                    if same_pace {
                        325
                    } else {
                        450
                    }
                }
                SPRINT => {
                    if same_pace {
                        325
                    } else {
                        540
                    }
                }
                _ => 200,
            };
            let ang = if i == TURN && rotate {
                (sec * 1.2).sin() * 0.55
            } else {
                0.0
            };
            // rotate about the mounted sensor's remapped vertical axis.
            let q = [(ang / 2.0).cos(), 0.0, (ang / 2.0).sin(), 0.0];
            samples.push(Recorded {
                stage: i,
                second: sec,
                gait_contact: Some([true, true]),
                sample: Sample {
                    time: start + Duration::from_secs_f64(15.0 + t + sec),
                    q,
                    left: Some((0, y)),
                    right: Some((0, y)),
                    gl: true,
                    gr: true,
                    fresh_left: true,
                    fresh_right: true,
                },
            });
        }

        t += s.seconds as f64;
    }

    Run {
        start,
        preparation: 15,
        samples,
        rejected_samples: Vec::new(),
        rejected: [Rejected::default(); STAGE_COUNT],
        fault: None,
        version: 2,
        available: [true; STAGE_COUNT],
    }
}

#[test]
fn good_capture_fits_relative_paces() {
    let fit = fit(&synthetic(false, true), &Params::default()).unwrap();

    assert_eq!(fit.params.deadzone, Params::default().deadzone);
    assert!(fit.levels[1] < fit.levels[2] && fit.levels[4] < fit.levels[5]);
    assert!(fit.params.sprint_threshold > fit.levels[4] as f32 * 5.0);
}

#[test]
fn rejects_missing_and_overlap() {
    let mut run = synthetic(false, true);
    run.samples.retain(|r| r.stage != WALK);

    assert!(fit(&run, &Params::default()).is_err());
    assert!(fit(&synthetic(true, true), &Params::default()).is_err());
    assert!(fit(&synthetic(false, false), &Params::default()).is_err());
}

#[test]
fn applying_calibration_preserves_other_profiles_and_game_overrides() {
    let mut original = Store::default();
    original.profiles.insert("other".into(), Params::default());
    original.set_value(None, "walking_vibration", 3.0);
    original.set_value(Some("game-a"), "walking_vibration", 5.0);
    original.set_value(Some("game-a"), "lateral_sens", 1.7);
    original.set_value(Some("game-b"), "speed_multiplier", 0.7);
    let p = fit(&synthetic(false, true), &original.effective(Some("game-a")))
        .unwrap()
        .params;
    let next = calibrated_store(&original, Some("game-a"), &p);

    assert_eq!(next.profiles, original.profiles);
    assert_eq!(
        next.game_overrides["game-b"],
        original.game_overrides["game-b"]
    );
    assert_eq!(next.effective(Some("game-a")).lateral_sens, 1.7);
    assert_eq!(next.effective(Some("game-a")).walking_vibration, 5.0);
    assert_eq!(next.effective(Some("game-a")).speed_scale, p.speed_scale);

    let shared = calibrated_store(&original, None, &p);

    assert_eq!(shared.game_overrides, original.game_overrides);
    assert_eq!(shared.defaults().walking_vibration, 3.0);
    assert_eq!(shared.profiles["other"], original.profiles["other"]);
    assert_eq!(
        shared.defaults().forward_sens,
        original.defaults().forward_sens
    );
}

#[test]
#[ignore = "explicit local capture path required"]
fn replay_walking_haptics_on_recorded_sensor_data() {
    use crate::haptics::WalkingHaptics;
    let path = std::env::var_os("KATWALK_HAPTICS_CAPTURE").expect("set KATWALK_HAPTICS_CAPTURE");
    let (run, base) = load_saved(std::path::Path::new(&path)).unwrap();

    assert!(run.fault.is_none());
    assert!(
        run.rejected
            .iter()
            .all(|r| r.direction + r.left + r.right == 0)
    );

    let mut out = Vec::new();
    let mut h = WalkingHaptics::new("2F37", &mut out, run.start);
    let mut counts = [0usize; STAGE_COUNT];
    let mut last_start = None;
    let mut last_off = None;
    let mut last_motion = None;

    for r in &run.samples {
        let old = out.len();
        h.observe(&mut out, &r.sample, 5, base.deadzone, false);

        if r.sample.magnitude() >= f64::from(base.deadzone).max(5.0) {
            last_motion = Some(r.sample.time);
        }
        for report in out[old..].as_chunks::<33>().0 {
            if report[6..11] == [0xa1, 0, 2, 3, 0x41] {
                counts[r.stage] += 1;

                assert!(r.sample.magnitude() >= f64::from(base.deadzone) * 0.5);

                if let Some(previous) = last_start {
                    assert!(r.sample.time.duration_since(previous) >= Duration::from_millis(250));
                }

                last_start = Some(r.sample.time);
            } else if report[6..11] == [0xa1, 0, 2, 0, 0] {
                last_off = Some(r.sample.time);
            }
        }
    }
    for (stage, count) in STAGES.iter().zip(counts) {
        println!("{}: {} vibration pulses", stage.name, count);
    }

    assert_eq!(counts[0], 0);
    assert!(counts[1..6].iter().all(|n| *n > 0));
    assert_eq!(h.active_level(), 0);

    let delay = last_off
        .unwrap()
        .saturating_duration_since(last_motion.unwrap());
    println!(
        "Last motor-off relative to final recorded motion: {:.3}s (0 means at/before last motion)",
        delay.as_secs_f64()
    );

    assert!(delay <= Duration::from_millis(300));

    let mut muted_out = Vec::new();
    let mut muted = WalkingHaptics::new("2F37", &mut muted_out, run.start);

    for r in &run.samples {
        muted.observe(&mut muted_out, &r.sample, 5, base.deadzone, true);
    }

    // Initial motor-off report is the only write while calibrating.
    assert_eq!(muted_out.len(), 33);
}

#[test]
fn real_stick_uses_directional_gain_and_adjusted_angle() {
    let mut model = Model::default();
    let mut params = Params {
        deadzone: 0.0,
        speed_scale: 2.0,
        ..Params::default()
    };
    let start = Instant::now();
    let mut s = Sample {
        time: start,
        q: [1., 0., 0., 0.],
        left: Some((-150, 150)),
        right: None,
        gl: true,
        gr: false,
        fresh_left: true,
        fresh_right: true,
    };

    for n in 0..200 {
        s.time = start + Duration::from_millis(n * 20);
        model.update_at(&s, &params);
    }

    let (x, y) = model.stick(0.0);
    params.lateral_sens = 2.0;
    for n in 200..400 {
        s.time = start + Duration::from_millis(n * 20);
        model.update_at(&s, &params);
    }

    let (x2, y2) = model.stick(0.0);

    assert!((x2 - 2.0 * x).abs() < 1e-6);
    assert!((y2 - y).abs() < 1e-6);
    assert!((x2.hypot(y2) - model.out_speed / 5.0).abs() < 1e-6);
}

#[test]
fn refined_filter_rate_independent_and_releases_on_stop() {
    fn simulate(hz: u64) -> (f64, f64, f64, bool) {
        let params = Params {
            pace_model: 1.0,
            deadzone: 15.0,
            accel_up: 0.30,
            accel_down: 0.45,
            speed_scale: 0.8,
            sprint_threshold: 3.5,
            ..Params::default()
        };
        let mut model = Model::default();
        let start = Instant::now();
        let mut avg = [0.0; 2];
        let mut counts = [0; 2];
        let mut sprint = false;

        for n in 0..(hz * 9) {
            let t = n as f64 / hz as f64;
            let (v, period) = if t < 4.0 {
                (1500.0, 0.50)
            } else if t < 8.0 {
                (3400.0, 0.40)
            } else {
                (0.0, 0.4)
            };
            let phase = t.rem_euclid(period) / period;
            let y = (v * (std::f64::consts::PI * phase).sin().powi(3)) as i16;
            let sample = Sample {
                time: start + Duration::from_secs_f64(t),
                q: [1., 0., 0., 0.],
                left: Some((0, y)),
                right: Some((0, 0)),
                gl: true,
                gr: false,
                fresh_left: true,
                fresh_right: true,
            };
            model.update_at(&sample, &params);

            if (2.0..4.0).contains(&t) {
                avg[0] += model.out_speed;
                counts[0] += 1;
            }
            if (6.0..8.0).contains(&t) {
                avg[1] += model.out_speed;
                counts[1] += 1;
                sprint |= model.sprinting;
            }
        }

        (
            avg[0] / counts[0] as f64,
            avg[1] / counts[1] as f64,
            model.out_speed,
            sprint,
        )
    }
    let a = simulate(50);
    let b = simulate(88);
    let c = simulate(120);

    assert!(a.1 > a.0 * 1.4 && a.3, "50 Hz simulation: {a:?}");

    for v in [a, b, c] {
        assert!(
            (v.0 - a.0).abs() < 0.15 && (v.1 - a.1).abs() < 0.15,
            "rate comparison: {a:?} vs {v:?}"
        );
        assert_eq!(v.2, 0.0);
    }
}

#[test]
fn delayed_stop_is_not_misclassified_but_no_stop_fails() {
    let mut run = synthetic(false, true);

    for r in &mut run.samples {
        if r.stage == STOP && r.second < 2.45 {
            r.sample.left = Some((0, 450));
            r.sample.right = Some((0, 450));
        }
    }

    let fit_result = fit(&run, &Params::default()).unwrap();

    assert!(fit_result.stop_response_seconds <= 0.5);

    for r in &mut run.samples {
        if r.stage == STOP {
            r.sample.left = Some((0, 450));
            r.sample.right = Some((0, 450));
        }
    }

    assert!(fit(&run, &Params::default()).is_err());
}

#[test]
fn final_stop_requires_observed_stillness_not_unrecorded_stage_tail() {
    let mut run = synthetic(false, true);
    let p = Params::default();

    for r in &mut run.samples {
        if r.stage == STOP && r.second <= 4.3 {
            r.sample.left = Some((0, 450));
            r.sample.right = Some((0, 450));
        }
    }
    // Full capture observes more than 1.5 seconds of stillness.
    assert!(validate_capture(&run).is_ok());
    assert!(stop_response(&run.samples, &p, 5.0).is_ok());

    // The last 0.5 s is missing, within the general capture edge tolerance.
    // It cannot be counted as measured stillness after the last motion.
    run.samples.retain(|r| r.stage != STOP || r.second <= 5.5);
    assert!(validate_capture(&run).is_ok());
    assert!(stop_response(&run.samples, &p, 5.0).is_err());
}

#[test]
fn recording_round_trip_preserves_values_and_fit() {
    let mut run = synthetic(false, true);
    let mut rejected = run.samples[0];
    rejected.sample.fresh_left = false;
    run.rejected_samples.push(rejected);
    run.rejected[0].left = 1;
    let base = Params::default();
    let expected = fit(&run, &base).unwrap();
    let bytes = serde_json::to_vec(&run.snapshot(&base)).unwrap();
    let saved: SavedRun = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(saved.samples.len(), run.samples.len());
    assert_eq!(saved.rejected_samples.len(), 1);
    assert!(!saved.rejected_samples[0].fresh_left);
    assert_eq!(saved.stages[3], STAGES[CAPTURE_ORDER[3]].name);

    let (restored, restored_base) = saved.into_run().unwrap();
    let actual = fit(&restored, &restored_base).unwrap();

    assert_eq!(actual.params, expected.params);

    for (a, b) in actual.levels.iter().zip(expected.levels.iter()) {
        assert!((a - b).abs() < 1e-9);
    }
}

#[test]
fn capture_mutes_and_rejects_invalid() {
    let mut capture = Capture::default();
    let mut sample = synthetic(false, true).samples[0].sample;

    assert!(!capture.observe(sample, [true, false]));

    capture.begin(0);
    sample.time = Instant::now();
    sample.fresh_left = false;

    assert!(capture.observe(sample, [true, false]));
    assert!(capture.run.as_ref().unwrap().samples.is_empty());
    assert_eq!(capture.run.as_ref().unwrap().rejected_samples.len(), 1);
    assert_eq!(capture.run.as_ref().unwrap().rejected[0].left, 1);

    capture.invalidate("channel changed");

    assert_eq!(
        fit(capture.run.as_ref().unwrap(), &Params::default()).unwrap_err(),
        "channel changed"
    );
}

#[test]
fn capture_rejects_inconsistent_prompt_labels_and_sample_clock() {
    let base = Params::default();
    let run = synthetic(false, true);
    assert!(validate_capture(&run).is_ok());
    assert!(run.snapshot(&base).into_run().is_ok());

    let index = run
        .samples
        .iter()
        .position(|r| r.stage == WALK && r.second == 2.0)
        .unwrap();

    // Change only the label, moving a training observation to the held half.
    let mut mislabeled = synthetic(false, true);
    mislabeled.samples[index].second = 7.0;
    assert!(mislabeled.snapshot(&base).into_run().is_err());
    assert!(validate_capture(&mislabeled).is_err());

    // A different prompted stage at the same local time is also invalid.
    let mut wrong_stage = synthetic(false, true);
    wrong_stage.samples[index].stage = BRISK;
    assert!(wrong_stage.snapshot(&base).into_run().is_err());
    assert!(validate_capture(&wrong_stage).is_err());

    // Repeated or backward timestamps must not inflate sample coverage or
    // create a zero/negative elapsed interval for model replay.
    let mut duplicate = synthetic(false, true);
    let previous = duplicate.samples[index - 1];
    duplicate.samples[index] = previous;
    assert!(duplicate.snapshot(&base).into_run().is_err());
    assert!(validate_capture(&duplicate).is_err());

    let mut backwards = synthetic(false, true);
    backwards.samples.swap(index - 1, index);
    assert!(backwards.snapshot(&base).into_run().is_err());
    assert!(validate_capture(&backwards).is_err());
}

#[test]
fn recorded_contacts_follow_live_model_and_survive_serialization() {
    let mut run = synthetic(false, true);
    let r = &mut run.samples[0];
    r.sample.gl = false;
    r.sample.gr = true;
    r.gait_contact = Some([true, false]);
    let legacy = Params::default();
    let gait = Params {
        pace_model: 1.0,
        ..legacy.clone()
    };
    assert_eq!(
        (r.sample_for(&legacy).gl, r.sample_for(&legacy).gr),
        (false, true)
    );
    assert_eq!(
        (r.sample_for(&gait).gl, r.sample_for(&gait).gr),
        (true, false)
    );
    let (restored, _) = run.snapshot(&legacy).into_run().unwrap();
    let r = &restored.samples[0];
    assert_eq!(r.gait_contact, Some([true, false]));
    assert_eq!(
        (r.sample_for(&gait).gl, r.sample_for(&gait).gr),
        (true, false)
    );
}

#[test]
fn selected_candidate_meets_training_sprint_duty() {
    let run = synthetic(false, true);
    let (candidate, _) = select_pace_candidate(&run.samples, &Params::default(), [5.0, 20.0]);
    let candidate = candidate.expect("separable synthetic gait");
    let (walk, run) = sprint_duty(&candidate.replay, false);
    assert!(walk <= MAX_WALK_SPRINT_DUTY && run >= MIN_RUN_SPRINT_DUTY);
}

#[test]
fn held_out_samples_do_not_change_fitted_parameters() {
    let base = Params::default();
    let original = synthetic(false, true);
    let fitted = fit(&original, &base).expect("synthetic capture fits");

    // Scale every held-out shoe vector by 1.05. The training half is untouched
    // and the held-out gates still pass, so the selected parameters must not
    // change at all.
    let mut changed = synthetic(false, true);
    for r in &mut changed.samples {
        if r.second >= STAGES[r.stage].seconds as f64 / 2.0 {
            for (x, y) in [&mut r.sample.left, &mut r.sample.right]
                .into_iter()
                .flatten()
            {
                *x = (f64::from(*x) * 1.05).round() as i16;
                *y = (f64::from(*y) * 1.05).round() as i16;
            }
        }
    }
    let refitted = fit(&changed, &base).expect("perturbed held-out capture fits");
    assert_eq!(fitted.params, refitted.params);
}

#[test]
fn learned_training_reconstruction_excludes_every_held_sample() {
    let mut changed = synthetic(false, true);
    let original = combined::training_traces(&changed.samples);
    for r in &mut changed.samples {
        if r.second >= STAGES[r.stage].seconds as f64 / 2.0 {
            r.sample.left = Some((i16::MAX, i16::MIN));
            r.sample.right = None;
            r.sample.gl = false;
            r.sample.gr = false;
            r.gait_contact = Some([false, false]);
        }
    }
    let after = combined::training_traces(&changed.samples);
    // Eight gait/load stresses plus uniform -6% and +6% shoe gain stresses.
    assert_eq!(original.len(), 10);
    // The stall training trace includes a receiver stall long enough to age the
    // rolling pace window, so sensor-loss robustness is exercised during fit.
    let stall_trace = &original[6];
    let max_gap = stall_trace
        .windows(2)
        .map(|pair| {
            pair[1]
                .sample
                .time
                .saturating_duration_since(pair[0].sample.time)
                .as_secs_f64()
        })
        .fold(0.0_f64, f64::max);
    assert!(max_gap > 0.15, "stall trace max gap {max_gap:.3}");
    for (a, b) in original.iter().zip(&after) {
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            assert_eq!(x.stage, y.stage);
            assert_eq!(x.second, y.second);
            assert_eq!(x.sample.left, y.sample.left);
            assert_eq!(x.sample.right, y.sample.right);
            assert_eq!(x.gait_contact, y.gait_contact);
            assert_eq!(x.sample.q, y.sample.q);
            assert_eq!(
                x.sample.time.duration_since(a[0].sample.time),
                y.sample.time.duration_since(b[0].sample.time)
            );
        }
    }
}

#[test]
fn learned_writeback_is_atomic_and_preserves_manual_preferences() {
    let mut baseline = Store::default();
    baseline.set_value(None, "speed_headroom", 1.2);
    baseline.set_value(None, "turn_slowdown", 0.25);
    baseline.set_value(Some("game-a"), "walking_vibration", 5.0);
    baseline.set_value(Some("game-b"), "speed_multiplier", 0.75);
    let base = baseline.effective(Some("game-a"));
    let params = Params {
        pace_model: 1.0,
        pace_cadence_weight: 0.75,
        pace_cadence_gate: 1.0,
        pace_cadence_floor: 2.0,
        sprint_reference_scale: 0.7,
        sprint_classifier_enabled: 1.0,
        sprint_classifier_floor: 1.0,
        sprint_classifier_cut: -0.2,
        sprint_speed_mid: 3.5,
        sprint_speed_scale: 1.0,
        sprint_speed_weight: 1.0,
        sprint_cadence_mid: 2.5,
        sprint_cadence_scale: 0.5,
        sprint_cadence_weight: 1.0,
        ..base.clone()
    };
    assert!(params.valid_calibration_model());
    assert_eq!(effective_candidate(&base, &params).unwrap(), params);
    let applied = calibrated_store(&baseline, Some("game-a"), &params);
    assert_eq!(applied.effective(Some("game-a")), params);
    assert_eq!(applied.profiles, baseline.profiles);
    assert_eq!(
        applied.effective(Some("game-b")),
        baseline.effective(Some("game-b"))
    );
    assert_eq!(params.speed_headroom, 1.2);
    assert_eq!(params.turn_slowdown, 0.25);
    let cleared = combined::without_learned(&params);
    let next = calibrated_store(&applied, Some("game-a"), &cleared);
    assert_eq!(next.effective(Some("game-a")), cleared);
    assert_eq!(cleared.pace_cadence_weight, 0.0);
    assert_eq!(cleared.sprint_classifier_enabled, 0.0);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn saved_capture_parser_validates_or_rejects_arbitrary_bytes(
        bytes in prop::collection::vec(any::<u8>(), 0..512),
    ) {
        let checked = |raw: &[u8]| {
            if let Ok(saved) = serde_json::from_slice::<SavedRun>(raw)
                && let Ok((run, base)) = saved.into_run()
            {
                prop_assert!(base.valid_calibration_model());
                prop_assert!(run.samples.windows(2).all(|w| w[1].sample.time > w[0].sample.time));
                prop_assert!(run.samples.iter().all(|r| r.sample.valid()));
                prop_assert!(run.rejected_samples.is_empty());
            }
            Ok(())
        };
        checked(&bytes)?;
        let valid = synthetic(false, true);
        let mut snapshot =
            serde_json::to_vec(&valid.snapshot(&Params::default())).map_err(|e| {
                TestCaseError::fail(e.to_string())
            })?;
        if !snapshot.is_empty() {
            let index = bytes.first().copied().unwrap_or(0) as usize % snapshot.len();
            snapshot[index] = bytes.get(1).copied().unwrap_or(0);
            checked(&snapshot)?;
        }
    }
}

#[test]
fn saved_capture_rejects_invalid_base_and_symlink() {
    let mut run = synthetic(false, true);
    let base = Params {
        pace_cadence_gate: 0.0,
        ..Params::default()
    };
    let saved = run.snapshot(&base);
    assert!(saved.into_run().is_err());

    let dir = std::env::temp_dir().join(format!(
        "katwalk-calibration-symlink-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("capture.json");
    let target = dir.join("real.json");
    let valid = serde_json::to_vec(&run.snapshot(&Params::default())).unwrap();
    std::fs::write(&target, &valid).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(load_saved(&path).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
    run.mark_cancelled();
}

#[test]
fn calibration_can_recover_fine_slides_hidden_by_a_large_manual_deadzone() {
    // A high game-specific floor rejects the 75-count fine/shuffle prompts
    // even when the sensors report zero noise throughout stillness.
    let base = Params {
        deadzone: 90.,
        accuracy: 0.4,
        accel_up: 0.45,
        accel_down: 0.7,
        ..Params::default()
    };
    let run = synthetic(false, true);
    let result = fit(&run, &base).unwrap();
    assert!(result.params.deadzone < 75.);
    assert!(result.levels[FINE] >= 0.03 && result.levels[SHUFFLE] >= 0.03);
    assert_eq!(result.params.accuracy, base.accuracy);
    assert_eq!(result.params.accel_up, base.accel_up);
    assert_eq!(result.params.accel_down, base.accel_down);
    assert!(result.stop_response_seconds <= MAX_STOP_RESPONSE_SECONDS);
}

#[test]
fn backward_prompt_does_not_penalize_correct_reverse_travel() {
    let mut run = synthetic(false, false);
    run.samples
        .retain(|r| r.stage == REVERSE && (1.0..2.9).contains(&r.second));
    for r in &mut run.samples {
        r.sample.left = Some((0, -200));
        r.sample.right = Some((0, -200));
    }
    let p = Params {
        pace_model: 1.,
        heading_mode: 1.,
        ..Params::default()
    };
    let m = evaluate_shoe_steering(&run.samples, &p, [[0.; 2]; 2], [0.; 2])[0][REVERSE];
    assert!(m.speed > 0.05 && m.angle_rmse < 1e-6 && m.lateral < 1e-6);
}

#[test]
fn sprint_envelope_uses_live_decision_speed_on_alternating_slides() {
    let mut run = synthetic(false, true);
    let params = Params {
        pace_model: 1.,
        ..Params::default()
    };
    for r in &mut run.samples {
        if r.stage == BRISK && r.second % 0.4 < 0.2 {
            r.sample.left = Some((0, 900));
        }
    }
    let replayed = replay(&run.samples, &params);
    let mut model = Model::default();
    let mut distinct = false;
    let mut measured = Vec::new();
    for row in &run.samples {
        model.update_at(&row.sample_for(&params), &params);
        if row.stage == BRISK
            && (pace_warmup(&run.samples)[BRISK]..STAGES[BRISK].seconds as f64 / 2.)
                .contains(&row.second)
        {
            let speed = model.manual_sprint_speed();
            distinct |= (model.out_speed - speed).abs() > 0.01;
            measured.push(speed);
        }
    }
    assert!(distinct);
    assert_eq!(replayed.train[BRISK].speed, measured);
}

#[test]
fn cue_reaction_time_does_not_bias_pace_loss() {
    let mut run = synthetic(false, true);
    let p = Params::default();
    let immediate = replay(&run.samples, &p);
    for r in &mut run.samples {
        if r.stage == STOP && r.second < 2.0 {
            r.sample.left = Some((0, 450));
            r.sample.right = Some((0, 450));
        }
    }
    let delayed = replay(&run.samples, &p);
    assert_ne!(immediate.train[STOP].stick, delayed.train[STOP].stick);
    assert_eq!(loss(&immediate), loss(&delayed));
    assert!(stop_response(&run.samples, &p, 5.).unwrap() <= MAX_STOP_RESPONSE_SECONDS);
}

#[test]
fn direction_report_lists_each_failed_stage() {
    let mut run = synthetic(false, true);
    for row in &mut run.samples {
        if matches!(row.stage, TURN | CIRCLE) {
            row.sample.left = Some((300, 200));
            row.sample.right = Some((300, 200));
        }
    }
    let reason = forward_direction_check(&run.samples, &Params::default()).unwrap_err();
    for stage in [TURN, CIRCLE] {
        assert!(reason.contains(STAGES[stage].name), "{reason}");
    }
}

#[test]
fn guided_run_keeps_transition_samples_and_full_measurement_windows() {
    let source = synthetic(false, true);
    let mut capture = Capture::default();
    capture.begin(0);
    let start = capture.run.as_ref().unwrap().start;
    let mut ms = 0;
    for stage in CAPTURE_ORDER {
        let rows: Vec<_> = source.samples.iter().filter(|r| r.stage == stage).collect();
        for tick in 0..guided_stage_seconds(stage) * 50 {
            let lead = lead_seconds(stage, 3) * 50;
            let mut s = rows[tick.saturating_sub(lead) as usize].sample;
            if tick < lead {
                // A delayed reaction to the spoken cue is recorded in full.
                s.left = Some((0, 0));
                s.right = Some((0, 0));
            }
            s.time = start + Duration::from_millis(ms);
            assert!(capture.observe(s, [true, true]));
            ms += 20;
        }
    }
    let run = capture.run.unwrap();
    assert_eq!(ms, guided_duration() * 1000);
    assert_eq!(run.phase(Duration::from_millis(ms)).0, Phase::Done);
    let p = Params::default();
    let (saved, _) = run.snapshot(&p).into_run().unwrap();
    assert!(validate_capture(&saved).is_ok());
    let traces = combined::training_traces(&saved.samples);
    assert!(
        traces[0]
            .windows(2)
            .all(|w| w[0].sample.time < w[1].sample.time)
    );
    for stage in [BRISK, RUN] {
        for data in [&saved.samples, &traces[0]] {
            assert_eq!(
                data.iter()
                    .filter(|r| r.stage == stage && r.second < 0.)
                    .count(),
                100
            );
            assert_eq!(
                data.iter()
                    .filter(|r| r.stage == stage && r.second >= 0.)
                    .count(),
                500
            );
        }
    }
    assert!(fit(&saved, &p).is_ok());
    let mut wrong = run.snapshot(&p);
    wrong.version = 2;
    assert!(wrong.into_run().is_err());
}

#[test]
fn sprint_ranking_distinguishes_pulses_at_equal_duty() {
    let mut r = replay(&[], &Params::default());
    r.train[BRISK].sprint = vec![false, true, true, false, false];
    r.train[RUN].sprint = vec![false, true, true, true, false];
    let duty = sprint_duty(&r, false);
    assert_eq!(training_sprint_edges(&r), 2);
    r.train[BRISK].sprint = vec![false, true, false, true, false];
    r.train[RUN].sprint = vec![true, false, true, false, true];
    assert_eq!(sprint_duty(&r, false), duty);
    assert_eq!(training_sprint_edges(&r), 4);
}

#[test]
fn steering_requires_consistent_training_benefit_and_survives_writeback() {
    let mut run = synthetic(false, true);
    let mut p = Params::default();
    select_steering(&combined::training_traces(&run.samples), &mut p);
    assert_eq!(p.paired_steering, 0.0);
    for r in &mut run.samples {
        if matches!(r.stage, WALK | TURN) {
            let left = ((r.second * 4.) as usize).is_multiple_of(2);
            r.sample.left = left.then_some((-160, 950));
            r.sample.right = (!left).then_some((160, 950));
            r.gait_contact = Some([left, !left]);
        }
    }
    select_steering(&combined::training_traces(&run.samples), &mut p);
    assert_eq!(p.paired_steering, 1.0);
    assert_eq!(combined::without_learned(&p).paired_steering, 1.0);
    assert_eq!(effective_candidate(&Params::default(), &p).unwrap(), p);
}

#[test]
#[ignore = "requires a labelled training capture and independent local recordings"]
fn cross_session_steering_and_sprint() {
    let source = std::env::var_os("KATWALK_REPLAY_CAPTURE").unwrap();
    let fit = replay_file(Path::new(&source)).unwrap();
    let targets = std::env::var_os("KATWALK_VALIDATION_CAPTURES").unwrap();
    for path in std::env::split_paths(&targets) {
        assert_ne!(
            path.canonicalize().unwrap(),
            Path::new(&source).canonicalize().unwrap()
        );
        let (run, base) = load_saved(&path).unwrap();
        validate_capture(&run).unwrap();
        for p in [&base, &fit.params] {
            let r = replay(&run.samples, p);
            for i in MOVEMENT_STAGES {
                let part = &r.held[i];
                let duty = part.sprint.iter().filter(|&&on| on).count() as f64 / part.frames as f64;
                let p90 = quantile(part.direction.iter().map(|a| a.abs()).collect(), 0.90);
                eprintln!(
                    "CROSS {} paired={} stage={i} p90={p90:.2} duty={duty:.4}",
                    path.display(),
                    p.paired_steering
                );
            }
        }
    }
}

#[test]
fn confirmed_existing_pace_is_reviewable_without_forcing_a_change() {
    let run = synthetic(false, true);
    let first = fit(&run, &Params::default()).unwrap();
    let p = &first.params;
    let replay = replay(&run.samples, p);
    let candidate = PaceCandidate {
        score: loss(&replay),
        replay,
        params: p.clone(),
        sprint_cutoff: f64::from(p.sprint_threshold),
    };
    let repeat =
        qualify_pace_candidate(&run.samples, p, candidate, 0., first.turning_degrees).unwrap();
    assert_eq!(repeat.params, *p);
    assert!(
        repeat
            .recommendations
            .iter()
            .any(|s| s.contains("no clear improvement"))
    );
}

#[test]
fn quiet_tail_requires_fresh_reports_and_enough_active_time() {
    let mut run = synthetic(false, true);
    for r in run
        .samples
        .iter_mut()
        .filter(|r| r.stage == REVERSE && r.second >= 7.)
    {
        r.sample.left = Some((0, 0));
        r.sample.right = Some((0, 0));
    }
    assert_eq!(quiet_reverse_tail(&run.samples, 90.), 3);
    let last = run
        .samples
        .iter_mut()
        .rfind(|r| r.stage == REVERSE)
        .unwrap();
    last.sample.fresh_left = false;
    assert_eq!(quiet_reverse_tail(&run.samples, 90.), 0);
    for r in run
        .samples
        .iter_mut()
        .filter(|r| r.stage == REVERSE && r.second >= 6.)
    {
        r.sample.fresh_left = true;
        r.sample.left = Some((0, 0));
        r.sample.right = Some((0, 0));
    }
    assert_eq!(quiet_reverse_tail(&run.samples, 90.), 0);
}

#[test]
fn sprint_travel_advice_requires_independent_control_and_improvement() {
    let mut r = replay(&synthetic(false, true).samples, &Params::default());
    for stage in WALKING_STAGES {
        r.held[stage].sprint.fill(false);
    }
    for stage in RUNNING_STAGES {
        r.held[stage].sprint.fill(true);
    }
    r.held[RUN].pace.fill(0.80);
    r.held[SPRINT].pace.fill(0.68);
    r.held[BRISK].pace.fill(0.50);
    let mut base = r.clone();
    base.held[RUN].pace.fill(0.64);
    base.held[SPRINT].pace.fill(0.51);
    assert!(usable_sprint_travel(&r, &base));
    r.held[BRISK].sprint.fill(true);
    assert!(!usable_sprint_travel(&r, &base));
    r.held[BRISK].sprint.fill(false);
    r.held[SPRINT].pace.fill(0.58);
    assert!(!usable_sprint_travel(&r, &base));
    r.held[SPRINT].pace.fill(0.68);
    base.held[SPRINT].pace.fill(0.63);
    assert!(!usable_sprint_travel(&r, &base));
}

#[test]
fn old_cues_keep_transition_samples_in_the_onset_timeline() {
    let run = synthetic(false, true);
    let r = replay(&run.samples, &Params::default());
    assert_eq!(r.timeline.len(), run.samples.len());
    assert_eq!(r.train[RUN].pace.len(), 3);
    assert_eq!(r.held[RUN].pace.len(), 5);
    let mut rows = run.samples;
    rows.iter_mut().find(|x| x.stage == RUN).unwrap().second = -2.;
    assert_eq!(pace_warmup(&rows)[RUN], 1.);
    assert_eq!(pace_warmup(&rows)[BRISK], 2.);
}
