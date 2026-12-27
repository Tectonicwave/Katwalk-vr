//! Causal sprint classifier. Calibration and live movement share this scoring/state machine.
use crate::store::Params;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct FeaturePoint {
    pub t: Instant,
    pub peak: f64,
    pub x: [Option<f64>; 4],
    pub moving: bool,
    pub fresh: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Norm {
    pub mid: f64,
    pub scale: f64,
    pub direction: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Classifier {
    pub norm: [Option<Norm>; 4],
    pub weights: [f64; 4],
    pub cut: f64,
    pub release: f64,
    pub delay: f64,
    pub floor: f64,
    pub entry_peak: f64,
}

impl Classifier {
    pub fn from_params(p: &Params) -> Option<Self> {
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
            // Release margin and delay are fitted and persisted explicitly, so
            // calibration and live movement use the same values.
            release: f64::from(p.sprint_classifier_release),
            delay: f64::from(p.sprint_classifier_delay),
            floor: f64::from(p.sprint_classifier_floor),
            entry_peak: f64::from(p.sprint_entry_peak),
        })
    }

    /// Contact/timing-led mixtures do not depend on a large amplitude peak.
    /// They require a longer fresh evidence interval instead of a peak gate,
    /// so they keep working when shoe gain or run amplitude changes.
    pub fn timing_led(&self) -> bool {
        self.weights[1] == 0.0
            && self.weights[3] == 0.0
            && self.weights[2] > 0.0
            && self.weights[2] >= 1.5 * self.weights[0]
    }

    pub fn score(&self, p: &FeaturePoint) -> Option<f64> {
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

/// An active sprint is held briefly across stale or missing sensor frames.
/// Stale evidence cannot start a sprint, and an explicit stop still releases it.
/// Real decoded sessions contain receiver stalls up to 211 ms; holding for one
/// observed stall span avoids breaking sustained running while remaining bounded.
const STALE_HOLD: Duration = Duration::from_millis(250);
/// Fresh classifier evidence must persist this long before a sprint begins.
/// The score already averages over about one stride ripple (40 ms), so this is
/// a debounce against a single contact/noise edge, not a sensitivity trade.
const CLASSIFIER_ENGAGE: Duration = Duration::from_millis(40);
/// After an explicit stop/reversal or a stale-induced release, fresh evidence
/// must re-establish for this long before another sprint can begin. Normal
/// walking-to-running transitions stay on the fast engage interval.
const REACQUIRE_HOLD: Duration = Duration::from_millis(120);

#[derive(Default)]
pub struct ClassifierState {
    pub active: bool,
    since: Option<Instant>,
    below: Option<Instant>,
    stale: Option<Instant>,
    blocked_until: Option<Instant>,
    recovery_until: Option<Instant>,
    reacquire_pending: bool,
    last: Option<Instant>,
    smoothed: Option<f64>,
    /// Last complete value of each weighted feature. A brief loss of one
    /// feature (for example cadence across a dropped contact edge) must not
    /// renormalize the score around the remaining features, which would bias
    /// activation upward or downward depending on the missing feature.
    held_x: [Option<f64>; 4],
}

impl ClassifierState {
    /// Explicit stop or reversal: release immediately and require fresh
    /// evidence to re-establish for `REACQUIRE_HOLD` before re-engaging.
    pub fn clear_and_hold(&mut self, now: Instant) {
        *self = Self::default();
        self.blocked_until = Some(now + REACQUIRE_HOLD);
    }

    pub fn update(&mut self, p: &FeaturePoint, c: &Classifier) -> bool {
        if self
            .last
            .is_some_and(|t| p.t < t || p.t.duration_since(t) > Duration::from_millis(400))
        {
            *self = Self::default();
        }
        // An explicit absence of motion (stop or reversal) always releases
        // sprint, even when missing/stale flags accompany it.
        if !p.moving {
            let blocked = p.t + REACQUIRE_HOLD;
            *self = Self::default();
            self.blocked_until = Some(blocked);
            return false;
        }
        let blocked = self.blocked_until.is_some_and(|until| p.t < until);
        if self.blocked_until.is_some_and(|until| p.t >= until) {
            self.blocked_until = None;
        }
        if !p.fresh {
            if !self.active {
                // Do not erase engagement progress on a short missing report.
                // Fresh scored evidence is still required for the full interval.
                let t = *self.stale.get_or_insert(p.t);
                if p.t.saturating_duration_since(t) > Duration::from_millis(100) {
                    self.since = None;
                    self.stale = None;
                    self.smoothed = None;
                }
                return false;
            }
            let t = *self.stale.get_or_insert(p.t);
            if p.t.saturating_duration_since(t) > STALE_HOLD {
                *self = Self::default();
                self.reacquire_pending = true;
            } else {
                self.last = Some(p.t);
            }
            return self.active;
        }
        let paused = self.stale.take();
        if self.reacquire_pending {
            self.reacquire_pending = false;
            self.blocked_until = Some(p.t + REACQUIRE_HOLD);
        }
        // A receiver stall cannot confirm a pending sprint. Do not let a
        // walking spike on each side of the hole supply the engage interval.
        let gap = self
            .last
            .map(|last| p.t.saturating_duration_since(last))
            .unwrap_or_default();
        if !self.active && c.entry_peak > 0.0 && gap >= REACQUIRE_HOLD {
            *self = Self::default();
        }
        let mut point = *p;
        for i in 0..4 {
            if let Some(value) = point.x[i].filter(|value| value.is_finite()) {
                self.held_x[i] = Some(value);
            } else if let Some(previous) = self.held_x[i] {
                point.x[i] = Some(previous);
            }
        }
        // A long receiver gap is not a stop. Keep an already active sprint
        // through the first recovered frame so one expired rolling window
        // cannot release sustained running; the next fresh frames must then
        // confirm either continued running or a genuine slowdown.
        if gap > REACQUIRE_HOLD && self.active {
            // Keep the active state through the first frame and the short
            // feature-window refill after a receiver stall. Fresh evidence
            // still has to confirm sustained running once recovery ends.
            self.recovery_until = Some(p.t + Duration::from_millis(450));
            self.stale = None;
        }
        let Some(score) = c.score(&point) else {
            *self = Self::default();
            return false;
        };
        if let (Some(pause_start), Some(since)) = (paused, self.since.as_mut()) {
            *since += p.t.saturating_duration_since(pause_start);
        }
        // Before peak-qualified entry, use the same response on rising
        // and falling scores. Otherwise repeating stance pulses ratchet
        // the score up. Retain the usual slow decay once running.
        let score = match (self.smoothed, self.last) {
            (Some(previous), Some(last)) => {
                let dt = p.t.saturating_duration_since(last).as_secs_f64();
                let tau = if (!self.active && c.entry_peak > 0.) || score > previous {
                    0.10
                } else {
                    0.25
                };
                previous + (1.0 - (-dt / tau).exp()) * (score - previous)
            }
            _ => score,
        };
        self.smoothed = Some(score);
        self.last = Some(p.t);
        if self.recovery_until.is_some_and(|until| p.t < until) {
            self.below = None;
            return true;
        }
        self.recovery_until = None;
        if self.active {
            if score < c.cut - c.release {
                let t = *self.below.get_or_insert(p.t);
                if p.t.saturating_duration_since(t).as_secs_f64() >= c.delay {
                    *self = Self::default();
                }
            } else {
                self.below = None;
            }
        } else if score >= c.cut && (c.entry_peak <= 0. || p.peak >= c.entry_peak) {
            let t = *self.since.get_or_insert(p.t);
            self.below = None;
            // Require the full fresh reacquisition interval for peak-gated or
            // contact/timing-led entry; regular mixtures use the short debounce.
            let engage = if c.entry_peak > 0. || c.timing_led() {
                REACQUIRE_HOLD
            } else {
                CLASSIFIER_ENGAGE
            };
            self.active = !blocked && p.t.saturating_duration_since(t) >= engage;
        } else if self.since.is_some() {
            // Brief sensor-noise dips do not erase progress toward engagement.
            let t = *self.below.get_or_insert(p.t);
            if p.t.saturating_duration_since(t) >= Duration::from_millis(60) {
                self.since = None;
                self.below = None;
            }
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
            sprint_classifier_release: 0.15,
            sprint_classifier_delay: 0.12,
            sprint_speed_mid: 3.0,
            sprint_speed_scale: 1.0,
            sprint_speed_weight: 1.0,
            sprint_classifier_floor: 1.0,
            ..Params::default()
        };
        let c = Classifier::from_params(&p).unwrap();
        let start = Instant::now();
        let mut point = FeaturePoint {
            peak: 0.,
            t: start,
            x: [Some(5.0), None, None, None],
            moving: true,
            fresh: true,
        };
        let mut state = ClassifierState::default();
        assert!(!state.update(&point, &c));
        point.t += Duration::from_millis(120);
        assert!(state.update(&point, &c));
        // A short stale gap holds an active sprint, while long loss releases it.
        point.fresh = false;
        point.t += Duration::from_millis(10);
        assert!(state.update(&point, &c));
        point.t += Duration::from_millis(260);
        assert!(!state.update(&point, &c));
        // Fresh evidence must persist for the full engage interval again:
        // never immediately, never before 25 ms, and within 80 ms.
        point.fresh = true;
        point.t += Duration::from_millis(5);
        assert!(!state.update(&point, &c));
        point.t += Duration::from_millis(20);
        assert!(!state.update(&point, &c));
        let mut engaged = false;
        for _ in 0..20 {
            point.t += Duration::from_millis(10);
            engaged |= state.update(&point, &c);
        }
        assert!(engaged);
        // Explicit stillness releases sprint with no grace period.
        point.moving = false;
        point.t += Duration::from_millis(5);
        assert!(!state.update(&point, &c));
        point.moving = true;
        point.t += Duration::from_millis(5);
        assert!(!state.update(&point, &c));
        point.t += Duration::from_millis(300);
        assert!(state.update(&point, &c));
        // Release also has a small hysteresis time and margin for sensor noise.
        point.x[0] = Some(2.0);
        point.t += Duration::from_millis(10);
        assert!(state.update(&point, &c));
        // The smoothed evidence needs to cross the release margin and then
        // stay below it for the release delay.
        for _ in 0..30 {
            point.t += Duration::from_millis(20);
            state.update(&point, &c);
        }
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
            peak: 0.,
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

    #[test]
    fn long_report_gap_holds_active_sprint_through_window_refill() {
        let p = Params {
            sprint_classifier_enabled: 1.0,
            sprint_classifier_release: 0.15,
            sprint_classifier_delay: 0.08,
            sprint_speed_mid: 3.0,
            sprint_speed_scale: 1.0,
            sprint_speed_weight: 1.0,
            sprint_classifier_floor: 1.0,
            ..Params::default()
        };
        let c = Classifier::from_params(&p).unwrap();
        let mut state = ClassifierState::default();
        let start = Instant::now();
        let mut point = FeaturePoint {
            peak: 0.,
            t: start,
            x: [Some(5.0), None, None, None],
            moving: true,
            fresh: true,
        };
        for _ in 0..10 {
            point.t += Duration::from_millis(20);
            state.update(&point, &c);
        }
        assert!(state.active);
        // A receiver stall longer than a rolling feature window: the first
        // recovered frames may look slow while evidence refills, but a
        // sustained run must not be released by the gap itself.
        point.t += Duration::from_millis(180);
        point.x[0] = Some(2.5);
        assert!(state.update(&point, &c));
        for _ in 0..15 {
            point.t += Duration::from_millis(20);
            state.update(&point, &c);
        }
        // After the bounded recovery interval, genuinely low evidence releases.
        for _ in 0..30 {
            point.t += Duration::from_millis(20);
            state.update(&point, &c);
        }
        assert!(!state.active);
    }
    #[test]
    fn contact_entry_requires_a_recent_peak_and_continuous_fresh_evidence() {
        let params = Params {
            sprint_classifier_enabled: 1.,
            sprint_speed_mid: 3.,
            sprint_speed_scale: 1.,
            sprint_speed_weight: 1.,
            sprint_contact_weight: 2.,
            sprint_contact_mid: 1.3,
            sprint_contact_scale: 0.2,
            sprint_contact_direction: -1.,
            sprint_entry_peak: 9.,
            sprint_classifier_floor: 1.,
            ..Params::default()
        };
        let c = Classifier::from_params(&params).unwrap();
        let mut state = ClassifierState::default();
        let mut p = FeaturePoint {
            t: Instant::now(),
            peak: 8.,
            x: [Some(4.), None, Some(1.), None],
            moving: true,
            fresh: true,
        };
        for _ in 0..100 {
            p.t += Duration::from_millis(10);
            assert!(!state.update(&p, &c));
        }
        p.peak = 10.;
        p.t += Duration::from_millis(10);
        assert!(!state.update(&p, &c));
        p.t += REACQUIRE_HOLD;
        assert!(!state.update(&p, &c));
        for _ in 0..20 {
            p.t += Duration::from_millis(10);
            state.update(&p, &c);
        }
        assert!(state.active);
        p.peak = 5.;
        p.t += Duration::from_millis(10);
        assert!(state.update(&p, &c));
        p.moving = false;
        p.t += Duration::from_millis(10);
        assert!(!state.update(&p, &c));
    }
}
