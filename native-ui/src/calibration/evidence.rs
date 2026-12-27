//! Keep stationary orientation observations out of pace, sprint and steering fits.
use super::*;
use crate::runtime::movement::quaternion_heading;

fn quiet(r: &Recorded, limit: f64) -> bool {
    let s = r.gait_sample();
    s.valid() && s.gl && s.gr && s.left.is_some() && s.right.is_some() && s.magnitude() <= limit
}

// Unwrap locally. A turn between Still and Stop invalidates a shared origin.
fn angles(rows: &[Recorded]) -> Vec<f64> {
    let mut yaw = 0.;
    rows.iter()
        .map(|r| {
            yaw += wrap(-quaternion_heading(r.sample.q) - yaw);
            yaw
        })
        .collect()
}

pub(super) fn stationary(data: &[Recorded], limit: f64) {
    for stage in [STILL, STOP] {
        // Report every sustained quiet interval. Never bridge missing data or
        // discard a measured sway just because the last frame was a step.
        for tail in data.split(|r| r.stage != stage || !quiet(r, limit)) {
            let (Some(first), Some(last)) = (tail.first(), tail.last()) else {
                continue;
            };
            if last.second - first.second < 1.
                || tail.len() < MIN_CAPTURE_SAMPLES_PER_SECOND as usize
            {
                continue;
            }
            let y = angles(tail);
            let mid = median(&y);
            let low = quantile(y.clone(), 0.);
            let high = quantile(y.clone(), 1.);
            eprintln!(
                "{} quiet shoes {:.3}–{:.3}s ({} frames), harness yaw median {:.2}°, excursions {:+.2}°/{:+.2}°, span {:.2}°, end {:+.2}° relative to local median",
                STAGES[stage].name,
                first.second,
                last.second,
                tail.len(),
                wrap(mid),
                low - mid,
                high - mid,
                high - low,
                y[y.len() - 1] - mid
            );
        }
    }
}

// stage_present depends on surviving windows, so it cannot detect a completely
// missing partition. Check the original recording before qualifying either fit.
pub(super) fn require_windows(data: &[Recorded], r: &Replay, held: bool) -> Result<(), String> {
    let (name, parts) = if held {
        ("held-out", &r.held)
    } else {
        ("training", &r.train)
    };
    for (i, stage) in STAGES.iter().enumerate() {
        if !data.iter().any(|s| s.stage == i) {
            continue;
        }
        if parts[i].pace.is_empty() {
            return Err(format!(
                "{} has no complete {name} joystick windows (need at least 0.75 s within a second)",
                stage.name
            ));
        }
    }
    Ok(())
}

pub(super) fn report(r: &Replay) {
    if std::env::var_os("KATWALK_CAL_DIAG").is_none() {
        return;
    }
    for (name, parts) in [("training", &r.train), ("held", &r.held)] {
        for (i, p) in parts.iter().enumerate().filter(|(_, p)| p.frames > 0) {
            let duty = p.sprint.iter().filter(|&&on| on).count() as f64 / p.frames as f64;
            eprintln!(
                "{name} {i} sprint={:.2}% direction_p90={:.1}° travel={:.3?}",
                100. * duty,
                quantile(p.direction.iter().map(|v| v.abs()).collect(), 0.9),
                p.pace
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(deg: f64) -> Recorded {
        let (y, w) = (-deg.to_radians() / 2.).sin_cos();
        Recorded {
            stage: STOP,
            second: 2.,
            gait_contact: Some([true, true]),
            sample: Sample {
                time: Instant::now(),
                q: [w, 0., y, 0.],
                left: Some((0, 0)),
                right: Some((0, 0)),
                gl: true,
                gr: true,
                fresh_left: true,
                fresh_right: true,
            },
        }
    }
    #[test]
    fn sway_wraps_and_returns_without_locomotion() {
        let start = Instant::now();
        let mut model = Model::default();
        let rows: Vec<_> = [179., 185., 173., 179.]
            .into_iter()
            .enumerate()
            .map(|(i, d)| {
                let mut r = row(d);
                r.sample.time = start + Duration::from_millis(i as u64 * 100);
                assert!(quiet(&r, 5.));
                model.update_at(&r.sample, &Params::default());
                assert_eq!(model.stick(0.), (0., 0.));
                assert!(!model.sprinting);
                r
            })
            .collect();
        for (actual, expected) in angles(&rows).iter().zip([179., 185., 173., 179.]) {
            assert!((actual - expected).abs() < 1e-6)
        }
    }
    #[test]
    fn missing_stale_and_active_shoes_do_not_define_neutral() {
        let mut r = row(0.);
        r.sample.fresh_left = false;
        assert!(!quiet(&r, 5.));
        r.sample.fresh_left = true;
        r.sample.left = None;
        assert!(!quiet(&r, 5.));
        r.sample.left = Some((1, 5));
        assert!(!quiet(&r, 5.));
    }
    #[test]
    fn missing_validation_windows_cannot_skip_a_gate() {
        let mut r = replay(&[], &Params::default());
        let mut s = row(0.);
        s.stage = SPRINT;
        r.train[SPRINT].pace.push(0.90);
        assert!(
            require_windows(&[s], &r, true)
                .unwrap_err()
                .contains("held-out")
        );
    }
}
