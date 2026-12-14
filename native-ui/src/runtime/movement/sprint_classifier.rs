//! Causal sprint classifier. Calibration and live movement share this scoring/state machine.
use crate::store::Params;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub(crate) struct FeaturePoint {
    pub(crate) t: Instant,
    pub(crate) x: [Option<f64>; 4],
    pub(crate) moving: bool,
    pub(crate) fresh: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Norm {
    pub(crate) mid: f64,
    pub(crate) scale: f64,
    pub(crate) direction: f64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Classifier {
    pub(crate) norm: [Option<Norm>; 4],
    pub(crate) weights: [f64; 4],
    pub(crate) cut: f64,
    pub(crate) release: f64,
    pub(crate) delay: f64,
    pub(crate) floor: f64,
}

impl Classifier {
    pub(crate) fn from_params(p: &Params) -> Option<Self> {
        if p.sprint_classifier_enabled != 1.0 || !p.valid_calibration_model() {
            return None;
        }
        let fields = [
            (
                p.sprint_speed_mid,
                p.sprint_speed_scale,
                p.sprint_speed_direction,
                p.sprint_speed_weight,
            ),
            (
                p.sprint_cadence_mid,
                p.sprint_cadence_scale,
                p.sprint_cadence_direction,
                p.sprint_cadence_weight,
            ),
            (
                p.sprint_contact_mid,
                p.sprint_contact_scale,
                p.sprint_contact_direction,
                p.sprint_contact_weight,
            ),
            (
                p.sprint_stride_mid,
                p.sprint_stride_scale,
                p.sprint_stride_direction,
                p.sprint_stride_weight,
            ),
        ];
        Some(Self {
            norm: fields.map(|(mid, scale, direction, weight)| {
                (weight > 0.0).then_some(Norm {
                    mid: f64::from(mid),
                    scale: f64::from(scale),
                    direction: f64::from(direction),
                })
            }),
            weights: fields.map(|(_, _, _, weight)| f64::from(weight)),
            cut: f64::from(p.sprint_classifier_cut),
            release: f64::from(p.sprint_classifier_release),
            delay: f64::from(p.sprint_classifier_delay),
            floor: f64::from(p.sprint_classifier_floor),
        })
    }

    pub(crate) fn score(&self, p: &FeaturePoint) -> Option<f64> {
        let pace = p.x[0]?;
        if !p.fresh || !p.moving || !pace.is_finite() || pace < self.floor {
            return None;
        }
        let mut sum = 0.0;
        let mut wsum = 0.0;
        for i in 0..4 {
            if self.weights[i] <= 0.0 {
                continue;
            }
            if let (Some(x), Some(n)) = (p.x[i], self.norm[i])
                && x.is_finite()
            {
                sum += self.weights[i] * ((x - n.mid) * n.direction / n.scale).clamp(-2.0, 2.0);
                wsum += self.weights[i];
            }
        }
        (wsum > 0.0 && sum.is_finite()).then_some(sum / wsum)
    }
}

#[derive(Default)]
pub(crate) struct ClassifierState {
    pub(crate) active: bool,
    since: Option<Instant>,
    below: Option<Instant>,
    last: Option<Instant>,
}

impl ClassifierState {
    pub(crate) fn update(&mut self, p: &FeaturePoint, c: &Classifier) -> bool {
        if self
            .last
            .is_some_and(|t| p.t < t || p.t.duration_since(t) > Duration::from_millis(250))
        {
            *self = Self::default();
        }
        let Some(score) = c.score(p) else {
            *self = Self::default();
            return false;
        };
        self.last = Some(p.t);
        if self.active {
            if score < c.cut - c.release {
                let t = *self.below.get_or_insert(p.t);
                if p.t.saturating_duration_since(t).as_secs_f64() >= c.delay {
                    *self = Self::default();
                }
            } else {
                self.below = None;
            }
        } else if score >= c.cut {
            let t = *self.since.get_or_insert(p.t);
            self.active = p.t.saturating_duration_since(t) >= Duration::from_millis(200);
        } else {
            self.since = None;
        }
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifier_requires_fresh_evidence_and_new_engage_interval() {
        let p = Params {
            sprint_classifier_enabled: 1.0,
            sprint_speed_mid: 3.0,
            sprint_speed_scale: 1.0,
            sprint_speed_weight: 1.0,
            sprint_classifier_floor: 1.0,
            ..Params::default()
        };
        let c = Classifier::from_params(&p).unwrap();
        let start = Instant::now();
        let mut point = FeaturePoint {
            t: start,
            x: [Some(5.0), None, None, None],
            moving: true,
            fresh: true,
        };
        let mut state = ClassifierState::default();
        assert!(!state.update(&point, &c));
        point.t += Duration::from_millis(200);
        assert!(state.update(&point, &c));
        point.fresh = false;
        point.t += Duration::from_millis(10);
        assert!(!state.update(&point, &c));
        point.fresh = true;
        point.t += Duration::from_millis(10);
        assert!(!state.update(&point, &c));
        point.t += Duration::from_millis(200);
        assert!(state.update(&point, &c));
        point.x[0] = Some(2.0);
        point.t += Duration::from_millis(10);
        assert!(!state.update(&point, &c));
        point.x[0] = Some(5.0);
        point.t += Duration::from_millis(10);
        assert!(!state.update(&point, &c));
        point.t += Duration::from_millis(400);
        assert!(!state.update(&point, &c));
    }

    #[test]
    fn missing_auxiliary_evidence_does_not_contribute_to_score() {
        let p = Params {
            sprint_classifier_enabled: 1.0,
            sprint_speed_mid: 3.0,
            sprint_speed_scale: 2.0,
            sprint_speed_weight: 1.0,
            sprint_contact_mid: 1.0,
            sprint_contact_direction: -1.0,
            sprint_contact_scale: 0.5,
            sprint_contact_weight: 2.0,
            ..Params::default()
        };
        let c = Classifier::from_params(&p).unwrap();
        let mut point = FeaturePoint {
            t: Instant::now(),
            x: [Some(4.0), None, None, None],
            moving: true,
            fresh: true,
        };
        assert_eq!(c.score(&point), Some(0.5));
        point.x[2] = Some(1.5);
        assert_eq!(c.score(&point), Some(-0.5));
        point.x[2] = Some(f64::NAN);
        assert_eq!(c.score(&point), Some(0.5));
        point.x[0] = Some(f64::INFINITY);
        assert_eq!(c.score(&point), None);
    }
}
