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
                let mut stall_left = 0u32;
                let mut stall_countdown = 220u32;
                for copy in 0..2 {
                    for row in data.iter().filter(|r| {
                        r.stage == stage && r.second < half && (copy == 0 || r.second >= 0.)
                    }) {
                        if stall {
                            if stall_left > 0 {
                                stall_left -= 1;
                                continue;
                            }
                            stall_countdown = stall_countdown.saturating_sub(1);
                            if stall_countdown == 0 {
                                // About 180 ms of complete receiver loss (~45 rows).
                                stall_left = 44;
                                stall_countdown = 260;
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
        let sprint_gap = 0.08 - (l[SPRINT] - l[RUN]);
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
        let below = (l[RUN] - 0.08 - l[SPRINT]) * 1.001;
        if below > 0.0 {
            score += 12.0 * below.powi(2) + 2.0 * below;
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
    /// Steady part of the stage (not the running onset). Feature normalization
    /// uses only steady gait so an onset lag does not widen the class spread.
    steady: bool,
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
            // Include the running onset from 0.35 s so calibration learns the
            // same engagement speed that gameplay requires after a pace change.
            let features =
                model.classifier_features(sample.fresh_left && sample.fresh_right, sample.time);
            // Grade onset over the first 2 s after entering running so a
            // physically causal first-stride ramp is not charged as a steady
            // classification failure. Independent qualification separately
            // measures sustained duty and first-engagement latency.
            let onset = RUNNING_STAGES.contains(&r.stage) && r.second >= 0.35 && r.second < 2.0;
            TrainingPoint {
                stage: r.stage,
                // Include the running onset in training duty so a classifier
                // that waits for slow cadence confirmation is penalized.
                used: in_training(r)
                    || (RUNNING_STAGES.contains(&r.stage)
                        && r.second >= 0.35
                        && r.second < STAGES[r.stage].seconds as f64 / 2.0),
                onset,
                steady: in_training(r),
                level: x.hypot(y),
                features,
            }
        })
        .collect()
}

fn learn_norm(points: &[TrainingPoint], i: usize) -> Option<Norm> {
    let values = |stage| {
        points
            .iter()
            .filter(|p| p.steady && p.features.fresh && p.stage == stage)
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
}

/// Raw score quantiles are independent of the decision threshold and
/// state-machine timing. Compute them once per persisted feature mixture.
fn separation_envelope(points: &[TrainingPoint], c: &Classifier) -> (f64, f64) {
    let mut walk = Vec::new();
    let mut run = Vec::new();
    for p in points {
        if !p.used || !p.steady || !p.features.fresh {
            continue;
        }
        let walking = WALKING_STAGES.contains(&p.stage);
        let running = RUNNING_STAGES.contains(&p.stage);
        if !walking && !running {
            continue;
        }
        match c.score(&p.features) {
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

fn classify(points: &[TrainingPoint], c: &Classifier) -> Duty {
    let mut d = Duty::default();
    let mut state = ClassifierState::default();
    let mut last = usize::MAX;
    for p in points {
        let was = state.active;
        let active = state.update(&p.features, c);
        if p.steady {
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

/// Highest eligible normalized cutoff for the contact-led fallback: the
/// largest grid value that keeps at least 0.10 margin above the walking
/// envelope without crossing the running envelope. Returns `None` when no
/// cutoff separates walking from running.
#[cfg(test)]
fn contact_cutoff(walk_high: f64, run_low: f64) -> Option<f64> {
    [
        -0.60, -0.55, -0.50, -0.45, -0.40, -0.35, -0.30, -0.25, -0.20, -0.15, -0.10, -0.05, 0.0,
        0.05, 0.10, 0.15, 0.20, 0.25, 0.30, 0.35, 0.40, 0.45, 0.50, 0.55, 0.60,
    ]
    .into_iter()
    .rev()
    .find(|cut| {
        let persisted_cut = f64::from(*cut as f32);
        persisted_cut - walk_high >= 0.10 && run_low - persisted_cut >= 0.0
    })
}

/// Select only auxiliary evidence with consistent separation direction across
// every training perturbation. Training uses the same classifier state machine
// and persisted f32 coefficients as live movement.
fn fit_classifier(
    traces: &[Vec<TrainingPoint>],
    pace: &Params,
    reference_scale: f32,
) -> Option<Params> {
    let pooled: Vec<_> = traces.iter().flatten().copied().collect();
    let mut norm = std::array::from_fn(|i| learn_norm(&pooled, i));
    if norm[0].is_none() {
        eprintln!("Classifier training lacks distinct fresh speed medians for Speed walk and Run");
        return None;
    }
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
        // Timing-only mixtures: contact timing and stride cadence do not
        // depend on shoe signal amplitude, so they stay stable if the shoe
        // gain changes between calibration and later use.
        [0., 1., 1., 0.],
        [0., 1., 2., 0.],
        [0., 0., 1., 0.],
    ];
    let mut used = Vec::new();
    let mut best: Option<((usize, f64), Params)> = None;
    let mut best_gap = f64::NEG_INFINITY;
    let mut eligible = 0;
    let mut failures = [0usize; 5];
    // Full-dish sliding can reduce optical speed even as support time falls.
    // Try a contact-dominant mixture only if the original search failed and
    // contact separated consistently on every training perturbation.
    // Contact time can look like running during short brisk stance transfers.
    // Use the nominal trace to estimate the user's peak range. Search from
    // the midpoint toward brisk in 5% steps, taking the strongest entry
    // requirement that survives every training stress. Never gate release
    // on peak amplitude: full-dish slides can have low sustained counts.
    let typical_peak = |stage| {
        median(
            &traces[0]
                .iter()
                .filter(|p| p.stage == stage && p.steady && p.features.fresh)
                .map(|p| p.features.peak)
                .collect::<Vec<_>>(),
        )
    };
    let walk_peak = typical_peak(BRISK);
    let run_peak = typical_peak(RUN);
    // Contact timing is much less sensitive than raw optical strength to
    // cross-session shoe loading and signal-strength changes. Use the 1:2
    // contact/pace mixture only when the regular feature mixtures cannot
    // qualify.
    let contact_fallbacks = [[1., 0., 2., 0.], [0., 0., 1., 0.]];
    let is_contact = |w: [f64; 4]| contact_fallbacks.contains(&w);
    // Timing-only weights are evaluated only as peak-gated fallbacks below;
    // without the peak gate they can pass a training half and false-activate
    // on the held-out half of the same capture.
    for mut w in weights
        .into_iter()
        .filter(|w| w[0] > 0.0)
        .chain(contact_fallbacks)
    {
        if is_contact(w)
            && (norm[2].is_none()
                || !walk_peak.is_finite()
                || !run_peak.is_finite()
                || run_peak <= walk_peak)
        {
            continue;
        }
        for i in 0..4 {
            if norm[i].is_none() {
                w[i] = 0.0;
            }
        }
        if !is_contact(w) && used.contains(&w) {
            continue;
        }
        used.push(w);
        let mut template = pace.clone();
        persist_classifier(
            &mut template,
            &Classifier {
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
        let Some(scoring) = Classifier::from_params(&template) else {
            continue;
        };
        let (walk_high, run_low) = traces
            .iter()
            .map(|trace| separation_envelope(trace, &scoring))
            .fold((f64::NEG_INFINITY, f64::INFINITY), |(w, r), (tw, tr)| {
                (w.max(tw), r.min(tr))
            });
        best_gap = best_gap.max(run_low - walk_high);
        // Examine every cutoff that clears the envelope margins. The duty
        // replay tests the actual classifier state machine, so a lower cutoff
        // can be needed for running onset even when the highest grid cutoff
        // clears the static envelopes; walking duty keeps it honest.
        for cut in [
            -0.60, -0.55, -0.50, -0.45, -0.40, -0.35, -0.30, -0.25, -0.20, -0.15, -0.10, -0.05,
            0.0, 0.05, 0.10, 0.15, 0.20, 0.25, 0.30, 0.35, 0.40, 0.45, 0.50, 0.55, 0.60,
        ] {
            // Match the exact f32 thresholds that the runtime will load.
            let persisted_cut = f64::from(cut as f32);
            let walk_margin = persisted_cut - walk_high;
            let run_margin = run_low - persisted_cut;
            if walk_margin < 0.10 || run_margin < 0.0 {
                continue;
            }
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
                    .map(|t| {
                        let d = classify(t, &c);
                        let failed = d.failed_gates();
                        if failed.contains(&true) {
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
                let overlap_penalty =
                    2.0 * (0.30 - walk_margin).max(0.0) + 0.5 * (0.02 - run_margin).max(0.0);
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
                let cost = mean
                    + 0.5 * worst
                    + 0.05 * delay
                    + 0.03 * cut
                    + overlap_penalty
                    + 4.0 * onset_cost
                    + 0.0005 * w.iter().filter(|&&x| x > 0.0).count() as f64;
                // All candidates here have passed the duty and margin gates.
                // Prefer uninterrupted gaits, then use the existing loss.
                let rank = (ds.iter().map(|d| d.wrong_edges).sum::<usize>(), cost);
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
            "Classifier training across {} traces and {} feature/peak combinations (speed, cadence, contact, pace × cadence available {:?}): best running p10 minus walking p90 {best_gap:.3} (need ≥0.100), {eligible} cuts cleared margins, none qualified. First failing trace counts [walk, run, onset, idle, missing] {failures:?}",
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
    for &(stage, second, sprinting) in &r.timeline {
        if RUNNING_STAGES.contains(&stage) && second >= 1.0 {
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
    for t in traces {
        let r = replay(t, p);
        if pace_check(&r, false).is_err() {
            return None;
        }
        let (walk, run) = sprint_duty(&r, false);
        let stop_tail = {
            let stick = &r.train[STOP].stick;
            let keep = (stick.len() / 10).max(1).min(stick.len());
            &stick[stick.len() - keep..]
        };
        if walk > TRAIN_MAX_WALK_SPRINT_DUTY
            || run < TRAIN_MIN_RUN_SPRINT_DUTY
            || r.train[STILL].sprint.iter().any(|&v| v)
            || r.train[STOP]
                .sprint
                .iter()
                .zip(&r.train[STOP].moving)
                .any(|(&s, &m)| s && !m)
            || stop_tail.iter().any(|&v| v > MAX_IDLE_STICK)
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
    let pace = if two.pace_cadence_weight > 0.0 {
        two
    } else {
        reference.clone()
    };
    // The classifier's reference optical stream must match the runtime shadow
    // exactly: same pace dynamics, fixed reference optical gain, no cadence
    // boost, and no classifier.
    let mut shadow = pace.clone();
    shadow.speed_scale = reference.speed_scale;
    shadow.pace_cadence_weight = 0.0;
    shadow.sprint_classifier_enabled = 0.0;
    shadow.sprint_reference_scale = 0.0;
    let features: Vec<_> = traces.iter().map(|t| feature_trace(t, &shadow)).collect();
    let mut params = match fit_classifier(&features, &pace, reference.speed_scale) {
        Some(v) => v,
        None => {
            eprintln!("Learned fit skipped: no classifier qualified on training data");
            return None;
        }
    };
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
                    onset: RUNNING_STAGES.contains(&stage) && i < 200,
                    level: pace / 5.,
                    features: FeaturePoint {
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
        let params = fit_classifier(&[points.clone()], &profile, 1.).unwrap();
        assert!(params.sprint_contact_weight > params.sprint_speed_weight);
        let mut ambiguous = points.clone();
        for p in &mut ambiguous {
            p.features.x[2] = Some(1.2);
        }
        assert!(fit_classifier(&[points, ambiguous], &profile, 1.).is_none());
    }
}
