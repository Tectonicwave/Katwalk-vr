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
    // The first nine keys are the pre-existing calibration settings.
    for key in KEYS.into_iter().skip(9) {
        params.set(key, defaults.get(key));
    }
    params
}

/// Reconstruct each stage only from its first half. A second copy fills the
/// normal stage duration, so previous-stage state also never sees held data.
pub(super) fn training_traces(data: &[Recorded]) -> Vec<Vec<Recorded>> {
    // (walking motion, running motion, report tempo, left/right asymmetry)
    [
        (1.0, 1.0, 1.0, 1.0),
        (1.10, 0.94, 0.97, 1.10),
        (1.04, 0.90, 1.04, 1.05),
    ]
    .into_iter()
    .map(|(walk, run, tempo, asymmetry)| {
        let origin = Instant::now();
        let mut elapsed = 0.0;
        let mut out = Vec::with_capacity(data.len());
        for (stage, info) in STAGES.iter().enumerate() {
            let half = info.seconds as f64 / 2.0;
            let motion = if stage == RUN {
                run
            } else if WALKING_STAGES.contains(&stage) {
                walk
            } else {
                1.0
            };
            for copy in 0..2 {
                for row in data.iter().filter(|r| r.stage == stage && r.second < half) {
                    let mut r = *row;
                    r.second += copy as f64 * half;
                    r.sample.time = origin + Duration::from_secs_f64(elapsed + r.second / tempo);
                    for (foot, side) in [
                        (&mut r.sample.left, asymmetry),
                        (&mut r.sample.right, 1.0 / asymmetry),
                    ] {
                        if let Some((x, y)) = foot {
                            *x = (f64::from(*x) * motion * side)
                                .round()
                                .clamp(i16::MIN as f64, i16::MAX as f64)
                                as i16;
                            *y = (f64::from(*y) * motion * side)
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
    })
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
        for i in FINE..STOP {
            score += (l[i] - STAGES[i].target).powi(2) * if i == FINE { 3.0 } else { 1.0 };
        }
        for (a, b) in [(FINE, WALK), (WALK, BRISK), (BRISK, RUN)] {
            score += 3.0 * (MIN_PACE_SEPARATION - (l[b] - l[a])).max(0.0).powi(2);
        }
        sum += score;
        worst = worst.max(score);
    }
    sum / traces.len() as f64 + 0.25 * worst
}

fn fit_gains(
    traces: &[Vec<Recorded>],
    initial: &Params,
    fine_limits: &[f64],
    with_cadence: bool,
) -> Params {
    let mut p = initial.clone();
    let mut score = pace_score(traces, &p, fine_limits);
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
                let cost = pace_score(traces, &q, fine_limits);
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
    level: f64,
    features: FeaturePoint,
}

fn feature_trace(data: &[Recorded], reference: &Params) -> Vec<TrainingPoint> {
    let mut model = Model::default();
    data.iter()
        .map(|r| {
            let sample = r.sample_for(reference);
            model.update_at(&sample, reference);
            let (x, y) = model.stick(0.0);
            TrainingPoint {
                stage: r.stage,
                used: in_training(r),
                level: x.hypot(y),
                features: model
                    .classifier_features(sample.fresh_left && sample.fresh_right, sample.time),
            }
        })
        .collect()
}

fn learn_norm(points: &[TrainingPoint], i: usize) -> Option<Norm> {
    let values = |stage| {
        points
            .iter()
            .filter(|p| p.used && p.features.fresh && p.stage == stage)
            .filter_map(|p| p.features.x[i].filter(|x| x.is_finite()))
            .collect::<Vec<_>>()
    };
    let walk = values(BRISK);
    let run = values(RUN);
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
    let overlap = quantile(w, 0.8) - quantile(r, 0.2);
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

#[derive(Default)]
struct Duty {
    frames: [usize; 7],
    hits: [usize; 7],
    drops: usize,
    idle_bad: bool,
}

impl Duty {
    fn fractions(&self) -> (f64, f64) {
        let fraction = |i: usize| self.hits[i] as f64 / self.frames[i].max(1) as f64;
        (
            WALKING_STAGES.into_iter().map(fraction).fold(0.0, f64::max),
            fraction(RUN),
        )
    }

    fn qualifies(&self) -> bool {
        let (walk, run) = self.fractions();
        !self.idle_bad
            && self.frames[RUN] > 0
            && WALKING_STAGES.into_iter().all(|i| self.frames[i] > 0)
            && walk <= MAX_WALK_SPRINT_DUTY
            && run >= MIN_RUN_SPRINT_DUTY
    }
}

fn classify(points: &[TrainingPoint], c: &Classifier) -> Duty {
    let mut d = Duty::default();
    let mut state = ClassifierState::default();
    let mut last = usize::MAX;
    for p in points {
        let was = state.active;
        let active = state.update(&p.features, c);
        if p.used {
            d.frames[p.stage] += 1;
            d.hits[p.stage] += usize::from(active);
            if p.stage == RUN && last == RUN && was && !active {
                d.drops += 1;
            }
            if (p.stage == STILL || p.stage == STOP) && (active || p.level > MAX_IDLE_STICK) {
                d.idle_bad = true;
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

// Select only auxiliary evidence with consistent separation direction across
// every training perturbation. Training uses the same classifier state machine
// and persisted f32 coefficients as live movement.
fn fit_classifier(
    traces: &[Vec<TrainingPoint>],
    pace: &Params,
    reference_scale: f32,
) -> Option<Params> {
    let pooled: Vec<_> = traces.iter().flatten().copied().collect();
    let mut norm = std::array::from_fn(|i| learn_norm(&pooled, i));
    norm[0]?;
    for (i, n) in norm.iter_mut().enumerate().skip(1) {
        if let Some(v) = *n
            && traces
                .iter()
                .any(|t| learn_norm(t, i).is_none_or(|local| local.direction != v.direction))
        {
            *n = None;
        }
    }
    let walk: Vec<_> = pooled
        .iter()
        .filter(|p| p.used && p.stage == WALK && p.features.fresh)
        .filter_map(|p| p.features.x[0])
        .collect();
    let floor = median(&walk) * 0.8;
    if !floor.is_finite() {
        return None;
    }
    let weights = [
        [1., 0., 0., 0.],
        [1., 1., 0., 0.],
        [1., 0., 1., 0.],
        [1., 0., 0., 1.],
        [1., 1., 1., 0.],
        [1., 1., 0., 1.],
        [1., 0., 1., 1.],
        [1., 1., 1., 1.],
        [1., 2., 2., 1.],
        [1., 1., 2., 2.],
    ];
    let mut used = Vec::new();
    let mut best: Option<(f64, Params)> = None;
    for mut w in weights {
        for i in 0..4 {
            if norm[i].is_none() {
                w[i] = 0.0;
            }
        }
        if used.contains(&w) {
            continue;
        }
        used.push(w);
        for cut in [-0.30, -0.2, -0.1, 0.0, 0.1, 0.2, 0.3, 0.4] {
            for (release, delay) in [(0.0, 0.0), (0.05, 0.0), (0.05, 0.1)] {
                let mut params = pace.clone();
                persist_classifier(
                    &mut params,
                    &Classifier {
                        norm,
                        weights: w,
                        cut,
                        release,
                        delay,
                        floor,
                    },
                    reference_scale,
                );
                let Some(c) = Classifier::from_params(&params) else {
                    continue;
                };
                let ds: Vec<_> = traces.iter().map(|t| classify(t, &c)).collect();
                if ds.iter().any(|d| !d.qualifies()) {
                    continue;
                }
                let worst = ds
                    .iter()
                    .map(|d| {
                        let (w, r) = d.fractions();
                        3.0 * w + (1.0 - r)
                    })
                    .fold(0.0, f64::max);
                let mean = ds
                    .iter()
                    .map(|d| {
                        let (w, r) = d.fractions();
                        3.0 * w + (1.0 - r) + 0.002 * d.drops as f64
                    })
                    .sum::<f64>()
                    / ds.len() as f64;
                let cost = mean
                    + 0.5 * worst
                    + 0.05 * delay
                    + 0.002 * w.iter().filter(|&&x| x > 0.0).count() as f64;
                if best.as_ref().is_none_or(|(v, _)| cost < *v) {
                    best = Some((cost, params));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

fn training_quality(traces: &[Vec<Recorded>], p: &Params) -> Option<f64> {
    let mut score = 0.0;
    for t in traces {
        let r = replay(t, p);
        if pace_check(&r, false).is_err() {
            return None;
        }
        let (walk, run) = sprint_duty(&r, false);
        if walk > MAX_WALK_SPRINT_DUTY
            || run < MIN_RUN_SPRINT_DUTY
            || r.train[STILL].sprint.iter().any(|&v| v)
            || r.train[STOP].sprint.iter().any(|&v| v)
            || r.train[STOP].stick.iter().any(|&v| v > MAX_IDLE_STICK)
        {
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
    let (gate, floor) = pace_features(traces, reference)?;
    let mut initial = reference.clone();
    initial.pace_cadence_gate = gate;
    initial.pace_cadence_floor = floor;
    let fine_limits: Vec<_> = traces
        .iter()
        .map(|t| (replay(t, reference).levels(false)[FINE] - STAGES[FINE].target).abs())
        .collect();
    let optical = fit_gains(traces, &initial, &fine_limits, false);
    let two = fit_gains(traces, &optical, &fine_limits, true);
    let pace = if two.pace_cadence_weight > 0.0 {
        two
    } else {
        reference.clone()
    };
    // The classifier's reference optical gain is independent of the fitted
    // joystick gain. Fit and runtime share the unboosted feature stream.
    let features: Vec<_> = traces.iter().map(|t| feature_trace(t, reference)).collect();
    let mut params = fit_classifier(&features, &pace, reference.speed_scale)?;
    // Preserve a meaningful manual threshold. Where the optical legacy model
    // could not supply one, use its training brisk envelope for the manual
    // fallback; the classifier does not consume this threshold.
    if !has_legacy {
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
        params.sprint_threshold = (upper / SPRINT_RELEASE_RATIO).clamp(1.0, 8.0) as f32;
    }
    // The feature-only search is an optimization, not an acceptance bypass.
    // Require actual live-model replay to pass every training stress case.
    let quality = training_quality(traces, &params)?;
    if has_legacy && training_quality(traces, reference).is_some_and(|old| old <= quality) {
        return None;
    }
    Some(params)
}
