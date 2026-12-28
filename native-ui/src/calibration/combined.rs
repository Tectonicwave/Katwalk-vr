//! Train the optional optical/cadence pace and independent sprint classifier.
//! Perturbations are deterministic stress cases of one prompted capture, not
//! additional measured sessions. No held-out sample participates in fitting.

use super::*;
use crate::runtime::movement::sprint_classifier::{
    Classifier, ClassifierState, FeaturePoint, Norm,
};

const FEATURE_KEYS: [[&str; 4]; 4] = [
    [
        "sprint_speed_mid",
        "sprint_speed_scale",
        "sprint_speed_direction",
        "sprint_speed_weight",
    ],
    [
        "sprint_cadence_mid",
        "sprint_cadence_scale",
        "sprint_cadence_direction",
        "sprint_cadence_weight",
    ],
    [
        "sprint_contact_mid",
        "sprint_contact_scale",
        "sprint_contact_direction",
        "sprint_contact_weight",
    ],
    [
        "sprint_stride_mid",
        "sprint_stride_scale",
        "sprint_stride_direction",
        "sprint_stride_weight",
    ],
];

pub(super) fn without_learned(base: &Params) -> Params {
    let mut params = base.clone();
    let defaults = Params::default();
    // Preserve gait and steering settings when clearing learned parameters.
    for key in KEYS
        .into_iter()
        .skip_while(|key| *key != "pace_cadence_floor")
    {
        params.set(key, defaults.get(key));
    }
    params
}

/// Reconstruct each stage only from its first half. A second copy fills the
/// normal stage duration, so previous-stage state also never sees held data.
pub(super) fn training_traces(data: &[Recorded]) -> Vec<Vec<Recorded>> {
    // (walking motion, running motion, report tempo, left/right asymmetry,
    //  sensor loss, receiver stalls, slow load modulation)
    [
        (1.0, 1.0, 1.0, 1.0, false, false, false),
        (1.06, 0.96, 0.97, 1.10, false, false, false),
        (1.02, 0.93, 1.04, 1.05, false, false, false),
        // Independent gait-intensity drift bounded to the measured ±6%
        // session variation. The old +14%/-12% combination inverted the
        // speed-walk/running displacement ratio on real captures, making the
        // pace ordering gate physically impossible to satisfy.
        (1.06, 0.94, 0.99, 1.14, false, false, false),
        (0.90, 1.12, 1.02, 0.90, false, false, false),
        (1.0, 1.0, 1.0, 1.0, true, false, false),
        // Receiver stalls up to the observed 211 ms maximum: a profile that
        // relies on unbroken per-frame evidence drops running during stalls.
        (1.0, 1.0, 1.0, 1.0, true, true, false),
        // Slow weight-transfer and friction load swings. Real captures show
        // about +/-18% local RMS pace variation around steady walking, and a
        // static amplitude stress cannot cover a swing that builds within one
        // stage. A classifier that relies on a tight pace threshold false
        // activates when the load peaks, so learning must see this shape.
        (1.0, 1.0, 1.0, 1.0, false, false, true),
        // Uniform sensor-gain change between calibration and later use. It
        // scales every amplitude feature at once, unlike the differential
        // walk/run stresses above, so features that rely only on timing
        // (contact and cadence) must carry the decision if amplitude drifts.
        (0.94, 0.94, 1.0, 1.0, false, false, false),
        (1.06, 1.06, 1.0, 1.0, false, false, false),
    ]
    .into_iter()
    .map(
        |(walk, run, tempo, asymmetry, sensor_loss, stall, load_swing)| {
            let origin = Instant::now();
            let mut elapsed = 0.0;
            let mut out = Vec::with_capacity(data.len());
            for &stage in &CAPTURE_ORDER {
                if !data.iter().any(|r| r.stage == stage) {
                    continue;
                }
                // Preserve the recorded cue transition exactly once. Neither
                // the held half nor the repeated half supplies a new cue.
                if let Some(first) = data.iter().find(|r| r.stage == stage) {
                    elapsed += (-first.second).max(0.) / tempo;
                }
                let info = &STAGES[stage];
                let half = info.seconds as f64 / 2.0;
                let motion = if RUNNING_STAGES.contains(&stage) {
                    run
                } else if WALKING_STAGES.contains(&stage) {
                    walk
                } else {
                    1.0
                };
                let mut loss_state =
                    0x9e37_79b9_u32 ^ ((stage as u32) << 8) ^ u32::from(sensor_loss);
                let mut burst_left = 0u32;
                // Use elapsed training time. Median report spacing can differ
                // strongly from the long-term rate on interleaved receivers.
                let first = data.iter().find(|r| r.stage == stage).unwrap().second;
                let mut stall_start = first + 0.88;
                const STALL_DURATION: f64 = 0.176;
                const STALL_GAP: f64 = 1.04;
                for copy in 0..2 {
                    for row in data.iter().filter(|r| {
                        r.stage == stage && r.second < half && (copy == 0 || r.second >= 0.)
                    }) {
                        if stall {
                            let t = row.second + copy as f64 * half;
                            while t >= stall_start + STALL_DURATION {
                                stall_start += STALL_DURATION + STALL_GAP;
                            }
                            if t >= stall_start {
                                continue;
                            }
                        }
                        if sensor_loss {
                            loss_state = loss_state
                                .wrapping_mul(1_664_525)
                                .wrapping_add(1_013_904_223);
                            let unit = f64::from(loss_state >> 8) / f64::from(1u32 << 24);
                            if burst_left > 0 {
                                burst_left -= 1;
                                continue;
                            }
                            if unit < 0.03 {
                                burst_left = 2;
                                continue;
                            }
                        }
                        let mut r = *row;
                        if sensor_loss {
                            loss_state = loss_state
                                .wrapping_mul(1_664_525)
                                .wrapping_add(1_013_904_223);
                            let noise = 1.0
                                + 0.06 * (f64::from(loss_state >> 8) / f64::from(1u32 << 24) - 0.5);
                            for (x, y) in [&mut r.sample.left, &mut r.sample.right]
                                .into_iter()
                                .flatten()
                            {
                                *x = (f64::from(*x) * noise)
                                    .round()
                                    .clamp(i16::MIN as f64, i16::MAX as f64)
                                    as i16;
                                *y = (f64::from(*y) * noise)
                                    .round()
                                    .clamp(i16::MIN as f64, i16::MAX as f64)
                                    as i16;
                            }
                        }
                        r.second += copy as f64 * half;
                        r.sample.time =
                            origin + Duration::from_secs_f64(elapsed + r.second / tempo);
                        let load = if load_swing {
                            let time = elapsed + r.second / tempo;
                            (1.0 + 0.12 * (std::f64::consts::TAU * 0.19 * time).sin()
                                + 0.07 * (std::f64::consts::TAU * 0.37 * time + 1.3).sin())
                            .max(0.5)
                        } else {
                            1.0
                        };
                        for (foot, side) in [
                            (&mut r.sample.left, asymmetry),
                            (&mut r.sample.right, 1.0 / asymmetry),
                        ] {
                            if let Some((x, y)) = foot {
                                *x = (f64::from(*x) * motion * side * load)
                                    .round()
                                    .clamp(i16::MIN as f64, i16::MAX as f64)
                                    as i16;
                                *y = (f64::from(*y) * motion * side * load)
                                    .round()
                                    .clamp(i16::MIN as f64, i16::MAX as f64)
                                    as i16;
                            }
                        }
                        out.push(r);
                    }
                }
                elapsed += info.seconds as f64 / tempo;
            }
            out
        },
    )
    .collect()
}

// Allow the brisk/run optical overlap that the new model is designed to
// resolve, but keep the other useful-control prerequisites.
pub(super) fn optical_reference_ok(r: &Replay) -> bool {
    let l = r.levels(false);
    l[..STOP].iter().all(|v| v.is_finite())
        && quantile(r.train[STILL].stick.clone(), 0.95) <= MAX_IDLE_STICK
        && (0.03..=0.40).contains(&l[FINE])
        && l[WALK] - l[FINE] >= MIN_PACE_SEPARATION
        && l[BRISK] - l[WALK] >= MIN_PACE_SEPARATION
        && l[TURN] >= 0.03
        && l[RUN] >= 0.60
}

fn in_training(r: &Recorded) -> bool {
    r.second >= 1.0 && r.second < STAGES[r.stage].seconds as f64 / 2.0
}

fn pace_features(traces: &[Vec<Recorded>], reference: &Params) -> Option<(f32, f32)> {
    let mut fine = Vec::new();
    let mut brisk = Vec::new();
    for trace in traces {
        let mut model = Model::default();
        for r in trace {
            model.update_at(&r.sample_for(reference), reference);
            if in_training(r) && r.sample.fresh_left && r.sample.fresh_right {
                if r.stage == FINE {
                    fine.push(model.fit_optical);
                } else if r.stage == BRISK {
                    brisk.push(model.fit_cadence);
                }
            }
        }
    }
    let gate = quantile(fine, 0.95);
    let floor = median(&brisk);
    if !gate.is_finite() || !floor.is_finite() {
        return None;
    }
    Some((gate.clamp(0.25, 256.0) as f32, floor.clamp(0.0, 4.0) as f32))
}

fn pace_score(traces: &[Vec<Recorded>], p: &Params, fine_limits: &[f64]) -> f64 {
    let mut sum = 0.0;
    let mut worst = 0.0_f64;
    for (trace, fine_limit) in traces.iter().zip(fine_limits) {
        let r = replay(trace, p);
        let l = r.levels(false);
        if l[..STOP].iter().any(|v| !v.is_finite())
            || !(0.03..=0.40).contains(&l[FINE])
            || (l[FINE] - STAGES[FINE].target).abs() > fine_limit + 0.005
        {
            return f64::INFINITY;
        }
        let mut score = 0.0;
        for &i in &MOVEMENT_STAGES {
            score += (l[i] - STAGES[i].target).powi(2) * if i == FINE { 3.0 } else { 1.0 };
        }
        for (a, b) in [(FINE, WALK), (WALK, BRISK), (BRISK, RUN)] {
            let short = (MIN_PACE_SEPARATION - (l[b] - l[a])).max(0.0);
            // The live training replay rejects this separation outright. Give
            // the gain search a strong gradient toward the feasible region.
            score += 200.0 * short.powi(2) + 20.0 * short;
        }
        for i in [SHUFFLE, DIAGONAL, TURN, CIRCLE, REVERSE] {
            let short = (0.03 - l[i]).max(0.0);
            score += 200.0 * short.powi(2) + 20.0 * short;
        }
        let sprint_gap = l[RUN] - 0.08 - l[SPRINT];
        if sprint_gap > 0.0 {
            score += 200.0 * sprint_gap.powi(2) + 20.0 * sprint_gap;
        }
        // The live training replay rejects stride-to-stride pace spread that
        // is too wide, a low sprint level and a sprint that falls too far
        // below run. Include soft penalties for the same conditions so the
        // gain search is guided into the feasible region instead of stalling
        // at an infeasible reference.
        for i in [WALK, BRISK, RUN, SPRINT] {
            if r.train[i].pace.is_empty() {
                continue;
            }
            let median = l[i].abs().max(0.05);
            let spread =
                quantile(r.train[i].pace.clone(), 0.90) - quantile(r.train[i].pace.clone(), 0.10);
            let limit = 0.80 * median + 0.05;
            if !spread.is_finite() {
                return f64::INFINITY;
            }
            let over = spread - limit;
            if over > 0.0 {
                // The live training replay rejects this spread outright. Make
                // the search objective agree with that hard gate so the gain
                // optimizer cannot stop just outside the feasible region.
                score += 200.0 * (over / median).powi(2) + 20.0 * over;
            }
        }
        if l[SPRINT] < 0.75 {
            score += 200.0 * (0.75 - l[SPRINT]).powi(2) + 20.0 * (0.75 - l[SPRINT]);
        }
        if l[RUN] < 0.60 {
            score += 200.0 * (0.60 - l[RUN]).powi(2) + 20.0 * (0.60 - l[RUN]);
        }
        // The live training replay rejects any trace that fails its
        // pace gate. Keep infeasible gains far behind feasible ones
        // while the soft terms above still guide the search toward
        // the feasible region.
        if pace_check(&r, false).is_err() {
            score += 1.0e4;
        }
        sum += score;
        worst = worst.max(score);
    }
    sum / traces.len() as f64 + 0.25 * worst
}

fn fit_gains(
    initial: &Params,
    with_cadence: bool,
    score_for: &mut impl FnMut(&Params) -> f64,
) -> Params {
    let mut p = initial.clone();
    let mut score = score_for(&p);
    let mut optical_step = (p.speed_scale * 0.15).max(0.02);
    let mut cadence_step = 0.6;
    // Bounded coordinate descent over nonnegative gains only. All other
    // settings remain fixed and no candidate uses validation observations.
    for _ in 0..5 {
        for _ in 0..2 {
            let mut best = (score, p.clone());
            for (a, b) in [
                (-optical_step, 0.0),
                (optical_step, 0.0),
                (0.0, -cadence_step),
                (0.0, cadence_step),
                (-optical_step, cadence_step),
                (optical_step, -cadence_step),
            ] {
                if !with_cadence && b != 0.0 {
                    continue;
                }
                let mut q = p.clone();
                q.speed_scale = (p.speed_scale + a).clamp(0.05, 20.0);
                q.pace_cadence_weight = (p.pace_cadence_weight + b).clamp(0.0, 3.0);
                let cost = score_for(&q);
                if cost < best.0 {
                    best = (cost, q);
                }
            }
            if best.0 >= score {
                break;
            }
            (score, p) = best;
        }
        optical_step *= 0.5;
        cadence_step *= 0.5;
    }
    p
}

#[derive(Clone, Copy)]
struct TrainingPoint {
    stage: usize,
    used: bool,
    /// First second after entering a running stage, where a classifier that
    /// waits for cadence confirmation loses gameplay responsiveness.
    onset: bool,
    /// Steady part of the stage (not the running onset), used for stance and
    /// effort reference estimates.
    steady: bool,
    /// Exact window graded by `replay()` (`r.second >= warmup[r.stage]`), used
    /// by `classify()` so candidate selection and live training replay agree.
    duty: bool,
    /// Steady gait after the contact filter has settled. Feature normalization
    /// and separation use only settled frames so the transition tail of a
    /// smoothed timing feature cannot widen the walking/running envelopes.
    settled: bool,
    level: f64,
    features: FeaturePoint,
}

fn feature_trace(data: &[Recorded], reference: &Params) -> Vec<TrainingPoint> {
    let mut model = Model::default();
    // Version-3 captures give Speed walk and Run a two-second cue lead before
    // their measurement clock starts. Settle the smoothed contact duty for
    // 1.5 s after the cue, but never before the normal one-second mark.
    let mut lead = [0.0_f64; STAGE_COUNT];
    for r in data {
        if r.second < 0.0 {
            lead[r.stage] = lead[r.stage].max(-r.second);
        }
    }
    data.iter()
        .map(|r| {
            let sample = r.sample_for(reference);
            model.update_at(&sample, reference);
            let (x, y) = model.stick(0.0);
            // Older version-2 captures have no two-second cue lead for Speed
            // walk or Run. Give them the same transition allowance so the
            // first seconds of the prompted stage measure the gait, not the
            // user's change from the previous gait.
            let shift = if matches!(r.stage, BRISK | RUN) {
                (2.0 - lead[r.stage]).max(0.0)
            } else {
                0.0
            };
            let half = STAGES[r.stage].seconds as f64 / 2.0;
            // Run starts with a larger acceleration change than speed walk;
            // keep the first two measured seconds as transition rather than
            // charging a classifier that correctly waits for running support.
            let train_start = if r.stage == RUN {
                2.0 + shift
            } else {
                1.0 + shift
            };
            let train = r.second >= train_start && r.second < half;
            let settled_from = match r.stage {
                RUN => train_start,
                BRISK => 1.0 + shift,
                _ => (1.5 - lead[r.stage]).max(1.0),
            };
            let features = model.classifier_sample(&sample);
            // Grade onset over the first 2 s after entering running so a
            // physically causal first-stride ramp is not charged as a steady
            // classification failure. Independent qualification separately
            // measures sustained duty and first-engagement latency.
            let onset = if r.stage == RUN {
                r.second >= 1.35 + shift && r.second < 3.0 + shift
            } else {
                RUNNING_STAGES.contains(&r.stage)
                    && r.second >= 0.35 + shift
                    && r.second < 2.0 + shift
            };
            TrainingPoint {
                stage: r.stage,
                // Include the running onset in training duty so a classifier
                // that waits for slow cadence confirmation is penalized.
                used: train
                    || (RUNNING_STAGES.contains(&r.stage)
                        && r.second >= 0.35 + shift
                        && r.second < half),
                onset,
                steady: train,
                duty: if r.stage == RUN {
                    r.second >= 2.0 && r.second < half
                } else {
                    train
                },
                settled: train && r.second >= settled_from,
                level: x.hypot(y),
                features,
            }
        })
        .collect()
}

fn feature_values(points: &[TrainingPoint], i: usize, floor: f64, stage: usize) -> Vec<f64> {
    points
        .iter()
        .filter(|p| {
            p.settled
                && p.features.fresh
                && p.features.moving
                && p.stage == stage
                && p.features.x[0].is_some_and(|pace| pace.is_finite() && pace >= floor)
        })
        .filter_map(|p| p.features.x[i].filter(|x| x.is_finite()))
        .collect()
}

/// Separation direction only. Per-perturbation consistency checks care that
/// a feature points the same way in every stress trace, not that one stress
/// trace alone clears the pooled envelope-overlap requirement.
fn feature_direction(points: &[TrainingPoint], i: usize, floor: f64) -> Option<f64> {
    let walk = feature_values(points, i, floor, BRISK);
    let run = feature_values(points, i, floor, RUN);
    if walk.len() < 20 || run.len() < 20 {
        return None;
    }
    let gap = median(&run) - median(&walk);
    (gap.abs() >= 1e-6 && gap.is_finite()).then_some(gap.signum())
}

fn learn_norm(points: &[TrainingPoint], i: usize, floor: f64) -> Option<Norm> {
    let walk = feature_values(points, i, floor, BRISK);
    let run = feature_values(points, i, floor, RUN);
    if walk.len() < 20 || run.len() < 20 {
        return None;
    }
    let a = median(&walk);
    let b = median(&run);
    let gap = (b - a).abs();
    if gap < 1e-6 || !gap.is_finite() {
        return None;
    }
    let direction = (b - a).signum();
    let w: Vec<_> = walk.iter().map(|x| x * direction).collect();
    let r: Vec<_> = run.iter().map(|x| x * direction).collect();
    let w80 = quantile(w.clone(), 0.8);
    let r20 = quantile(r.clone(), 0.2);
    let overlap = w80 - r20;
    if i != 0 && overlap > 0.25 * gap {
        return None;
    }
    let spread = (quantile(walk.clone(), 0.9) - quantile(walk, 0.1))
        .max(quantile(run.clone(), 0.9) - quantile(run, 0.1));
    Some(Norm {
        mid: (a + b) * 0.5,
        scale: gap.max(spread),
        direction,
    })
}

// The live perturbation check requires the full running duty. Keep extra
// headroom against walking activation when ranking training candidates.
const TRAIN_MAX_WALK_SPRINT_DUTY: f64 = 0.06;
const TRAIN_MIN_RUN_SPRINT_DUTY: f64 = MIN_RUN_SPRINT_DUTY;
// Essential floor for a usable starting profile. A candidate between this
// floor and the 0.90 ideal is accepted as "calibrated, fine-tuning
// recommended" rather than discarded, provided walking false activation,
// idle behavior, onset and every other safeguard still pass.
pub(super) const TRAIN_MIN_RUN_SPRINT_FLOOR: f64 = 0.80;
const TRAIN_MIN_ONSET_FLOOR: f64 = 0.50;

#[derive(Default)]
struct Duty {
    frames: [usize; STAGE_COUNT],
    hits: [usize; STAGE_COUNT],
    onset_frames: usize,
    onset_hits: usize,
    wrong_edges: usize,
    idle_sprint: bool,
    idle_levels: Vec<f64>,
}

impl Duty {
    fn fractions(&self) -> (f64, f64) {
        let fraction = |i: usize| self.hits[i] as f64 / self.frames[i].max(1) as f64;
        (
            WALKING_STAGES.into_iter().map(fraction).fold(0.0, f64::max),
            RUNNING_STAGES.into_iter().map(fraction).fold(1.0, f64::min),
        )
    }

    fn failed_gates(&self) -> [bool; 5] {
        let (walk, run) = self.fractions();
        [
            walk > TRAIN_MAX_WALK_SPRINT_DUTY,
            run < TRAIN_MIN_RUN_SPRINT_DUTY,
            self.onset_frames > 0 && (self.onset_hits as f64 / self.onset_frames as f64) < 0.65,
            self.idle_sprint
                || !(0.0..=MAX_IDLE_STICK).contains(&quantile(self.idle_levels.clone(), 0.95)),
            RUNNING_STAGES
                .into_iter()
                .chain(WALKING_STAGES)
                .any(|i| self.frames[i] == 0),
        ]
    }

    /// Gates that protect the user from an unusable profile: ordinary walking
    /// cannot trigger sprint, running must engage most of the time, onset may
    /// not be sluggish, idle/stuck output must stay neutral, and no movement
    /// stage may be missing. Ideal headroom is reported separately.
    fn hard_failed_gates(&self) -> [bool; 5] {
        let (walk, run) = self.fractions();
        [
            walk > TRAIN_MAX_WALK_SPRINT_DUTY,
            run < TRAIN_MIN_RUN_SPRINT_FLOOR,
            self.onset_frames > 0
                && (self.onset_hits as f64 / self.onset_frames as f64) < TRAIN_MIN_ONSET_FLOOR,
            self.idle_sprint
                || !(0.0..=MAX_IDLE_STICK).contains(&quantile(self.idle_levels.clone(), 0.95)),
            RUNNING_STAGES
                .into_iter()
                .chain(WALKING_STAGES)
                .any(|i| self.frames[i] == 0),
        ]
    }
}

/// Raw score quantiles are independent of the decision threshold and
/// state-machine timing. Compute them once per persisted feature mixture.
fn separation_envelope(points: &[TrainingPoint], c: &Classifier) -> (f64, f64) {
    let mut walk = Vec::new();
    let mut run = Vec::new();
    for p in points {
        if !p.used || !p.settled || !p.features.fresh {
            continue;
        }
        let features = p.features;
        let walking = WALKING_STAGES.contains(&p.stage);
        let running = RUNNING_STAGES.contains(&p.stage);
        if !walking && !running {
            continue;
        }
        match c.score(&features) {
            Some(score) => {
                if walking {
                    walk.push(score);
                } else {
                    run.push(score);
                }
            }
            None if running => run.push(f64::NEG_INFINITY),
            None => {}
        }
    }
    // Brief contact edges and stride peaks are filtered by the classifier's
    // own smoothing. Use robust envelope quantiles instead of raw extremes so
    // a single noisy frame does not force a threshold far from the walking
    // envelope and delay every genuine running transition.
    let walk_high = quantile(walk, 0.90);
    let run_low = quantile(run, 0.10);
    (
        if walk_high.is_finite() {
            walk_high
        } else {
            f64::INFINITY
        },
        if run_low.is_finite() {
            run_low
        } else {
            f64::NEG_INFINITY
        },
    )
}

fn classify(points: &[TrainingPoint], c: &Classifier, use_duty_window: bool) -> Duty {
    let mut d = Duty::default();
    let mut state = ClassifierState::default();
    let mut last = usize::MAX;
    for p in points {
        let was = state.active;
        let active = state.update(&p.features, c);
        if if use_duty_window { p.duty } else { p.steady } {
            d.frames[p.stage] += 1;
            d.hits[p.stage] += usize::from(active);
        }
        if p.used {
            if p.onset {
                d.onset_frames += 1;
                d.onset_hits += usize::from(active);
            }
            if p.stage == last
                && MOVEMENT_STAGES.contains(&p.stage)
                && wrong_sprint_edge(RUNNING_STAGES.contains(&p.stage), was, active)
            {
                d.wrong_edges += 1;
            }
            if p.stage == STILL || (p.stage == STOP && !p.features.moving) {
                // A sprint may still be winding down while the body is braking
                // into the stop stage. Once motion has stopped, any activity or
                // stick output is a false activation.
                d.idle_levels.push(p.level);
                if active {
                    d.idle_sprint = true;
                }
            }
        }
        last = p.stage;
    }
    d
}

fn persist_classifier(p: &mut Params, c: &Classifier, reference_scale: f32) {
    p.sprint_reference_scale = reference_scale;
    p.sprint_classifier_cut = c.cut as f32;
    p.sprint_classifier_release = c.release as f32;
    p.sprint_classifier_delay = c.delay as f32;
    p.sprint_classifier_floor = c.floor as f32;
    p.sprint_entry_peak = c.entry_peak as f32;
    for (i, keys) in FEATURE_KEYS.iter().enumerate() {
        let n = c.norm[i].unwrap_or(Norm {
            mid: 0.0,
            scale: 1.0,
            direction: 1.0,
        });
        for (key, value) in keys.iter().zip([
            n.mid as f32,
            n.scale as f32,
            n.direction as f32,
            c.weights[i] as f32,
        ]) {
            p.set(key, value);
        }
    }
    p.sprint_classifier_enabled = 1.0;
}

// Evaluate the persisted threshold, including rounding at the margins.
// Retain the original search when it has coverage. A narrow feasible
// interval can fall entirely between two adjacent grid points.
fn contact_cutoffs(walk_high: f64, run_low: f64) -> impl DoubleEndedIterator<Item = f64> {
    let eligible = move |cut: &f64| {
        let stored = f64::from(*cut as f32);
        stored - walk_high >= 0.10 && stored <= run_low
    };
    let grid = [
        -0.60, -0.55, -0.50, -0.45, -0.40, -0.35, -0.30, -0.25, -0.20, -0.15, -0.10, -0.05, 0.0,
        0.05, 0.10, 0.15, 0.20, 0.25, 0.30, 0.35, 0.40, 0.45, 0.50, 0.55, 0.60,
    ];
    let mut out: Vec<f64> = grid.iter().copied().filter(&eligible).collect();
    if out.is_empty() {
        let midpoint = ((walk_high + 0.10 + run_low) * 0.5).clamp(-0.60, 0.60);
        if eligible(&midpoint) {
            out.push(midpoint);
        }
    }
    out.into_iter()
}

fn contact_cutoffs_with_mode(walk_high: f64, run_low: f64) -> Vec<(f64, bool)> {
    let mut out: Vec<_> = contact_cutoffs(walk_high, run_low).collect();
    let relaxed = out.is_empty();
    if relaxed {
        // The rigid 0.10 static headroom can disappear on one stress trace
        // even when the live state machine still separates walk and run. Try
        // nearby cuts and let the actual walking-duty, idle, running-duty and
        // onset gates decide; a cut that could false-trigger is still rejected.
        let mid = ((walk_high + run_low) * 0.5).clamp(-0.60, 0.60);
        let low = walk_high.min(run_low) - 0.15;
        let high = walk_high.max(run_low) + 0.15;
        out = (-12..=12)
            .map(|n| f64::from(n) / 20.)
            .filter(|cut| *cut >= low && *cut <= high)
            .chain(std::iter::once(mid))
            .collect();
        out.sort_by(f64::total_cmp);
        out.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    }
    out.into_iter().map(|cut| (cut, relaxed)).collect()
}

/// Count each completed stance once, independent of the number of HID
/// snapshots between contacts. Only use this ordering
/// when the nominal training half actually demonstrates it on both feet.
fn stance_limits(points: &[TrainingPoint], allow_used_run: bool) -> Option<([f64; 2], [f64; 2])> {
    let mut run_limit = [0.; 2];
    let mut sprint_limit = [0.; 2];
    for side in 0..2 {
        let durations = |stage, include_used: bool| {
            let mut seen = std::collections::BTreeMap::new();
            for p in points.iter().filter(|p| {
                (p.steady || (include_used && p.used)) && p.stage == stage && p.features.fresh
            }) {
                if !p.features.interrupted[side]
                    && let Some((at, value)) = p.features.stance[side]
                {
                    seen.insert(at, value);
                }
            }
            // Do not use the previous Run slide as a Sprint example.
            if stage == SPRINT
                && let Some(first) = points.iter().find(|p| p.stage == stage && p.steady)
            {
                seen.retain(|end, duration| {
                    end.saturating_duration_since(first.features.t)
                        .as_secs_f64()
                        >= *duration
                });
            }
            seen.into_values().collect::<Vec<_>>()
        };
        let walk = durations(BRISK, false);
        let mut run = durations(RUN, false);
        // Older v2 captures without a Run cue lead leave only 1 s in `steady`
        // (4.0..5.0 s). When that yields fewer than 3 completed stances, fall
        // back to `used` (which still skips the first 2.35 s after the cue).
        if allow_used_run && run.len() < 3 {
            run = durations(RUN, true);
        }
        let sprint = durations(SPRINT, false);
        if walk.len().min(run.len()).min(sprint.len()) < 3 {
            return None;
        }
        let upper = quantile(run.clone(), 0.75);
        if upper >= median(&walk) || median(&sprint) >= median(&run) {
            return None;
        }
        run_limit[side] = upper;
        sprint_limit[side] = (median(&sprint) + median(&run)) / 2.;
    }
    Some((run_limit, sprint_limit))
}

/// Estimate support independently on each side. Ignore partial cycles at
/// stage boundaries and do not count the same completed slide twice.
fn effort_duty(points: &[TrainingPoint]) -> Option<[f64; 2]> {
    let mut limits = [0.; 2];
    for (side, limit) in limits.iter_mut().enumerate() {
        let typical = |stage| {
            let mut cycles = std::collections::BTreeMap::new();
            for p in points
                .iter()
                .filter(|p| p.stage == stage && p.steady && p.features.fresh && p.features.moving)
            {
                if let (Some((end, _)), Some(duty)) =
                    (p.features.stance[side], p.features.cycle_duty[side])
                    && !p.features.interrupted[side]
                    && end == p.features.t
                    && duty > 0.
                    && duty < 1.
                {
                    cycles.insert(end, duty);
                }
            }
            (cycles.len() >= 3).then(|| median(&cycles.into_values().collect::<Vec<_>>()))
        };
        let run = typical(RUN)?;
        let sprint = typical(SPRINT)?;
        if sprint >= run {
            return None;
        }
        *limit = (run + sprint) / 2.;
    }
    Some(limits)
}

/// Independent of the Speed Walk/Run cadence feature. A faster cadence
/// does not consistently distinguish Run from Sprint for every user.
/// Give each update one vote, irrespective of the number of snapshots.
fn effort_cadence(points: &[TrainingPoint]) -> Option<f64> {
    let values = |stage| {
        let mut hz: Vec<_> = points
            .iter()
            .filter(|p| p.stage == stage && p.steady && p.features.fresh && p.features.moving)
            .filter_map(|p| p.features.x[1].filter(|x| x.is_finite()))
            .collect();
        hz.dedup();
        hz
    };
    let run = values(RUN);
    let sprint = values(SPRINT);
    if run.len().min(sprint.len()) < 4
        || quantile(run.clone(), 0.75) >= quantile(sprint.clone(), 0.25)
    {
        return None;
    }
    Some((median(&run) + median(&sprint)) / 2.)
}

// One vote per nominal capture. Perturbations test the classifier but
// cannot supply independent evidence about foot timing.
fn session_median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut v: Vec<_> = values.collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some((v[v.len() / 2] + v[(v.len() - 1) / 2]) * 0.5)
}

fn shoe_medians(values: impl Iterator<Item = [f64; 2]>) -> Option<[f64; 2]> {
    let v: Vec<_> = values.collect();
    Some([
        session_median(v.iter().map(|x| x[0]))?,
        session_median(v.iter().map(|x| x[1]))?,
    ])
}

/// Select only auxiliary evidence with consistent separation direction across
// every training perturbation. Training uses the same classifier state machine
// and persisted f32 coefficients as live movement.
fn fit_classifier(
    sessions: &[&[Vec<TrainingPoint>]],
    pace: &Params,
    reference_scale: f32,
) -> Option<Params> {
    let nominal: Vec<_> = sessions.iter().map(|g| g.first()).collect::<Option<_>>()?;
    let traces: Vec<_> = sessions.iter().flat_map(|g| g.iter()).collect();
    let pooled: Vec<_> = traces.iter().flat_map(|t| t.iter().copied()).collect();
    let walk: Vec<_> = pooled
        .iter()
        .filter(|p| p.used && p.stage == WALK && p.features.fresh)
        .filter_map(|p| p.features.x[0])
        .collect();
    let floor = median(&walk) * 0.8;
    if !floor.is_finite() {
        return None;
    }
    let mut norm = std::array::from_fn(|i| learn_norm(&pooled, i, floor));
    if norm[0].is_none() {
        eprintln!("Classifier training lacks distinct fresh speed medians for Speed walk and Run");
        return None;
    }
    for (i, n) in norm.iter_mut().enumerate().skip(1) {
        if let Some(v) = *n {
            let bad = traces.iter().enumerate().find(|(_, t)| {
                feature_direction(t, i, floor).is_none_or(|direction| direction != v.direction)
            });
            if let Some((ti, _)) = bad {
                if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
                    eprintln!(
                        "NORM f{i} disabled by trace {ti}: pooled={v:?} local={:?}",
                        feature_direction(traces[ti], i, floor)
                    );
                }
                *n = None;
            }
        }
    }
    if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
        eprintln!("NORM pooled {norm:?}");
        for (ti, trace) in traces.iter().enumerate() {
            print!("TRACE {ti}");
            for i in 0..4 {
                let w = feature_values(trace, i, floor, BRISK);
                let r = feature_values(trace, i, floor, RUN);
                if w.is_empty() || r.is_empty() {
                    print!(" f{i}=none");
                } else {
                    print!(
                        " f{i}=({:.3},{:.3})->({:.3},{:.3})",
                        quantile(w.clone(), 0.10),
                        median(&w),
                        quantile(r.clone(), 0.10),
                        median(&r)
                    );
                }
            }
            eprintln!();
        }
    }
    // Relative weights only change the score average; keep every stored
    // coefficient within the persisted validity range (0..=2).
    let weights = [
        [1., 0., 0., 0.],
        [1., 1., 0., 0.],
        [1., 2., 0., 0.],
        [0.5, 1., 0., 0.],
        [0.33, 1., 0., 0.],
        [1., 0., 1., 0.],
        [1., 0., 0., 1.],
        [1., 1., 1., 0.],
        [1., 1., 0., 1.],
        [1., 0., 1., 1.],
        [1., 1., 1., 1.],
        [0.5, 1., 1., 0.5],
        [0.5, 0.5, 1., 1.],
        [0.5, 0., 0.5, 1.],
        [0.4, 1., 0., 0.4],
        // Speed-dominant mixtures keep onset fast while cadence/stride
        // evidence breaks optical-speed overlap under load variation.
        [2., 1., 0., 0.],
        [1., 0.5, 0., 0.],
        [2., 0.5, 0., 0.],
        [2., 1., 1., 0.],
        [2., 1., 0., 1.],
        [1., 2., 0., 1.],
        [0.5, 2., 0., 0.5],
        [1., 1., 0., 2.],
        [0.5, 0.5, 0., 1.],
        [1., 0., 0., 1.],
        [1., 0., 0., 2.],
        [0.5, 1., 0., 1.],
        [1., 1., 0., 0.5],
        [1., 2., 0., 0.5],
        [0.5, 0.5, 0., 0.5],
        [0.5, 1., 0., 2.],
        [0.25, 1., 0., 1.],
        // Full-dish slides can lower optical speed even as support falls.
        // Let consistent timing evidence compete on the same separation,
        // onset, duty and idle gates as the amplitude-led candidates.
        [1., 0., 2., 0.],
        [0.5, 0., 2., 0.],
        [0.5, 0.5, 2., 0.],
        [0., 1., 1., 0.],
        [0., 1., 2., 0.],
        [0., 0., 1., 0.],
    ];
    let mut used = Vec::new();
    let mut best: Option<((usize, usize, usize, f64), Params)> = None;
    let mut best_gap = f64::NEG_INFINITY;
    let mut eligible = 0;
    let mut failures = [0usize; 5];
    let single_session = sessions.len() == 1;
    let references: Vec<_> = nominal
        .iter()
        .filter_map(|t| stance_limits(t, single_session))
        .collect();
    let limits = shoe_medians(references.iter().map(|p| p.0))
        .zip(shoe_medians(references.iter().map(|p| p.1)));
    let duty = shoe_medians(nominal.iter().filter_map(|t| effort_duty(t))).unwrap_or_default();
    let effort_hz = session_median(nominal.iter().filter_map(|t| effort_cadence(t)));
    if std::env::var_os("KATWALK_CAL_DIAG").is_some() {
        eprintln!("Per-shoe Run and Sprint stance references (seconds): {limits:?}");
    }
    for mut w in weights {
        // Stride displacement is a trailing median of recent steps. After a
        // confirmed stop it starts again from short early steps, and the
        // calibration prompts have no stop/restart stage. Do not let a fitted
        // threshold depend on a feature that is still refilling when running
        // resumes.
        if w[3] > 0. {
            continue;
        }
        for i in 0..4 {
            if norm[i].is_none() {
                w[i] = 0.0;
            }
        }
        // Cadence is a timing confirmation, not a standalone gait detector.
        // It lags optical/support onset; require another normalized feature.
        if w == [0.; 4]
            || (w[1] > 0. && w[0] == 0. && w[2] == 0. && w[3] == 0.)
            || used.contains(&w)
        {
            continue;
        }
        used.push(w);
        let mut template = pace.clone();
        persist_classifier(
            &mut template,
            &Classifier {
                effort_duty: [0.; 2],
                effort_hz: 0.,
                run_stance: [0.; 2],
                sprint_stance: [0.; 2],
                norm,
                weights: w,
                cut: 0.,
                release: 0.15,
                delay: 0.08,
                floor,
                // Contact/timing-led fallbacks use time confirmation in the
                // state machine, not an amplitude peak that shrinks when shoe
                // gain or running amplitude is lower.
                entry_peak: 0.,
            },
            reference_scale,
        );
        if w[2] > 0.
            && norm[2].is_some_and(|n| n.direction < 0.)
            && let Some((run, sprint)) = limits
        {
            [template.sprint_duty_left, template.sprint_duty_right] = duty.map(|v| v as f32);
            template.sprint_effort_hz = effort_hz.unwrap_or_default() as f32;
            [template.run_stance_left, template.run_stance_right] = run.map(|v| v as f32);
            [template.sprint_stance_left, template.sprint_stance_right] = sprint.map(|v| v as f32);
        }
        let Some(scoring) = Classifier::from_params(&template) else {
            continue;
        };
        let mut walk_high = f64::NEG_INFINITY;
        let mut run_low = f64::INFINITY;
        let mut walk_at = usize::MAX;
        let mut run_at = usize::MAX;
        for (ti, trace) in traces.iter().enumerate() {
            let (tw, tr) = separation_envelope(trace, &scoring);
            if tw > walk_high {
                walk_high = tw;
                walk_at = ti;
            }
            if tr < run_low {
                run_low = tr;
                run_at = ti;
            }
        }
        if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
            eprintln!(
                "TEMPLATE w={w:?} wh={walk_high:.4}@{walk_at} rl={run_low:.4}@{run_at} gap={:.4}",
                run_low - walk_high
            );
        }
        best_gap = best_gap.max(run_low - walk_high);
        // Examine every cutoff that clears the envelope margins. The duty
        // replay tests the actual classifier state machine, so a lower cutoff
        // can be needed for running onset even when the highest grid cutoff
        // clears the static envelopes; walking duty keeps it honest.
        for (cut, relaxed_cut) in contact_cutoffs_with_mode(walk_high, run_low) {
            let persisted_cut = f64::from(cut as f32);
            let walk_margin = persisted_cut - walk_high;
            let run_margin = run_low - persisted_cut;
            eligible += 1;
            // Search the values the runtime state machine actually applies
            // (its noise margins are part of the classifier contract).
            for (release, delay) in [
                (0.15, 0.08),
                (0.25, 0.08),
                (0.35, 0.08),
                (0.15, 0.12),
                (0.25, 0.12),
                (0.15, 0.20),
                (0.25, 0.20),
                (0.35, 0.12),
            ] {
                let mut params = template.clone();
                params.sprint_classifier_cut = cut as f32;
                params.sprint_classifier_release = release as f32;
                params.sprint_classifier_delay = delay as f32;
                let Some(c) = Classifier::from_params(&params) else {
                    continue;
                };
                // Every perturbation must qualify. Stop evaluating a failed
                // candidate as soon as a single trace rules it out.
                let Some(ds) = traces
                    .iter()
                    .enumerate()
                    .map(|(ti, t)| {
                        let d = classify(t, &c, single_session);
                        let failed = d.failed_gates();
                        let hard = d.hard_failed_gates();
                        if hard.contains(&true) || (ti==0 && d.fractions().1 < MIN_RUN_SPRINT_DUTY) {
                            if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
                                eprintln!(
                                    "FAIL ti={ti} w={w:?} cut={cut:.3} rel={release} delay={delay} failed={failed:?} hard={hard:?} frac={:?} onset={}/{}",
                                    d.fractions(),
                                    d.onset_hits,
                                    d.onset_frames
                                );
                            }
                            for (count, failed) in failures.iter_mut().zip(failed) {
                                *count += usize::from(failed);
                            }
                            None
                        } else {
                            Some(d)
                        }
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                let ideal = ds.iter().all(|d| !d.failed_gates().contains(&true));
                let worst = ds
                    .iter()
                    .map(|d| {
                        let (w, r) = d.fractions();
                        10.0 * w + 6.0 * (1.0 - r)
                    })
                    .fold(0.0, f64::max);
                let mean = ds
                    .iter()
                    .map(|d| {
                        let (w, r) = d.fractions();
                        10.0 * w + 6.0 * (1.0 - r)
                    })
                    .sum::<f64>()
                    / ds.len() as f64;
                // Prefer a threshold with generous walking headroom; a
                // candidate that only clears the minimum margin is fragile to
                // unseen stride and load variation.
                // Walking headroom matters more than a small onset gain:
                // unseen gait variation can lower contact duty in one session.
                let overlap_penalty =
                    6.0 * (0.30 - walk_margin).max(0.0) + 1.0 * (0.05 - run_margin).max(0.0);
                let onset_cost = ds
                    .iter()
                    .map(|d| {
                        if d.onset_frames == 0 {
                            0.0
                        } else {
                            1.0 - d.onset_hits as f64 / d.onset_frames as f64
                        }
                    })
                    .fold(0.0_f64, f64::max);
                // When training loss ties, prefer the optical-speed-dominant
                // mixture: speed responds faster than cadence and stays above
                // the threshold longer through running speed troughs.
                let tie_break = if w[0] > 0.0 && w[1] >= w[0] {
                    1.0e-5
                } else {
                    0.0
                };
                // A pooled midpoint is less reliable on an unseen session.
                // Prefer a full half-separation of walking headroom and
                // discourage entry on the walking side of the pooled centre.
                let transfer_penalty = if sessions.len() > 1 {
                    6.0 * (0.5 - walk_margin).max(0.) + 4.0 * (-cut).max(0.)
                } else {
                    0.
                };
                let cost = mean
                    + transfer_penalty
                    + 0.5 * worst
                    + 0.05 * delay
                    + 0.03 * cut
                    + overlap_penalty
                    + 4.0 * onset_cost
                    + tie_break
                    + 0.0005 * w.iter().filter(|&&x| x > 0.0).count() as f64;
                // All candidates here have passed the essential safety gates.
                // Prefer ideal candidates first (preserving the old selection),
                // then uninterrupted gaits and the existing loss.
                let rank = (
                    usize::from(!ideal),
                    usize::from(relaxed_cut),
                    ds.iter().map(|d| d.wrong_edges).sum::<usize>(),
                    cost,
                );
                if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
                    eprintln!(
                        "CAND w={w:?} cut={persisted_cut:.4} rel={release} delay={delay} ideal={ideal} relaxed={relaxed_cut} rank=({},{},{},{:.4}) cost={cost:.4} wrong={} onset={:.3}",
                        rank.0, rank.1, rank.2, rank.3, rank.2, onset_cost
                    );
                }
                if best.as_ref().is_none_or(|(v, _)| rank < *v) {
                    best = Some((rank, params));
                }
            }
        }
        // Try every timing-led fallback; ranking below selects the best one
        // that passes all training stresses.
    }
    if best.is_none() {
        eprintln!(
            "Classifier training across {} traces and {} feature/peak combinations (speed, cadence, contact, stride available {:?}): best running p10 minus walking p90 {best_gap:.3} (need ≥0.100), {eligible} cuts cleared margins, none qualified. First failing trace counts [walk, run, onset, idle, missing] {failures:?}",
            traces.len(),
            used.len(),
            norm.map(|n| n.is_some())
        );
    }
    best.map(|(_, p)| p)
}

fn sustained_run_duty(r: &Replay) -> f64 {
    let mut frames = 0usize;
    let mut active = 0usize;
    // training_traces repeats the training half. Its second copy has
    // another acceleration ramp, not a sustained Run or Sprint.
    let has_lead = r
        .timeline
        .iter()
        .any(|&(stage, t, _)| stage == RUN && t < 0.);
    for &(stage, second, sprinting) in &r.timeline {
        let local = second % (STAGES[stage].seconds as f64 / 2.);
        let start = if !has_lead && stage == RUN { 2. } else { 1. };
        if RUNNING_STAGES.contains(&stage) && local >= start {
            frames += 1;
            active += usize::from(sprinting);
        }
    }
    if frames == 0 {
        1.0
    } else {
        active as f64 / frames as f64
    }
}

fn training_quality(traces: &[Vec<Recorded>], p: &Params) -> Option<f64> {
    let mut score = 0.0;
    for (ti, t) in traces.iter().enumerate() {
        let r = replay(t, p);
        if let Err(error) = pace_check_inner(&r, false, ti != 0) {
            if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
                eprintln!("TRAIN_QUALITY ti={ti} pace_check failed: {error}");
            }
            return None;
        }
        let (walk, run) = sprint_duty(&r, false);
        let stop_tail = {
            let stick = &r.train[STOP].stick;
            let keep = (stick.len() / 10).max(1).min(stick.len());
            &stick[stick.len() - keep..]
        };
        if walk > TRAIN_MAX_WALK_SPRINT_DUTY
            || run < TRAIN_MIN_RUN_SPRINT_FLOOR
            || r.train[STILL].sprint.iter().any(|&v| v)
            || r.train[STOP]
                .sprint
                .iter()
                .zip(&r.train[STOP].moving)
                .any(|(&s, &m)| s && !m)
            || stop_tail.iter().any(|&v| v > MAX_IDLE_STICK)
        {
            if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
                if ti == 0 {
                    for stage in [RUN, SPRINT] {
                        let mut per_sec = std::collections::BTreeMap::<i64, (usize, usize)>::new();
                        for &(s, second, sprinting) in &r.timeline {
                            if s == stage && second >= 0.0 {
                                let e = per_sec.entry(second.floor() as i64).or_default();
                                e.0 += 1;
                                e.1 += usize::from(sprinting);
                            }
                        }
                        let line: Vec<_> = per_sec
                            .into_iter()
                            .map(|(sec, (n, a))| format!("{sec}:{:.2}", a as f64 / n.max(1) as f64))
                            .collect();
                        eprintln!("LIVE_SECONDS stage={stage} {}", line.join(" "));
                    }
                }
                let frac = |stage: usize| {
                    let p = &r.train[stage];
                    p.sprint.iter().filter(|&&b| b).count() as f64 / p.sprint.len().max(1) as f64
                };
                eprintln!(
                    "TRAIN_QUALITY ti={ti} walk={walk:.4} run={run:.4} run_stage={:.4} sprint_stage={:.4} still_sprint={} stop_moving_sprint={} stop_tail_max={:.3}",
                    frac(RUN),
                    frac(SPRINT),
                    r.train[STILL].sprint.iter().any(|&v| v),
                    r.train[STOP]
                        .sprint
                        .iter()
                        .zip(&r.train[STOP].moving)
                        .any(|(&s, &m)| s && !m),
                    stop_tail.iter().copied().fold(0.0_f64, f64::max)
                );
            }
            return None;
        }
        score += loss(&r) + 3.0 * walk + (1.0 - run);
    }
    Some(score / traces.len() as f64)
}

pub(super) fn fit_candidate(
    traces: &[Vec<Recorded>],
    reference: &Params,
    has_legacy: bool,
) -> Option<Params> {
    let (gate, floor) = match pace_features(traces, reference) {
        Some(v) => v,
        None => {
            eprintln!("Learned fit skipped: pace features unavailable");
            return None;
        }
    };
    let mut initial = reference.clone();
    initial.pace_cadence_gate = gate;
    initial.pace_cadence_floor = floor;
    let fine_limits: Vec<_> = traces
        .iter()
        .map(|t| (replay(t, reference).levels(false)[FINE] - STAGES[FINE].target).abs())
        .collect();
    // Both searches vary only these two f32 gains. A clamped cadence
    // change often revisits the same optical candidate, which would
    // otherwise replay every perturbed trace again. Keep the cache local
    // to this capture and this exact set of reference parameters.
    let mut costs = std::collections::BTreeMap::new();
    let mut score_for = |p: &Params| {
        let key = (p.speed_scale.to_bits(), p.pace_cadence_weight.to_bits());
        *costs
            .entry(key)
            .or_insert_with(|| pace_score(traces, p, &fine_limits))
    };
    let optical = fit_gains(&initial, false, &mut score_for);
    let two = fit_gains(&optical, true, &mut score_for);
    // Keep the fitted optical gain even when cadence assistance adds no
    // benefit. Discarding it for the raw reference left walking stages such as
    // Shuffle far above their targets while only sprint behavior improved.
    let pace = two;
    // Preserve a meaningful manual threshold. Where the optical legacy model
    // could not supply one, use its training brisk envelope for the manual
    // fallback. Compute it before the feature traces: the live reference model
    // still reads this field in its quiet-stop latch even when the classifier
    // decides sprint. Offline and live features must see the same value.
    let manual_fallback = (!has_legacy).then(|| {
        let upper = traces
            .iter()
            .map(|t| {
                let r = replay(t, reference);
                WALKING_STAGES
                    .into_iter()
                    .map(|i| quantile(r.train[i].speed.clone(), 0.90))
                    .fold(0.0, f64::max)
            })
            .fold(0.0, f64::max);
        (upper / SPRINT_RELEASE_RATIO).clamp(1.0, 8.0) as f32
    });
    // The classifier's reference optical stream must match the runtime shadow
    // exactly: same pace dynamics, fixed reference optical gain, no cadence
    // boost, no classifier, and the same quiet-stop amplitude gate. The manual
    // reference threshold must be set before we extract any features.
    let shadow_threshold = manual_fallback.unwrap_or(pace.sprint_threshold);
    let mut shadow = pace.clone();
    shadow.speed_scale = reference.speed_scale;
    shadow.pace_cadence_weight = 0.0;
    shadow.sprint_classifier_enabled = 0.0;
    shadow.sprint_reference_scale = 0.0;
    shadow.sprint_threshold = shadow_threshold;
    let features: Vec<_> = traces.iter().map(|t| feature_trace(t, &shadow)).collect();
    let mut params = match fit_classifier(&[&features], &pace, reference.speed_scale) {
        Some(v) => v,
        None => {
            eprintln!("Learned fit skipped: no classifier qualified on training data");
            return None;
        }
    };
    if let Some(threshold) = manual_fallback {
        params.sprint_threshold = threshold;
    }
    if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
        eprintln!(
            "LEARNED pace scale={:.4} cadw={:.4} refscale={:.4} floor={:.4} weights=[{:.2},{:.2},{:.2},{:.2}] cut={:.4} rel={:.3} delay={:.3}",
            params.speed_scale,
            params.pace_cadence_weight,
            params.sprint_reference_scale,
            params.sprint_classifier_floor,
            params.sprint_speed_weight,
            params.sprint_cadence_weight,
            params.sprint_contact_weight,
            params.sprint_stride_weight,
            params.sprint_classifier_cut,
            params.sprint_classifier_release,
            params.sprint_classifier_delay,
        );
        if let Some(c) = Classifier::from_params(&params) {
            for (ti, trace) in features.iter().enumerate().take(3) {
                let d = classify(trace, &c, true);
                eprintln!(
                    "FEATURE_DUTY ti={ti} frac={:?} onset={}/{}",
                    d.fractions(),
                    d.onset_hits,
                    d.onset_frames
                );
            }
        }
    }
    // The feature-only search is an optimization, not an acceptance bypass.
    // Require actual live-model replay to pass every training stress case.
    let _quality = match training_quality(traces, &params) {
        Some(v) => v,
        None => {
            eprintln!("Learned fit skipped: learned profile failed live training replay");
            return None;
        }
    };
    // Never accept a profile that loses sprint consistency against the
    // known-good reference movement on the captured validation movements.
    // Presence of a fit is not enough; the independent duty must not worsen.
    for t in traces {
        // Compare steady running engagement, not the physical first-stride
        // transition latency which is graded separately during qualification.
        let candidate_run = sustained_run_duty(&replay(t, &params));
        let reference_run = sustained_run_duty(&replay(t, reference));
        if candidate_run + 0.05 < reference_run {
            eprintln!(
                "Learned fit skipped: sustained run sprint duty {:.3} below reference {:.3}",
                candidate_run, reference_run
            );
            return None;
        }
    }
    // Prefer the learned per-user classifier whenever it passes every training
    // and live replay gate. A legacy threshold can have a lower steady-state
    // loss while having less margin during turns, fatigue and transitions.
    let _ = has_legacy;
    Some(params)
}

#[cfg(test)]
mod contact_tests {
    use super::*;

    #[test]
    fn contact_cutoff_stays_above_walking_and_below_running_envelopes() {
        let contact_cutoff = |walk, run| contact_cutoffs(walk, run).next_back();
        let cut = contact_cutoff(-0.09, 0.03).unwrap();
        assert!((cut - 0.02).abs() < 1e-8);
        assert_eq!(contact_cutoff(0.61, 0.8), None);
        // Placed close to the running envelope when the walking envelope
        // leaves room (17:15-like capture).
        assert_eq!(contact_cutoff(-0.266, 0.110), Some(0.10));
        // Allowed below the old fixed +0.10 floor when the walking envelope
        // is lower; this lets the contact fallback qualify on 11:28-like data.
        assert_eq!(contact_cutoff(-0.193, -0.035), Some(-0.05));
        // No cutoff can keep the required walking margin and stay below run.
        assert_eq!(contact_cutoff(-0.10, -0.05), None);
        assert_eq!(contact_cutoff(0.05, 0.10), None);
    }

    #[test]
    fn timing_pool_preserves_sides_and_ignores_session_order() {
        let sessions = [[0.3, 0.5], [0.4, 0.45], [0.32, 0.48]];
        assert_eq!(shoe_medians(sessions.into_iter()), Some([0.32, 0.48]));
        assert_eq!(shoe_medians(sessions.into_iter().rev()), Some([0.32, 0.48]));
        assert_eq!(shoe_medians([].into_iter()), None);
    }

    #[test]
    fn lower_optical_sprint_requires_reliable_support_evidence() {
        let mut points = Vec::new();
        let start = Instant::now();
        for stage in CAPTURE_ORDER {
            let (pace, support) = match stage {
                STILL | STOP => (0., 2.),
                BRISK => (3., 1.4),
                RUN => (4., 1.15),
                // Faster alternation, less contact and much lower optical counts.
                SPRINT => (1.5, 1.0),
                _ => (1., 1.5),
            };
            for i in 0..500 {
                points.push(TrainingPoint {
                    stage,
                    used: true,
                    steady: i >= 100,
                    duty: i >= 100,
                    settled: i >= 100,
                    onset: RUNNING_STAGES.contains(&stage) && i < 200,
                    level: pace / 5.,
                    features: FeaturePoint {
                        interrupted: [false; 2],
                        cycle_duty: [None; 2],
                        stance: [None; 2],
                        peak: pace,
                        t: start + Duration::from_millis(points.len() as u64 * 10),
                        x: [Some(pace), None, Some(support), None],
                        moving: pace > 0.,
                        fresh: true,
                    },
                });
            }
        }
        let profile = Params::default();
        let params = fit_classifier(&[&[points.clone()]], &profile, 1.).unwrap();
        assert!(params.sprint_contact_weight > params.sprint_speed_weight);
        let mut ambiguous = points.clone();
        for p in &mut ambiguous {
            p.features.x[2] = Some(1.2);
        }
        assert!(fit_classifier(&[&[points, ambiguous]], &profile, 1.).is_none());
    }
}

/// Diagnostic only. A fold with no qualified classifier is an abstention,
/// never a pass. Fit solely on other sessions' reconstructed first halves.
#[test]
#[ignore = "requires KATWALK_GAIT_CAPTURES containing complete guided captures"]
fn gait_leave_one_session_out() {
    let mut paths: Vec<_> = std::env::split_paths(
        &std::env::var_os("KATWALK_GAIT_CAPTURES").expect("colon-separated capture paths"),
    )
    .collect();
    paths.sort();
    paths.dedup();
    assert!(paths.len() >= 2);
    let reference = Params {
        pace_model: 1.,
        paired_steering: 1.,
        deadzone: 90.,
        ..Params::default()
    };
    let runs: Vec<_> = paths
        .iter()
        .map(|path| load_saved(path).unwrap().0)
        .collect();
    let traces: Vec<_> = runs
        .iter()
        .map(|run| {
            assert!(run.fault.is_none());
            training_traces(&run.samples)
                .iter()
                .map(|trace| feature_trace(trace, &reference))
                .collect::<Vec<_>>()
        })
        .collect();
    for held in 0..=runs.len() {
        let groups: Vec<_> = traces
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != held)
            .map(|(_, g)| g.as_slice())
            .collect();
        let label = paths
            .get(held)
            .map_or_else(|| "combined".to_string(), |p| p.display().to_string());
        let Some(profile) = fit_classifier(&groups, &reference, reference.speed_scale) else {
            eprintln!("LOSO {label} abstained");
            continue;
        };
        if std::env::var_os("KATWALK_FIT_DIAG").is_some() {
            eprintln!(
                "LOSO profile {label}: floor={:.3} weights={:?} cut={:.3} rel={:.2} delay={:.2} refscale={:.3} enabled={:.1} thresh={:.3}",
                profile.sprint_classifier_floor,
                [
                    profile.sprint_speed_weight,
                    profile.sprint_cadence_weight,
                    profile.sprint_contact_weight,
                    profile.sprint_stride_weight
                ],
                profile.sprint_classifier_cut,
                profile.sprint_classifier_release,
                profile.sprint_classifier_delay,
                profile.sprint_reference_scale,
                profile.sprint_classifier_enabled,
                profile.sprint_threshold,
            );
        }
        for (i, run) in runs
            .iter()
            .enumerate()
            .filter(|(i, _)| *i == held || held == runs.len())
        {
            let (walk, run) = sprint_duty(&replay(&run.samples, &profile), true);
            eprintln!(
                "LOSO {label} evaluation {} walk={walk:.4} run={run:.4}",
                paths[i].display()
            );
        }
    }
}

#[cfg(test)]
fn stage_values(points: &[TrainingPoint], stage: usize, i: usize) -> Vec<f64> {
    points
        .iter()
        .filter(|p| p.steady && p.stage == stage && p.features.fresh && p.features.moving)
        .filter_map(|p| p.features.x[i].filter(|x| x.is_finite()))
        .collect()
}

#[cfg(test)]
fn diagnostic_features() -> (Vec<String>, Vec<Vec<Vec<TrainingPoint>>>) {
    let mut paths: Vec<_> = std::env::split_paths(
        &std::env::var_os("KATWALK_GAIT_CAPTURES").expect("colon-separated capture paths"),
    )
    .collect();
    paths.sort();
    paths.dedup();
    let reference = Params {
        pace_model: 1.,
        paired_steering: 1.,
        deadzone: 90.,
        ..Params::default()
    };
    let mut labels = Vec::new();
    let mut all = Vec::new();
    for path in paths {
        let (run, _) = load_saved(&path).unwrap();
        let traces = training_traces(&run.samples);
        labels.push(path.display().to_string());
        all.push(
            traces
                .iter()
                .map(|trace| feature_trace(trace, &reference))
                .collect(),
        );
    }
    (labels, all)
}

#[cfg(test)]
fn diagnostic_norms(traces: &[&Vec<TrainingPoint>]) -> [Option<Norm>; 4] {
    let pooled: Vec<_> = traces.iter().flat_map(|t| t.iter().copied()).collect();
    let walk: Vec<_> = pooled
        .iter()
        .filter(|p| p.used && p.stage == WALK && p.features.fresh)
        .filter_map(|p| p.features.x[0])
        .collect();
    let floor = median(&walk) * 0.8;
    let mut norm = std::array::from_fn(|i| learn_norm(&pooled, i, floor));
    for (i, n) in norm.iter_mut().enumerate().skip(1) {
        if let Some(v) = *n
            && traces
                .iter()
                .any(|t| learn_norm(t, i, floor).is_none_or(|local| local.direction != v.direction))
        {
            *n = None;
        }
    }
    norm
}

#[test]
#[ignore = "requires KATWALK_GAIT_CAPTURES containing complete guided captures"]
fn gait_fold_envelope_diagnostic() {
    let (labels, sessions) = diagnostic_features();
    let reference = Params {
        pace_model: 1.,
        paired_steering: 1.,
        deadzone: 90.,
        ..Params::default()
    };
    let templates: [[f64; 4]; 3] = [[1., 0., 2., 0.], [0.5, 0., 2., 0.], [0., 0., 1., 0.]];
    for held in 0..=sessions.len() {
        let groups: Vec<&Vec<TrainingPoint>> = sessions
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != held)
            .flat_map(|(_, g)| g.iter())
            .collect();
        let norm = diagnostic_norms(&groups);
        let floor = {
            let mut walk: Vec<f64> = Vec::new();
            for trace in &groups {
                walk.extend(
                    trace
                        .iter()
                        .filter(|p| p.used && p.stage == WALK && p.features.fresh)
                        .filter_map(|p| p.features.x[0]),
                );
            }
            median(&walk) * 0.8
        };
        let label = labels.get(held).map_or("combined", |s| s.as_str());
        println!("FOLD held={held} {label}");
        for w in templates {
            let mut weights = w;
            for i in 0..4 {
                if norm[i].is_none() {
                    weights[i] = 0.;
                }
            }
            let c = Classifier {
                effort_duty: [0.; 2],
                effort_hz: 0.,
                run_stance: [0.; 2],
                sprint_stance: [0.; 2],
                norm,
                weights,
                cut: 0.,
                release: 0.15,
                delay: 0.08,
                floor,
                entry_peak: 0.,
            };
            let mut walkers: Vec<(f64, usize, usize, usize)> = Vec::new();
            let mut runners: Vec<(f64, usize, usize, usize)> = Vec::new();
            for (si, traces) in sessions.iter().enumerate() {
                for (ti, points) in traces.iter().enumerate() {
                    for stage in 0..STAGE_COUNT {
                        let mut values = Vec::new();
                        for p in points
                            .iter()
                            .filter(|p| p.used && p.steady && p.features.fresh && p.stage == stage)
                        {
                            if let Some(s) = c.score(&p.features) {
                                values.push(s);
                            }
                        }
                        if values.is_empty() {
                            continue;
                        }
                        if WALKING_STAGES.contains(&stage) {
                            let q = quantile(values.clone(), 0.90);
                            walkers.push((q, si, ti, stage));
                        }
                        if RUNNING_STAGES.contains(&stage) {
                            let q = quantile(values, 0.10);
                            runners.push((q, si, ti, stage));
                        }
                    }
                }
            }
            walkers.sort_by(|a, b| b.0.total_cmp(&a.0));
            runners.sort_by(|a, b| a.0.total_cmp(&b.0));
            println!(
                "  w={weights:?} norms={:?}",
                norm.map(|n| n.map(|n| (n.mid, n.scale, n.direction)))
            );
            for (q, si, ti, st) in walkers.iter().take(6) {
                println!("    WALK p90 {q:+.3} sess{si} trace{ti} stage{st}");
            }
            for (q, si, ti, st) in runners.iter().take(6) {
                println!("    RUN  p10 {q:+.3} sess{si} trace{ti} stage{st}");
            }
        }
    }
    let _ = reference;
}

#[cfg(test)]
fn transform_contact_traces(points: &[TrainingPoint], mode: &str) -> Vec<TrainingPoint> {
    let mut out = points.to_vec();
    let mut last_at: [Option<Instant>; 2] = [None; 2];
    let mut history: [std::collections::VecDeque<f64>; 2] = [
        std::collections::VecDeque::new(),
        std::collections::VecDeque::new(),
    ];
    let mut ema: [Option<f64>; 2] = [None; 2];
    let mut last_t: Option<Instant> = None;
    let mut x2_ema: Option<f64> = None;
    let mut x2_window: std::collections::VecDeque<(Instant, f64)> =
        std::collections::VecDeque::new();
    let mut prev_t: Option<Instant> = None;
    let mut stage = usize::MAX;
    let mut stage_start = Instant::now();
    for p in &mut out {
        if p.stage != stage {
            stage = p.stage;
            stage_start = p.features.t;
        }
        match mode {
            "raw" => {}
            "ema_x2_06" | "ema_x2_10" | "ema_x2_10_late" => {
                let tau = if mode == "ema_x2_06" { 0.6 } else { 1.0 };
                if mode == "ema_x2_10_late"
                    && p.features
                        .t
                        .saturating_duration_since(stage_start)
                        .as_secs_f64()
                        < 1.5
                {
                    p.steady = false;
                }
                let dt = prev_t
                    .map(|t| p.features.t.saturating_duration_since(t).as_secs_f64())
                    .unwrap_or_default();
                prev_t = Some(p.features.t);
                if let Some(x) = p.features.x[2].filter(|x| x.is_finite()) {
                    x2_ema = Some(match x2_ema {
                        Some(prev) if dt > 0.0 && dt < 0.5 => {
                            prev + (1.0 - (-(dt / tau)).exp()) * (x - prev)
                        }
                        _ => x,
                    });
                    p.features.x[2] = x2_ema;
                }
            }
            "med_x2_06" | "med_x2_10" => {
                let window = if mode == "med_x2_06" { 0.6 } else { 1.0 };
                if let Some(x) = p.features.x[2].filter(|x| x.is_finite()) {
                    x2_window.push_back((p.features.t, x));
                    while x2_window.front().is_some_and(|(at, _)| {
                        p.features.t.saturating_duration_since(*at).as_secs_f64() > window
                    }) {
                        x2_window.pop_front();
                    }
                    let v: Vec<_> = x2_window.iter().map(|(_, x)| *x).collect();
                    p.features.x[2] = Some(median(&v));
                }
            }
            "min2" => {
                p.features.x[2] = match p.features.cycle_duty {
                    [Some(l), Some(r)] if l.is_finite() && r.is_finite() => Some(2.0 * l.min(r)),
                    _ => None,
                };
            }
            "geom2" => {
                p.features.x[2] = match p.features.cycle_duty {
                    [Some(l), Some(r)] if l > 0.0 && r > 0.0 => Some(2.0 * (l * r).sqrt()),
                    _ => None,
                };
            }
            "med3" | "med5" => {
                let keep = if mode == "med3" { 3 } else { 5 };
                for side in 0..2 {
                    let at = p.features.stance[side].map(|(at, _)| at);
                    if at != last_at[side] {
                        last_at[side] = at;
                        if let Some(d) = p.features.cycle_duty[side].filter(|d| d.is_finite()) {
                            history[side].push_back(d);
                            while history[side].len() > keep {
                                history[side].pop_front();
                            }
                        }
                    }
                }
                let med = |side: usize| {
                    let v: Vec<_> = history[side].iter().copied().collect();
                    (!v.is_empty()).then(|| median(&v))
                };
                p.features.x[2] = med(0).zip(med(1)).map(|(l, r)| l + r);
            }
            "ema2" => {
                let dt = last_t
                    .map(|t| p.features.t.saturating_duration_since(t).as_secs_f64())
                    .unwrap_or_default();
                last_t = Some(p.features.t);
                for side in 0..2 {
                    if let Some(d) = p.features.cycle_duty[side].filter(|d| d.is_finite()) {
                        ema[side] = Some(match ema[side] {
                            Some(prev) if dt > 0.0 && dt < 0.5 => {
                                let a = 1.0 - (-(dt / 0.35)).exp();
                                prev + a * (d - prev)
                            }
                            _ => d,
                        });
                    }
                }
                p.features.x[2] = ema[0].zip(ema[1]).map(|(l, r)| l + r);
            }
            _ => unreachable!(),
        }
    }
    out
}

#[test]
#[ignore = "requires KATWALK_GAIT_CAPTURES containing complete guided captures"]
fn gait_candidate_features_diagnostic() {
    let (labels, sessions) = diagnostic_features();
    let templates: [[f64; 4]; 5] = [
        [1., 0., 0., 0.],
        [1., 0., 2., 0.],
        [0.5, 0., 2., 0.],
        [1., 0., 1., 0.],
        [0., 0., 1., 0.],
    ];
    for mode in [
        "raw",
        "ema_x2_06",
        "ema_x2_10",
        "ema_x2_10_late",
        "med_x2_06",
        "med_x2_10",
    ] {
        let transformed: Vec<Vec<Vec<TrainingPoint>>> = sessions
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|trace| transform_contact_traces(trace, mode))
                    .collect()
            })
            .collect();
        let mut line = format!("{mode:6}");
        for held in 0..=transformed.len() {
            let groups: Vec<&Vec<TrainingPoint>> = transformed
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != held)
                .flat_map(|(_, g)| g.iter())
                .collect();
            let norm = diagnostic_norms(&groups);
            let floor = {
                let mut walk = Vec::new();
                for trace in &groups {
                    walk.extend(
                        trace
                            .iter()
                            .filter(|p| p.used && p.stage == WALK && p.features.fresh)
                            .filter_map(|p| p.features.x[0]),
                    );
                }
                median(&walk) * 0.8
            };
            let mut best = f64::NEG_INFINITY;
            let mut best_w = [0.; 4];
            for mut w in templates {
                for i in 0..4 {
                    if norm[i].is_none() {
                        w[i] = 0.;
                    }
                }
                if w == [0.; 4] {
                    continue;
                }
                let c = Classifier {
                    effort_duty: [0.; 2],
                    effort_hz: 0.,
                    run_stance: [0.; 2],
                    sprint_stance: [0.; 2],
                    norm,
                    weights: w,
                    cut: 0.,
                    release: 0.15,
                    delay: 0.08,
                    floor,
                    entry_peak: 0.,
                };
                let mut walk_high = f64::NEG_INFINITY;
                let mut run_low = f64::INFINITY;
                for trace in &groups {
                    let (tw, tr) = separation_envelope(trace, &c);
                    walk_high = walk_high.max(tw);
                    run_low = run_low.min(tr);
                }
                let gap = run_low - walk_high;
                if gap > best {
                    best = gap;
                    best_w = w;
                }
            }
            let name = if held < transformed.len() {
                "fold"
            } else {
                "comb"
            };
            line.push_str(&format!(
                " {name}{held}={best:.3}({:.1},{:.0})",
                best_w[0], best_w[2]
            ));
        }
        println!("{line}");
    }
    // Per-trace contact eligibility details for raw vs cyclic-median features.
    if std::env::var_os("KATWALK_DIAG_CONTACT").is_some() {
        for mode in ["raw", "med3", "med5"] {
            for (si, group) in sessions.iter().enumerate() {
                for (ti, trace) in group.iter().enumerate() {
                    let t = transform_contact_traces(trace, mode);
                    let vals = |stage| {
                        t.iter()
                            .filter(|p| p.settled && p.features.fresh && p.stage == stage)
                            .filter_map(|p| p.features.x[2])
                            .collect::<Vec<_>>()
                    };
                    let w = vals(BRISK);
                    let r = vals(RUN);
                    if w.len() < 20 || r.len() < 20 {
                        println!(
                            "CONTACT {mode} s{si}t{ti} short w={} r={}",
                            w.len(),
                            r.len()
                        );
                        continue;
                    }
                    let a = median(&w);
                    let b = median(&r);
                    let gap = b - a;
                    let dir = gap.signum();
                    let wv: Vec<_> = w.iter().map(|x| x * dir).collect();
                    let rv: Vec<_> = r.iter().map(|x| x * dir).collect();
                    let overlap = quantile(wv, 0.8) - quantile(rv, 0.2);
                    let w_spr = quantile(w.clone(), 0.9) - quantile(w.clone(), 0.1);
                    let r_spr = quantile(r.clone(), 0.9) - quantile(r.clone(), 0.1);
                    let min_spread = w_spr.min(r_spr);
                    if ti == 0 {
                        println!(
                            "SPREAD {mode} s{si}t{ti} wsp={w_spr:.3} rspr={r_spr:.3} w10={:.3} w90={:.3} r10={:.3} r90={:.3}",
                            quantile(w.clone(), 0.1),
                            quantile(w.clone(), 0.9),
                            quantile(r.clone(), 0.1),
                            quantile(r.clone(), 0.9)
                        );
                    }
                    if mode == "raw" && si == 0 && ti == 0 {
                        let brisk: Vec<_> =
                            t.iter().filter(|p| p.settled && p.stage == BRISK).collect();
                        for (k, p) in brisk.iter().enumerate().step_by(40) {
                            println!(
                                "X2 {:4} t={:?} x2={:?} duty={:?} fresh={} int={:?} used={}",
                                k,
                                p.features.t,
                                p.features.x[2],
                                p.features.cycle_duty,
                                p.features.fresh,
                                p.features.interrupted,
                                p.used
                            );
                        }
                    }
                    let valid = gap.abs() > 1e-6 && overlap <= 0.25 * gap.abs();
                    if !valid || ti == 0 || ti == 6 {
                        println!(
                            "CONTACT {mode} s{si}t{ti} b={a:.3} r={b:.3} gap={gap:+.3} ov={overlap:+.3} minspr={min_spread:.3} {}",
                            if valid { "ok" } else { "NO" }
                        );
                    }
                }
            }
        }
    }
    // Detailed envelope analysis for the best smoothing candidate.
    {
        let transformed: Vec<Vec<Vec<TrainingPoint>>> = sessions
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|trace| transform_contact_traces(trace, "ema_x2_10"))
                    .collect()
            })
            .collect();
        for held in 0..=transformed.len() {
            let mut traces = Vec::new();
            for (si, group) in transformed.iter().enumerate() {
                if si == held {
                    continue;
                }
                for (ti, trace) in group.iter().enumerate() {
                    traces.push((si, ti, trace));
                }
            }
            let groups: Vec<&Vec<TrainingPoint>> = traces.iter().map(|(_, _, t)| *t).collect();
            let norm = diagnostic_norms(&groups);
            let floor = {
                let mut walk = Vec::new();
                for trace in &groups {
                    walk.extend(
                        trace
                            .iter()
                            .filter(|p| p.used && p.stage == WALK && p.features.fresh)
                            .filter_map(|p| p.features.x[0]),
                    );
                }
                median(&walk) * 0.8
            };
            for w in [[0.5, 0., 2., 0.], [0., 0., 1., 0.]] {
                let c = Classifier {
                    effort_duty: [0.; 2],
                    effort_hz: 0.,
                    run_stance: [0.; 2],
                    sprint_stance: [0.; 2],
                    norm,
                    weights: w,
                    cut: 0.,
                    release: 0.15,
                    delay: 0.08,
                    floor,
                    entry_peak: 0.,
                };
                let mut worst_walk = (f64::NEG_INFINITY, 0usize, 0usize, 0.0);
                let mut worst_run = (f64::INFINITY, 0usize, 0usize, 0.0);
                for (si, ti, trace) in &traces {
                    let (tw, tr) = separation_envelope(trace, &c);
                    if tw > worst_walk.0 {
                        worst_walk = (tw, *si, *ti, tr);
                    }
                    if tr < worst_run.0 {
                        worst_run = (tr, *si, *ti, tw);
                    }
                }
                let stage_above = |trace: &Vec<TrainingPoint>, threshold: f64, walking: bool| {
                    let mut counts = [0usize; STAGE_COUNT];
                    let mut total = 0usize;
                    for p in trace.iter().filter(|p| {
                        p.used && p.steady && p.features.fresh && {
                            if walking {
                                WALKING_STAGES.contains(&p.stage)
                            } else {
                                RUNNING_STAGES.contains(&p.stage)
                            }
                        }
                    }) {
                        if let Some(score) = c.score(&p.features) {
                            total += 1;
                            if (walking && score >= threshold) || (!walking && score <= threshold) {
                                counts[p.stage] += 1;
                            }
                        }
                    }
                    (counts, total)
                };
                let ww_trace = &transformed[worst_walk.1][worst_walk.2];
                let wr_trace = &transformed[worst_run.1][worst_run.2];
                println!(
                    "EMA10 held={held} w={w:?} norms={:?} gap={:.3}",
                    norm.map(|n| n.map(|n| (n.mid, n.scale, n.direction))),
                    worst_run.0 - worst_walk.0
                );
                println!(
                    "  worst walk {:.3} sess{} trace{} stages {:?}",
                    worst_walk.0,
                    worst_walk.1,
                    worst_walk.2,
                    stage_above(ww_trace, worst_walk.0, true),
                );
                println!(
                    "  worst run  {:.3} sess{} trace{} stages {:?}",
                    worst_run.0,
                    worst_run.1,
                    worst_run.2,
                    stage_above(wr_trace, worst_run.0, false),
                );
            }
        }
    }
    for skip in [None, Some(5usize), Some(6usize), Some(7usize)] {
        let transformed: Vec<Vec<Vec<TrainingPoint>>> = sessions.clone();
        let mut line = format!("raw_skip={skip:?}");
        for held in 0..=transformed.len() {
            let groups: Vec<&Vec<TrainingPoint>> = transformed
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != held)
                .flat_map(|(_, g)| g.iter())
                .collect();
            let norm = diagnostic_norms(&groups);
            let floor = {
                let mut walk = Vec::new();
                for trace in &groups {
                    walk.extend(
                        trace
                            .iter()
                            .filter(|p| p.used && p.stage == WALK && p.features.fresh)
                            .filter_map(|p| p.features.x[0]),
                    );
                }
                median(&walk) * 0.8
            };
            let mut best = f64::NEG_INFINITY;
            let mut best_w = [0.; 4];
            for mut w in templates {
                for i in 0..4 {
                    if norm[i].is_none() {
                        w[i] = 0.;
                    }
                }
                if w == [0.; 4] {
                    continue;
                }
                let c = Classifier {
                    effort_duty: [0.; 2],
                    effort_hz: 0.,
                    run_stance: [0.; 2],
                    sprint_stance: [0.; 2],
                    norm,
                    weights: w,
                    cut: 0.,
                    release: 0.15,
                    delay: 0.08,
                    floor,
                    entry_peak: 0.,
                };
                let mut walk_high = f64::NEG_INFINITY;
                let mut run_low = f64::INFINITY;
                for (ti, trace) in groups.iter().enumerate() {
                    if skip.is_some_and(|s| ti % 10 == s) {
                        continue;
                    }
                    let (tw, tr) = separation_envelope(trace, &c);
                    walk_high = walk_high.max(tw);
                    run_low = run_low.min(tr);
                }
                let gap = run_low - walk_high;
                if gap > best {
                    best = gap;
                    best_w = w;
                }
            }
            let name = if held < transformed.len() {
                "fold"
            } else {
                "comb"
            };
            line.push_str(&format!(
                " {name}{held}={best:.3}({:.1},{:.0})",
                best_w[0], best_w[2]
            ));
        }
        println!("{line}");
    }
    let _ = labels;
    let _ = sessions;
}

#[test]
#[ignore = "requires KATWALK_GAIT_CAPTURES containing complete guided captures"]
fn gait_run_duty_diagnostic() {
    let (labels, sessions) = diagnostic_features();
    let _ = labels;
    let reference = Params {
        pace_model: 1.,
        paired_steering: 1.,
        deadzone: 90.,
        ..Params::default()
    };
    let held: usize = std::env::var("KATWALK_DIAG_HELD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let training: Vec<&Vec<Vec<TrainingPoint>>> = sessions
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != held)
        .map(|(_, g)| g)
        .collect();
    let traces: Vec<&Vec<TrainingPoint>> = training.iter().flat_map(|g| g.iter()).collect();
    let nominal: Vec<&Vec<TrainingPoint>> = training.iter().map(|g| &g[0]).collect();
    let norm = diagnostic_norms(&traces);
    let pooled: Vec<_> = traces.iter().flat_map(|t| t.iter().copied()).collect();
    let walk: Vec<_> = pooled
        .iter()
        .filter(|p| p.used && p.stage == WALK && p.features.fresh)
        .filter_map(|p| p.features.x[0])
        .collect();
    let floor = median(&walk) * 0.8;
    let single_session = sessions.len() == 1;
    let references: Vec<_> = nominal
        .iter()
        .filter_map(|t| stance_limits(t, single_session))
        .collect();
    let limits = shoe_medians(references.iter().map(|p| p.0))
        .zip(shoe_medians(references.iter().map(|p| p.1)));
    let duty = shoe_medians(nominal.iter().filter_map(|t| effort_duty(t))).unwrap_or_default();
    let effort_hz = session_median(nominal.iter().filter_map(|t| effort_cadence(t)));
    println!("limits={limits:?} duty={duty:?} effort_hz={effort_hz:?} norm={norm:?}");
    let w = [0.5, 0., 2., 0.];
    let mut template = reference.clone();
    persist_classifier(
        &mut template,
        &Classifier {
            effort_duty: [0.; 2],
            effort_hz: 0.,
            run_stance: [0.; 2],
            sprint_stance: [0.; 2],
            norm,
            weights: w,
            cut: 0.,
            release: 0.15,
            delay: 0.08,
            floor,
            entry_peak: 0.,
        },
        reference.speed_scale,
    );
    if let Some((run, sprint)) = limits {
        [template.sprint_duty_left, template.sprint_duty_right] = duty.map(|v| v as f32);
        template.sprint_effort_hz = effort_hz.unwrap_or_default() as f32;
        [template.run_stance_left, template.run_stance_right] = run.map(|v| v as f32);
        [template.sprint_stance_left, template.sprint_stance_right] = sprint.map(|v| v as f32);
    }
    template.sprint_classifier_cut = 0.009_f32;
    let c = Classifier::from_params(&template).expect("candidate classifier");
    for (si, session) in sessions.iter().enumerate() {
        for (ti, trace) in session.iter().enumerate() {
            if ti != 0 && ti != 6 {
                continue;
            }
            let mut state = ClassifierState::default();
            let mut frames = [0usize; STAGE_COUNT];
            let mut hits = [0usize; STAGE_COUNT];
            let mut reasons = [0usize; 8];
            let mut run_index = 0usize;
            let mut run_bins = [0usize; 10];
            let mut pass_bins = [0usize; 10];
            let mut fail_x2 = Vec::new();
            let mut pass_x2 = Vec::new();
            let mut fail_speed = Vec::new();
            let mut pass_speed = Vec::new();
            let mut sub = [0usize; 8];
            let mut r3_l = Vec::new();
            let mut r3_r = Vec::new();
            for p in trace {
                let was = state.active;
                let active = state.update(&p.features, &c);
                if p.duty {
                    frames[p.stage] += 1;
                    hits[p.stage] += usize::from(active);
                }
                if p.steady && p.stage == RUN {
                    let bin = (run_index * 10
                        / trace
                            .iter()
                            .filter(|p| p.steady && p.stage == RUN)
                            .count()
                            .max(1))
                    .min(9);
                    run_index += 1;
                    if active {
                        pass_bins[bin] += 1;
                        if let Some(x) = p.features.x[2] {
                            pass_x2.push(x);
                        }
                        if let Some(x) = p.features.x[0] {
                            pass_speed.push(x);
                        }
                    } else {
                        run_bins[bin] += 1;
                        if let Some(x) = p.features.x[2] {
                            fail_x2.push(x);
                        }
                        if let Some(x) = p.features.x[0] {
                            fail_speed.push(x);
                        }
                    }
                }
                if p.steady && RUNNING_STAGES.contains(&p.stage) && !active {
                    let reason = if !p.features.fresh {
                        0
                    } else if let Some(score) = c.score(&p.features) {
                        if score < c.cut - c.release {
                            1
                        } else if score < c.cut {
                            2
                        } else if !c.supports_entry(&p.features) {
                            3
                        } else if was {
                            4
                        } else {
                            5
                        }
                    } else {
                        6
                    };
                    reasons[reason] += 1;
                    if reason == 3 {
                        sub[0] += 1;
                        sub[1] += usize::from(p.features.interrupted.contains(&true));
                        let both = matches!(p.features.stance, [Some(_), Some(_)]);
                        sub[2] += usize::from(both);
                        if both
                            && let [Some((_, l)), Some((_, r))] = p.features.stance
                            && c.run_stance.iter().all(|v| *v > 0.)
                        {
                            sub[3] += usize::from(l / c.run_stance[0] + r / c.run_stance[1] <= 2.);
                        }
                        sub[4] += usize::from(matches!(
                            (p.features.x[2], c.norm[2]),
                            (Some(d), Some(n)) if n.direction < 0. && d < n.mid
                        ));
                        sub[5] += usize::from(p.features.cycle_duty.iter().all(Option::is_some));
                        if both && let [Some((_, l)), Some((_, r))] = p.features.stance {
                            r3_l.push(l);
                            r3_r.push(r);
                        }
                        if both
                            && let [Some((_, l)), Some((_, r))] = p.features.stance
                            && let Some(n) = c.norm[2]
                        {
                            sub[6] += usize::from(l + r <= n.mid);
                            sub[7] += usize::from(l <= c.run_stance[0] || r <= c.run_stance[1]);
                        }
                    }
                }
            }
            let med = |v: &mut Vec<f64>| {
                if v.is_empty() {
                    f64::NAN
                } else {
                    median(&std::mem::take(v))
                }
            };
            println!(
                "s{si}t{ti} run={:.3} sprint={:.3} onset_frac={:.3} reasons={reasons:?} fail_bins={run_bins:?} pass_bins={pass_bins:?} fail_x2={:.3} pass_x2={:.3} fail_sp={:.2} pass_sp={:.2}",
                hits[RUN] as f64 / frames[RUN].max(1) as f64,
                hits[SPRINT] as f64 / frames[SPRINT].max(1) as f64,
                trace
                    .iter()
                    .filter(|p| p.onset)
                    .map(|p| usize::from(c.score(&p.features).is_some_and(|s| s >= c.cut)))
                    .sum::<usize>() as f64
                    / trace.iter().filter(|p| p.onset).count().max(1) as f64,
                med(&mut fail_x2),
                med(&mut pass_x2),
                med(&mut fail_speed),
                med(&mut pass_speed)
            );
            if sub[0] > 0 {
                println!(
                    "  sub[total,int,both_stance,corroborates,x2_below,both_duty]={sub:?} l_med={:.3} r_med={:.3} limits={:?}",
                    median(&std::mem::take(&mut r3_l)),
                    median(&std::mem::take(&mut r3_r)),
                    c.run_stance
                );
            }
        }
    }
}

#[test]
#[ignore = "requires KATWALK_GAIT_CAPTURES containing complete guided captures"]
fn gait_stall_trace_diagnostic() {
    let (labels, sessions) = diagnostic_features();
    let _ = labels;
    for si in [0usize, 1, 3] {
        let trace = &sessions[si][6];
        println!("STALL sess{si}");
        for (n, p) in trace
            .iter()
            .filter(|p| p.stage == BRISK && p.steady && p.features.fresh)
            .enumerate()
        {
            if n.is_multiple_of(15) {
                println!(
                    "  t={:?} x2={:?} duty={:?} stance={:?} int={:?} cd={:?}",
                    p.features.t,
                    p.features.x[2],
                    p.features.cycle_duty,
                    p.features.stance,
                    p.features.interrupted,
                    p.features.cycle_duty,
                );
            }
        }
        // Quantiles of x2 split by interrupted flag.
        for flag in [false, true] {
            let values: Vec<f64> = trace
                .iter()
                .filter(|p| p.stage == BRISK && p.steady && p.features.fresh)
                .filter(|p| p.features.interrupted.contains(&true) == flag)
                .filter_map(|p| p.features.x[2])
                .collect();
            if !values.is_empty() {
                println!(
                    "  int={flag} n={} p10={:.3} med={:.3} p90={:.3}",
                    values.len(),
                    quantile(values.clone(), 0.10),
                    median(&values),
                    quantile(values, 0.90)
                );
            }
        }
    }
}

/// Diagnostic only: compare feature distributions across real sessions and
/// perturbations. Never used for fitting or acceptance.
#[test]
#[ignore = "requires KATWALK_GAIT_CAPTURES containing complete guided captures"]
fn gait_feature_distribution_diagnostic() {
    let mut paths: Vec<_> = std::env::split_paths(
        &std::env::var_os("KATWALK_GAIT_CAPTURES").expect("colon-separated capture paths"),
    )
    .collect();
    paths.sort();
    paths.dedup();
    let reference = Params {
        pace_model: 1.,
        paired_steering: 1.,
        deadzone: 90.,
        ..Params::default()
    };
    let variants = [
        "nominal",
        "walk106-run96-asym110",
        "walk102-run93-tempo104",
        "walk106-run94-asym114",
        "walk90-run112-asym90",
        "sensor-loss",
        "stall",
        "load-swing",
        "gain94",
        "gain106",
    ];
    for (si, path) in paths.iter().enumerate() {
        let (run, _) = load_saved(path).unwrap();
        let traces = training_traces(&run.samples);
        let feats: Vec<Vec<TrainingPoint>> = traces
            .iter()
            .map(|trace| feature_trace(trace, &reference))
            .collect();
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        println!("SESSION {si} {name} traces={}", feats.len());
        let nominal = &feats[0];
        for stage in MOVEMENT_STAGES {
            for i in 0..4 {
                let v = stage_values(nominal, stage, i);
                if v.is_empty() {
                    println!("  stage={stage} f{i}: none");
                } else {
                    println!(
                        "  stage={stage} f{i}: p10={:.4} med={:.4} p90={:.4} n={}",
                        quantile(v.clone(), 0.10),
                        median(&v),
                        quantile(v.clone(), 0.90),
                        v.len()
                    );
                }
            }
            let mut stance = [0.0; 2];
            let mut duty = [0.0; 2];
            for side in 0..2 {
                let mut seen = std::collections::BTreeMap::new();
                let mut cycles = std::collections::BTreeMap::new();
                for p in nominal.iter().filter(|p| {
                    p.steady
                        && p.stage == stage
                        && p.features.fresh
                        && !p.features.interrupted[side]
                }) {
                    if let Some((at, value)) = p.features.stance[side] {
                        seen.insert(at, value);
                    }
                    if let (Some((end, _)), Some(d)) =
                        (p.features.stance[side], p.features.cycle_duty[side])
                        && end == p.features.t
                        && (0.0..1.0).contains(&d)
                    {
                        cycles.insert(end, d);
                    }
                }
                stance[side] = median(&seen.into_values().collect::<Vec<_>>());
                duty[side] = median(&cycles.into_values().collect::<Vec<_>>());
            }
            println!("  stage={stage} stance_ms={stance:?} duty={duty:?}");
        }
        for (ti, points) in feats.iter().enumerate() {
            print!(
                "  trace {ti:2} {:<24}",
                variants.get(ti).copied().unwrap_or("extra")
            );
            for i in 0..4 {
                let w = stage_values(points, BRISK, i);
                let r = stage_values(points, RUN, i);
                let s = stage_values(points, SPRINT, i);
                if w.is_empty() || r.is_empty() {
                    print!(" f{i}=none");
                    continue;
                }
                let a = median(&w);
                let b = median(&r);
                let gap = (b - a).abs();
                let dir = (b - a).signum();
                let wv: Vec<_> = w.iter().map(|x| x * dir).collect();
                let rv: Vec<_> = r.iter().map(|x| x * dir).collect();
                let overlap = quantile(wv, 0.8) - quantile(rv, 0.2);
                let spread = (quantile(w.clone(), 0.9) - quantile(w.clone(), 0.1))
                    .max(quantile(r.clone(), 0.9) - quantile(r.clone(), 0.1));
                let valid = gap > 1e-6 && (i == 0 || overlap <= 0.25 * gap);
                print!(
                    " f{i}:b={a:.3}/r={b:.3}/s={:.3} gap={gap:.3} ov={overlap:.3} sp={spread:.3} {}",
                    median(&s),
                    if valid { "ok" } else { "NO" }
                );
            }
            println!();
        }
    }
}

/// Diagnostic only: combined-fit classifier across uniform and unequal shoe
/// gain, with and without periodic receiver stalls.
#[test]
#[ignore = "requires KATWALK_GAIT_CAPTURES containing complete guided captures"]
fn gait_gain_sweep_diagnostic() {
    use crate::runtime::movement::sprint_classifier::GaitEffort;
    let mut paths: Vec<_> = std::env::split_paths(
        &std::env::var_os("KATWALK_GAIT_CAPTURES").expect("colon-separated capture paths"),
    )
    .collect();
    paths.sort();
    paths.dedup();
    let reference = Params {
        pace_model: 1.,
        paired_steering: 1.,
        deadzone: 90.,
        ..Params::default()
    };
    let runs: Vec<_> = paths.iter().map(|p| load_saved(p).unwrap().0).collect();
    let traces: Vec<_> = runs
        .iter()
        .map(|run| {
            training_traces(&run.samples)
                .iter()
                .map(|t| feature_trace(t, &reference))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut profiles: Vec<(String, Params, Option<usize>)> = Vec::new();
    for held in 0..=runs.len() {
        let groups: Vec<_> = traces
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != held)
            .map(|(_, g)| g.as_slice())
            .collect();
        if let Some(p) = fit_classifier(&groups, &reference, reference.speed_scale) {
            profiles.push((
                if held == runs.len() {
                    "combined".to_string()
                } else {
                    format!("held{held}")
                },
                p,
                (held < runs.len()).then_some(held),
            ));
        }
    }
    let gains = [
        (1.0, 1.0),
        (0.80, 0.80),
        (1.20, 1.20),
        (0.80, 1.20),
        (1.20, 0.80),
        (0.90, 1.10),
        (1.10, 0.90),
        (0.85, 1.00),
        (1.00, 0.85),
        (1.15, 1.00),
        (1.00, 1.15),
    ];
    let mut worst_conf = (0.0_f64, String::new());
    let mut worst_rev = (0.0_f64, String::new());
    let mut worst_walk = (0.0_f64, String::new());
    let mut worst_walk_reg = (0.0_f64, String::new());
    for (label, profile, only) in &profiles {
        for (si, run) in runs.iter().enumerate() {
            if let Some(only) = *only
                && si != only
            {
                continue;
            }
            for &(gl, gr) in &gains {
                for mode in 0..=1 {
                    let mut model = Model::default();
                    let mut run_run = 0usize;
                    let mut run_sprint = 0usize;
                    let mut sprint_run = 0usize;
                    let mut sprint_sprint = 0usize;
                    let mut walk_frames = 0usize;
                    let mut walk_sprint = 0usize;
                    let mut stall_left = 0u32;
                    let mut countdown = 220u32;
                    for r in &run.samples {
                        if mode == 1 {
                            if stall_left > 0 {
                                stall_left -= 1;
                                continue;
                            }
                            countdown = countdown.saturating_sub(1);
                            if countdown == 0 {
                                stall_left = 44;
                                countdown = 260;
                                continue;
                            }
                        }
                        let mut sample = r.sample_for(profile);
                        for (foot, gain) in [&mut sample.left, &mut sample.right]
                            .into_iter()
                            .zip([gl, gr])
                        {
                            if let Some((x, y)) = foot {
                                *x = (f64::from(*x) * gain)
                                    .round()
                                    .clamp(i16::MIN as f64, i16::MAX as f64)
                                    as i16;
                                *y = (f64::from(*y) * gain)
                                    .round()
                                    .clamp(i16::MIN as f64, i16::MAX as f64)
                                    as i16;
                            }
                        }
                        model.update_at(&sample, profile);
                        if r.stage == RUN && r.second >= 2.0 {
                            match model.gait_effort() {
                                Some(GaitEffort::Run) => run_run += 1,
                                Some(GaitEffort::Sprint) => run_sprint += 1,
                                _ => {}
                            }
                        }
                        if r.stage == SPRINT && r.second >= 2.0 {
                            match model.gait_effort() {
                                Some(GaitEffort::Run) => sprint_run += 1,
                                Some(GaitEffort::Sprint) => sprint_sprint += 1,
                                _ => {}
                            }
                        }
                        if WALKING_STAGES.contains(&r.stage) && r.second >= 1.0 {
                            walk_frames += 1;
                            walk_sprint += usize::from(model.sprinting);
                        }
                    }
                    let conf = run_sprint as f64 / (run_sprint + run_run).max(1) as f64;
                    let rev = sprint_run as f64 / (sprint_run + sprint_sprint).max(1) as f64;
                    let walk = walk_sprint as f64 / walk_frames.max(1) as f64;
                    if rev > worst_rev.0 {
                        worst_rev = (
                            rev,
                            format!(
                                "{label} s{si} gain=({gl:.2},{gr:.2}) mode={mode} sprint_as_run={rev:.3}"
                            ),
                        );
                    }
                    let tag = format!(
                        "{label} s{si} gain=({gl:.2},{gr:.2}) mode={mode} run_as_sprint={conf:.3} walk_sprint={walk:.3}"
                    );
                    if conf > worst_conf.0 {
                        worst_conf = (conf, tag.clone());
                    }
                    if walk > worst_walk.0 {
                        worst_walk = (walk, tag.clone());
                    }
                    if mode == 1 && walk > worst_walk_reg.0 {
                        worst_walk_reg = (walk, tag.clone());
                    }
                    if conf > 0.0 || walk > 0.0 {
                        println!("{tag}");
                    }
                }
            }
        }
    }
    println!("WORST run_as_sprint={:.3} {}", worst_conf.0, worst_conf.1);
    println!("WORST sprint_as_run={:.3} {}", worst_rev.0, worst_rev.1);
    println!("WORST walk_sprint={:.3} {}", worst_walk.0, worst_walk.1);
    println!(
        "WORST mode1 walk_sprint={:.3} {}",
        worst_walk_reg.0, worst_walk_reg.1
    );
}

#[test]
fn effort_cadence_requires_separation_and_ignores_repeated_snapshots() {
    let point = |stage, hz| TrainingPoint {
        stage,
        used: true,
        steady: true,
        duty: true,
        settled: true,
        onset: false,
        level: 1.,
        features: FeaturePoint {
            interrupted: [false; 2],
            t: Instant::now(),
            peak: 5.,
            x: [None, Some(hz), None, None],
            moving: true,
            fresh: true,
            stance: [None; 2],
            cycle_duty: [None; 2],
        },
    };
    let mut data = vec![point(RUN, 2.5); 100];
    data.extend([2.6, 2.7, 2.8].map(|hz| point(RUN, hz)));
    data.extend([3., 3.1, 3.2, 3.3].map(|hz| point(SPRINT, hz)));
    let fit = effort_cadence(&data).unwrap();
    assert!((fit - 2.95).abs() < 1e-6);
    let mut held = point(SPRINT, 2.);
    held.steady = false;
    data.extend([held; 100]);
    assert_eq!(effort_cadence(&data), Some(fit));
    data.extend([2.4, 2.5, 2.6, 2.7].map(|hz| point(SPRINT, hz)));
    assert!(effort_cadence(&data).is_none());
}
