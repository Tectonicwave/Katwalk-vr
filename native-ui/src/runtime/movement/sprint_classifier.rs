//! Causal sprint classifier. Calibration and live movement share this scoring/state machine.
use crate::store::Params;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct FeaturePoint {
    /// Per shoe, retained or interrupted support cannot count as a clean cycle.
    pub interrupted: [bool; 2],
    pub t: Instant,
    pub cycle_duty: [Option<f64>; 2],
    pub stance: [Option<(Instant, f64)>; 2],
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
    pub effort_duty: [f64; 2],
    pub effort_hz: f64,
    pub run_stance: [f64; 2],
    pub sprint_stance: [f64; 2],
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
            effort_duty: [p.sprint_duty_left.into(), p.sprint_duty_right.into()],
            effort_hz: p.sprint_effort_hz.into(),
            run_stance: [p.run_stance_left.into(), p.run_stance_right.into()],
            sprint_stance: [p.sprint_stance_left.into(), p.sprint_stance_right.into()],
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
        self.weights[3] == 0.0
            && self.weights[2] > 0.0
            && self.weights[2] >= 1.5 * (self.weights[0] + self.weights[1])
    }

    /// A single short, broken stance cannot corroborate a change in gait.
    /// Compare each shoe to its own trained duration.
    fn corroborates(p: &FeaturePoint, limits: [f64; 2]) -> bool {
        match p.stance {
            [Some((_, l)), Some((_, r))] if limits[0] > 0. && limits[1] > 0. => {
                l / limits[0] + r / limits[1] <= 2.
            }
            _ => false,
        }
    }

    /// Only resolve borderline bilateral votes with cadence. Each foot has
    /// its own confidence band, scaled by its fitted stance separation.
    /// No measured cadence or no separation retains stance-only behavior.
    fn effort_vote(
        &self,
        stance: [f64; 2],
        cadence: Option<f64>,
        duty: [Option<f64>; 2],
    ) -> Option<GaitEffort> {
        let sprint = stance[0] <= self.sprint_stance[0];
        if (stance[1] <= self.sprint_stance[1]) != sprint {
            // A split vote with both feet beyond the fitted sprint boundary
            // and running support fractions is a Run vote.
            if self.effort_duty != [0.; 2]
                && stance[0] / self.sprint_stance[0] + stance[1] / self.sprint_stance[1] > 2.
                && let [Some(l), Some(r)] = duty
                && l > self.effort_duty[0]
                && r > self.effort_duty[1]
            {
                return Some(GaitEffort::Run);
            }
            return None;
        }
        // Smoothed cadence can still reflect Sprint after a downshift.
        // Resolve only a bilateral Run vote when both completed support
        // fractions and the tempo of those same two cycles agree.
        if !sprint
            && self.effort_hz > 0.
            && self.effort_duty != [0.; 2]
            && let [Some(l), Some(r)] = duty
            && l > self.effort_duty[0]
            && r > self.effort_duty[1]
            && 4. / (stance[0] / l + stance[1] / r) < self.effort_hz
        {
            return Some(GaitEffort::Run);
        }
        let clear = (0..2).all(|i| {
            (stance[i] - self.sprint_stance[i]).abs()
                >= (self.run_stance[i] - self.sprint_stance[i]) / 2.
        });
        if !clear
            && self.effort_hz > 0.
            && let Some(hz) = cadence.filter(|hz| hz.is_finite())
            && (hz >= self.effort_hz) != sprint
        {
            return None;
        }
        // A shortened slide can look quick on both feet even though
        // neither shoe spends a sprint-like fraction of its cycle in contact.
        if sprint
            && !clear
            && self.effort_duty != [0.; 2]
            && let [Some(l), Some(r)] = duty
            && l > self.effort_duty[0]
            && r > self.effort_duty[1]
        {
            return None;
        }
        Some(if sprint {
            GaitEffort::Sprint
        } else {
            GaitEffort::Run
        })
    }

    pub(crate) fn supports_entry(&self, p: &FeaturePoint) -> bool {
        if self.run_stance == [0.; 2] {
            return true;
        }
        let contact_ok = matches!((p.x[2], self.norm[2]),
            (Some(d), Some(n)) if n.direction < 0. && d < n.mid);
        // A bridged slide may span one bounded interruption. Compare
        // elapsed seconds with each side's time limit, not a duty ratio.
        let bounded = matches!(p.stance, [Some((_, l)), Some((_, r))]
            if l <= self.run_stance[0] + STALE_HOLD.as_secs_f64()
                && r <= self.run_stance[1] + STALE_HOLD.as_secs_f64());
        // With incomplete cycles, contact duty and retained stance can
        // describe the same missing edge. If the stance pair alone does
        // not support entry, require an independent optical speed vote.
        let bounded = bounded
            && (Self::corroborates(p, self.run_stance)
                || matches!((p.x[0], self.norm[0]), (Some(v), Some(n)) if (v - n.mid) * n.direction > 0.));
        if p.interrupted.contains(&true) {
            return contact_ok && bounded;
        }
        if Self::corroborates(p, self.run_stance)
            || (p.cycle_duty.iter().any(Option::is_none) && contact_ok && bounded)
        {
            return true;
        }
        // On a pace transition the trailing foot can still be finishing
        // a walking stance. Require independent timing confirmation before
        // accepting just the leading foot: over the last complete cycle on
        // each side, total support must also be on the running side.
        // When both duty fractions are low, tolerate uniformly longer
        // cycles. A tempo change scales stance and absence together.
        let ([Some(l), Some(r)], Some(n), [Some((_, left)), Some((_, right))]) =
            (p.cycle_duty, self.norm[2], p.stance)
        else {
            return false;
        };
        // Longer absences on the inside of a turn can lower both
        // fractions even at walking tempo. When neither stance is short,
        // check the tempo of these exact two cycles against the calibrated
        // walk/run cadence boundary. A same-foot cycle covers two steps.
        let tempo_supports_run = self.norm[1].is_none_or(|cadence| {
            let hz = 4. / (left / l + right / r);
            hz.is_finite() && (hz - cadence.mid) * cadence.direction > 0.
        });
        // If the duties disagree, one stance barely crossing its limit
        // may just be a quantized edge. All measured C2+ recordings have
        // an 11 ms median shoe report interval. Require one full report
        // of shortening for that unilateral vote only.
        let bilateral = l.max(r) * 2. <= n.mid;
        let uncertainty = if bilateral { 0. } else { 0.011 };
        n.direction < 0.
            && l + r <= n.mid
            && (left + uncertainty <= self.run_stance[0]
                || right + uncertainty <= self.run_stance[1]
                || (bilateral && tempo_supports_run))
    }

    pub(crate) fn returned_to_walk(&self, p: &FeaturePoint) -> bool {
        let [Some((_, l)), Some((_, r))] = p.stance else {
            return false;
        };
        let Some(contact) = self.norm[2] else {
            return false;
        };
        // Once engaged the slower score decay and a long stride history
        // can sustain sprint through a downshift. Confirm on both feet,
        // and use the fitted release delay for this evidence too.
        self.run_stance != [0.; 2]
            && l > self.run_stance[0]
            && r > self.run_stance[1]
            && matches!(p.cycle_duty, [Some(a), Some(b)] if a + b > contact.mid)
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

/// Effort within a moving, calibrated gait episode. The game still maps
/// both running efforts to its single sprint control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaitEffort {
    Walking,
    Run,
    Sprint,
}

#[derive(Default)]
pub struct ClassifierState {
    pub active: bool,
    pub effort: Option<GaitEffort>,
    effort_pair: Option<[Instant; 2]>,
    since: Option<Instant>,
    below: Option<Instant>,
    stale: Option<Instant>,
    blocked_until: Option<Instant>,
    recovery_until: Option<Instant>,
    /// After stale frames, the reference feature window can still be empty on
    /// the first fresh reports. Keep an active sprint through this short
    /// feature refill; valid low fresh scores still use the normal release.
    refill_until: Option<Instant>,
    reacquire_pending: bool,
    last: Option<Instant>,
    smoothed: Option<f64>,
    /// Last complete value of each weighted feature. A brief loss of one
    /// feature (for example cadence across a dropped contact edge) must not
    /// renormalize the score around the remaining features, which would bias
    /// activation upward or downward depending on the missing feature.
    held_x: [Option<(Instant, f64)>; 4],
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
        let blocked = self.blocked_until.is_some_and(|until| p.t < until);
        if self.blocked_until.is_some_and(|until| p.t >= until) {
            self.blocked_until = None;
        }
        // Missing or stale reports can collapse the movement estimate even
        // while the user keeps running. Do not treat that as an explicit stop.
        // Hold an already active sprint through the bounded stale interval,
        // but never report sprint on missing evidence; fresh stillness still
        // releases immediately below.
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
            return self.active && p.moving;
        }
        // An explicit absence of fresh motion (stop or reversal) releases
        // sprint immediately.
        if !p.moving {
            let blocked = p.t + REACQUIRE_HOLD;
            *self = Self::default();
            self.blocked_until = Some(blocked);
            return false;
        }
        let had_stale = self.stale.is_some();
        let paused = self.stale.take();
        if had_stale && self.active {
            self.refill_until = Some(p.t + Duration::from_millis(300));
        }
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
        if !self.active
            && (c.entry_peak > 0. || c.timing_led() || c.run_stance != [0.; 2])
            && gap >= REACQUIRE_HOLD
        {
            *self = Self::default();
        }
        let mut point = *p;
        for i in 0..4 {
            if let Some(value) = point.x[i].filter(|value| value.is_finite()) {
                self.held_x[i] = Some((p.t, value));
            } else if let Some((at, previous)) = self.held_x[i]
                && p.t.saturating_duration_since(at) <= STALE_HOLD
            {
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
            if self.active && self.refill_until.is_some_and(|until| p.t < until) {
                self.last = Some(p.t);
                return true;
            }
            // A brief optical trough between slides can cross the entry
            // floor even while cadence and support both indicate running.
            // Apply the fitted release delay only to an established gait,
            // never to a stop, missing evidence or a new activation.
            if self.active
                && c.run_stance != [0.; 2]
                && p.x[0].is_some_and(|x| x > 0. && x < c.floor)
                && p.stance.iter().all(Option::is_some)
                && !c.returned_to_walk(p)
                && [1, 2].into_iter().all(|i| {
                    matches!((p.x[i], c.norm[i]),
                        (Some(x), Some(n)) if x.is_finite() && (x - n.mid) * n.direction > 0.)
                })
            {
                let since = *self.below.get_or_insert(p.t);
                if p.t.saturating_duration_since(since).as_secs_f64() < c.delay {
                    self.last = Some(p.t);
                    return true;
                }
            }
            *self = Self::default();
            return false;
        };
        if let (Some(pause_start), Some(since)) = (paused, self.since.as_mut()) {
            *since += p.t.saturating_duration_since(pause_start);
        }
        // Before peak-qualified or timing-led entry, use the same response on rising
        // and falling scores. Otherwise repeating stance pulses ratchet
        // the score up. Retain the usual slow decay once running.
        let score = match (self.smoothed, self.last) {
            (Some(previous), Some(last)) => {
                let dt = p.t.saturating_duration_since(last).as_secs_f64();
                let tau = if (!self.active && (c.entry_peak > 0. || c.timing_led()))
                    || score > previous
                {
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
            let walking = c.returned_to_walk(p);
            if score < c.cut - c.release || walking {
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
            self.active =
                !blocked && p.t.saturating_duration_since(t) >= engage && c.supports_entry(p);
        } else if self.since.is_some() {
            // Brief sensor-noise dips do not erase progress toward engagement.
            let t = *self.below.get_or_insert(p.t);
            if p.t.saturating_duration_since(t) >= Duration::from_millis(60) {
                self.since = None;
                self.below = None;
            }
        }
        self.effort = if c.sprint_stance.contains(&0.) {
            None
        } else if !self.active {
            Some(GaitEffort::Walking)
        } else if let [Some((lt, left)), Some((rt, right))] = p.stance {
            // Ambiguous evidence cannot promote an ordinary run.
            let previous = match self.effort {
                Some(GaitEffort::Sprint) => GaitEffort::Sprint,
                _ => GaitEffort::Run,
            };
            // A cadence update alone is not another bilateral observation.
            if self.effort_pair.replace([lt, rt]) == Some([lt, rt]) {
                Some(previous)
            } else {
                let vote = c
                    .effort_vote([left, right], p.x[1], p.cycle_duty)
                    .filter(|vote| {
                        *vote != GaitEffort::Sprint
                            || !p.interrupted.contains(&true)
                            || (c.effort_hz > 0. && p.x[1].is_some_and(|hz| hz >= c.effort_hz))
                    });
                vote.or(Some(previous))
            }
        } else {
            None
        };
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_stance_with_run_support_votes_run() {
        let mut c = Classifier::from_params(&Params {
            sprint_classifier_enabled: 1.,
            sprint_speed_mid: 3.,
            sprint_speed_scale: 1.,
            sprint_speed_weight: 1.,
            ..Params::default()
        })
        .unwrap();
        c.sprint_stance = [0.35, 0.38];
        c.run_stance = [0.41, 0.45];
        c.effort_duty = [0.52, 0.56];
        // Left stance is just under the sprint limit, right stance is above,
        // and their normalized sum is on the Run side: this is a Run vote.
        assert_eq!(
            c.effort_vote([0.34, 0.41], None, [Some(0.55), Some(0.60)]),
            Some(GaitEffort::Run)
        );
        // A split pair without running support stays ambiguous.
        assert_eq!(
            c.effort_vote([0.34, 0.41], None, [Some(0.45), Some(0.50)]),
            None
        );
        // Bilateral short contacts still vote Sprint.
        assert_eq!(
            c.effort_vote([0.32, 0.35], None, [Some(0.45), Some(0.50)]),
            Some(GaitEffort::Sprint)
        );
    }

    #[test]
    fn long_turning_slides_need_matching_tempo_for_duty_only_entry() {
        let c = Classifier::from_params(&Params {
            sprint_classifier_enabled: 1.,
            sprint_contact_mid: 1.28,
            sprint_contact_direction: -1.,
            sprint_contact_weight: 2.,
            sprint_cadence_weight: 1.,
            sprint_cadence_mid: 2.65,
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
            moving: true,
            fresh: true,
            peak: 9.,
            x: [Some(3.), Some(3.2), Some(1.2), None],
            cycle_duty: [Some(0.55), Some(0.63)],
            stance: [Some((t, 0.43)), Some((t, 0.52))],
        };
        assert!(!c.supports_entry(&p));
        p.stance = [Some((t, 0.42)), Some((t, 0.46))];
        assert!(c.supports_entry(&p));
        p.cycle_duty = [Some(0.61), Some(0.66)];
        p.stance = [Some((t, 0.409)), Some((t, 0.48))];
        assert!(!c.supports_entry(&p));
        p.stance = [Some((t, 0.32)), Some((t, 0.52))];
        assert!(c.supports_entry(&p));
    }

    #[test]
    fn interrupted_bridged_stance_still_supports_running_entry() {
        let params = Params {
            sprint_classifier_enabled: 1.,
            sprint_speed_mid: 3.,
            sprint_speed_scale: 1.,
            sprint_speed_weight: 1.,
            sprint_contact_mid: 1.3,
            sprint_contact_scale: 0.23,
            sprint_contact_direction: -1.,
            sprint_contact_weight: 1.,
            run_stance_left: 0.40,
            run_stance_right: 0.43,
            sprint_stance_left: 0.35,
            sprint_stance_right: 0.38,
            ..Params::default()
        };
        let c = Classifier::from_params(&params).unwrap();
        let t = Instant::now();
        let mut p = FeaturePoint {
            interrupted: [true, false],
            cycle_duty: [None, None],
            stance: [Some((t, 0.55)), Some((t, 0.58))],
            peak: 0.,
            t,
            x: [Some(3.8), None, Some(1.20), None],
            moving: true,
            fresh: true,
        };
        // Bridged stance durations are upper bounds and exceed the p75 run
        // limits, but bilateral stance and contact score remain running-like.
        assert!(c.supports_entry(&p));
        // A walking-speed slide with the same uncertain contact cannot engage.
        p.x[0] = Some(2.9);
        assert!(!c.supports_entry(&p));
        p.x[0] = Some(3.8);
        // Missing one shoe cannot take the unilateral shortcut.
        p.stance[1] = None;
        assert!(!c.supports_entry(&p));
        p.stance[1] = Some((t, 0.58));
        // Walking-side contact score still rejects entry.
        p.x[2] = Some(1.45);
        assert!(!c.supports_entry(&p));
        p.x[2] = Some(1.20);
        // The same bilateral fallback covers a clean frame whose cycle duty
        // was cleared by a preceding receiver gap.
        p.interrupted = [false, false];
        assert!(c.supports_entry(&p));
    }

    #[test]
    fn cadence_only_resolves_borderline_bilateral_stances() {
        let mut params = Params {
            sprint_classifier_enabled: 1.,
            sprint_contact_weight: 1.,
            run_stance_left: 0.42,
            run_stance_right: 0.46,
            sprint_stance_left: 0.35,
            sprint_stance_right: 0.38,
            sprint_effort_hz: 3.,
            ..Params::default()
        };
        let c = Classifier::from_params(&params).unwrap();
        assert_eq!(c.effort_vote([0.34, 0.37], Some(2.9), [None; 2]), None);
        assert_eq!(c.effort_vote([0.36, 0.39], Some(3.1), [None; 2]), None);
        assert_eq!(c.effort_vote([0.30, 0.40], Some(3.4), [None; 2]), None);
        assert_eq!(
            c.effort_vote([0.34, 0.37], Some(3.1), [None; 2]),
            Some(GaitEffort::Sprint)
        );
        assert_eq!(
            c.effort_vote([0.28, 0.31], Some(2.9), [None; 2]),
            Some(GaitEffort::Sprint)
        );
        assert_eq!(
            c.effort_vote([0.42, 0.46], Some(3.2), [None; 2]),
            Some(GaitEffort::Run)
        );
        assert_eq!(
            c.effort_vote([0.34, 0.37], None, [None; 2]),
            Some(GaitEffort::Sprint)
        );
        params.sprint_duty_left = 0.52;
        params.sprint_duty_right = 0.56;
        let guarded = Classifier::from_params(&params).unwrap();
        assert_eq!(
            guarded.effort_vote([0.34, 0.37], Some(3.2), [Some(0.55), Some(0.6)]),
            None
        );
        assert_eq!(
            guarded.effort_vote([0.34, 0.37], Some(3.2), [Some(0.51), Some(0.6)]),
            Some(GaitEffort::Sprint)
        );
        params.sprint_duty_left = 0.;
        assert!(!params.valid_calibration_model());
        params.sprint_duty_right = 0.;
        params.sprint_effort_hz = f32::NAN;
        assert!(!params.valid_calibration_model());
        params.sprint_effort_hz = 0.;
        let old = Classifier::from_params(&params).unwrap();
        assert_eq!(
            old.effort_vote([0.34, 0.37], Some(2.9), [None; 2]),
            Some(GaitEffort::Sprint)
        );
    }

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
            interrupted: [false; 2],
            cycle_duty: [None; 2],
            stance: [None; 2],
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
            interrupted: [false; 2],
            cycle_duty: [None; 2],
            stance: [None; 2],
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
            interrupted: [false; 2],
            cycle_duty: [None; 2],
            stance: [None; 2],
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
            interrupted: [false; 2],
            cycle_duty: [None; 2],
            stance: [None; 2],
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
