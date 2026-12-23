//! Guided, timestamped sensor capture and offline fitting of the real locomotion model.
//! Targets are relative joystick travel, not measured physical walking speed.

use crate::runtime::movement::{Model, SPRINT_RELEASE_RATIO};
use crate::sensors::valid_quaternion;
use crate::store::{Params, Store};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// Stage indices are persisted in saved calibration recordings.
pub(crate) mod stage_index {
    pub const STILL: usize = 0;
    pub const FINE: usize = 1;
    pub const WALK: usize = 2;
    pub const TURN: usize = 3;
    pub const BRISK: usize = 4;
    pub const RUN: usize = 5;
    pub const STOP: usize = 6;
}

use stage_index::{BRISK, FINE, RUN, STILL, STOP, TURN, WALK};

mod combined;

const WALKING_STAGES: [usize; 4] = [FINE, WALK, TURN, BRISK];
const FORWARD_GAIT_STAGES: [usize; 4] = [FINE, WALK, BRISK, RUN];
pub(crate) const MOVEMENT_STAGES: [usize; 5] = [FINE, WALK, TURN, BRISK, RUN];
const MIN_CAPTURE_SAMPLES_PER_SECOND: u64 = 15;
const CAPTURE_EDGE_TOLERANCE_SECONDS: f64 = 0.6;
const MAX_CAPTURE_SAMPLE_GAP_SECONDS: f64 = 0.5;
const MIN_CAPTURE_MOTION_COUNTS: f64 = 15.0;
const MIN_CAPTURE_TURN_DEGREES: f64 = 20.0;
const MAX_IDLE_STICK: f64 = 0.025;
const MIN_PACE_SEPARATION: f64 = 0.04;
const MAX_STOP_RESPONSE_SECONDS: f64 = 0.5;
const MIN_FINAL_STILLNESS_SECONDS: f64 = 1.5;
const MAX_WALK_SPRINT_DUTY: f64 = 0.10;
const MIN_RUN_SPRINT_DUTY: f64 = 0.90;

pub const STAGES: [Stage; 7] = [
    Stage {
        name: "Stand still",
        cue: "Stand still. Keep both feet still.",
        seconds: 6,
        target: 0.0,
    },
    Stage {
        name: "Fine movement",
        cue: "Take small, slow forward steps.",
        seconds: 10,
        target: 0.15,
    },
    Stage {
        name: "Walk normally",
        cue: "Walk forward at your usual pace.",
        seconds: 10,
        target: 0.40,
    },
    Stage {
        name: "Walk and turn",
        cue: "Keep walking normally while gently turning left and right.",
        seconds: 10,
        target: 0.40,
    },
    Stage {
        name: "Speed walk",
        cue: "Walk briskly without running.",
        seconds: 10,
        target: 0.65,
    },
    Stage {
        name: "Run",
        cue: "Run at a comfortable, safe pace.",
        seconds: 10,
        target: 0.90,
    },
    Stage {
        name: "Stop",
        cue: "Stop walking and stand still.",
        seconds: 6,
        target: 0.0,
    },
];

#[derive(Clone, Copy)]
pub struct Stage {
    pub name: &'static str,
    pub cue: &'static str,
    pub seconds: u64,
    pub target: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub time: Instant,
    pub q: [f64; 4],
    pub left: Option<(i16, i16)>,
    pub right: Option<(i16, i16)>,
    pub gl: bool,
    pub gr: bool,
    pub fresh_left: bool,
    pub fresh_right: bool,
}

impl Sample {
    fn valid(self) -> bool {
        self.fresh_left && self.fresh_right && valid_quaternion(self.q)
    }

    fn magnitude(self) -> f64 {
        [(self.gl, self.left), (self.gr, self.right)]
            .into_iter()
            .filter_map(|(ground, foot)| if ground { foot } else { None })
            .map(|(x, y)| (x as f64).hypot(y as f64))
            .fold(0.0, f64::max)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Prepare,
    Measure(usize),
    Done,
}

pub fn duration() -> u64 {
    STAGES.iter().map(|s| s.seconds).sum()
}

pub fn phase_at(elapsed: Duration, preparation: u64) -> (Phase, f64) {
    let elapsed_measurement = elapsed.as_secs_f64() - preparation as f64;

    if elapsed_measurement < 0.0 {
        return (Phase::Prepare, -elapsed_measurement);
    }

    let mut remaining = elapsed_measurement;

    for (stage_index, stage) in STAGES.iter().enumerate() {
        if remaining < stage.seconds as f64 {
            return (
                Phase::Measure(stage_index),
                stage.seconds as f64 - remaining,
            );
        }

        remaining -= stage.seconds as f64;
    }

    (Phase::Done, 0.0)
}

fn valid_prompt_label(elapsed: Duration, preparation: u64, stage: usize, second: f64) -> bool {
    let (phase, remaining) = phase_at(elapsed, preparation);
    if let Phase::Measure(expected) = phase {
        // Permit sub-microsecond serialization/rounding differences, not a
        // different prompted phase or a relabeled training/held-out sample.
        stage == expected
            && second.is_finite()
            && second >= 0.0
            && second < STAGES[expected].seconds as f64
            && (second - (STAGES[expected].seconds as f64 - remaining)).abs() <= 1e-6
    } else {
        false
    }
}

#[derive(Clone, Copy)]
pub struct Recorded {
    pub stage: usize,
    pub second: f64,
    pub sample: Sample,
    // Preserve both contact filters: older captures only have legacy confidence.
    pub gait_contact: Option<[bool; 2]>,
}

impl Recorded {
    fn gait_sample(&self) -> Sample {
        match self.gait_contact {
            Some([gl, gr]) => Sample {
                gl,
                gr,
                ..self.sample
            },
            None => self.sample,
        }
    }

    fn sample_for(&self, params: &Params) -> Sample {
        if crate::runtime::movement::PaceModel::from_param(params.pace_model).is_driven() {
            self.gait_sample()
        } else {
            self.sample
        }
    }
}

pub struct Run {
    pub start: Instant,
    pub preparation: u64,
    pub samples: Vec<Recorded>,
    rejected_samples: Vec<Recorded>,
    rejected: [Rejected; 7],
    fault: Option<String>,
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize)]
struct Rejected {
    direction: usize,
    left: usize,
    right: usize,
}

#[derive(Serialize, Deserialize)]
struct SavedSample {
    stage: usize,
    second: f64,
    elapsed_ns: u64,
    q: [f64; 4],
    left: Option<(i16, i16)>,
    right: Option<(i16, i16)>,
    gl: bool,
    gr: bool,
    fresh_left: bool,
    fresh_right: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gait_contact: Option<[bool; 2]>,
}

#[derive(Serialize, Deserialize)]
struct SavedRun {
    version: u32,
    preparation: u64,
    #[serde(default)]
    stages: Vec<String>,
    base: Params,
    rejected: [Rejected; 7],
    fault: Option<String>,
    samples: Vec<SavedSample>,
    #[serde(default)]
    rejected_samples: Vec<SavedSample>,
}

impl Run {
    pub fn mark_cancelled(&mut self) {
        self.fault
            .get_or_insert_with(|| "Calibration cancelled".into());
    }

    pub fn save(&self, base: &Params) -> Result<PathBuf, String> {
        let dir = Store::path().with_file_name("calibration");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let path = dir.join(format!("capture-{timestamp}.json"));
        let saved = self.snapshot(base);
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, &saved).map_err(|e| e.to_string())?;
        file.flush()
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;

        Ok(path)
    }

    fn snapshot(&self, base: &Params) -> SavedRun {
        let encode = |r: &Recorded| SavedSample {
            stage: r.stage,
            second: r.second,
            elapsed_ns: r
                .sample
                .time
                .saturating_duration_since(self.start)
                .as_nanos() as u64,
            q: r.sample.q,
            left: r.sample.left,
            right: r.sample.right,
            gl: r.sample.gl,
            gr: r.sample.gr,
            fresh_left: r.sample.fresh_left,
            fresh_right: r.sample.fresh_right,
            gait_contact: r.gait_contact,
        };

        SavedRun {
            version: 1,
            preparation: self.preparation,
            stages: STAGES.iter().map(|s| s.name.to_owned()).collect(),
            base: base.clone(),
            rejected: self.rejected,
            fault: self.fault.clone(),
            samples: self.samples.iter().map(encode).collect(),
            rejected_samples: self.rejected_samples.iter().map(encode).collect(),
        }
    }
}

impl SavedRun {
    fn into_run(self) -> Result<(Run, Params), String> {
        if self.version != 1 || self.preparation > 120 {
            return Err("Unsupported calibration capture".into());
        }

        let start = Instant::now();
        let mut samples = Vec::with_capacity(self.samples.len());
        let mut previous = None;

        for r in self.samples {
            if previous.is_some_and(|t| r.elapsed_ns <= t)
                || r.elapsed_ns > (self.preparation + duration()) * 1_000_000_000
                || !valid_prompt_label(
                    Duration::from_nanos(r.elapsed_ns),
                    self.preparation,
                    r.stage,
                    r.second,
                )
            {
                return Err("Invalid sample timestamp or stage in capture".into());
            }
            previous = Some(r.elapsed_ns);
            let sample = Sample {
                time: start + Duration::from_nanos(r.elapsed_ns),
                q: r.q,
                left: r.left,
                right: r.right,
                gl: r.gl,
                gr: r.gr,
                fresh_left: r.fresh_left,
                fresh_right: r.fresh_right,
            };

            if !sample.valid() {
                return Err("Invalid sensor sample in capture".into());
            }

            samples.push(Recorded {
                stage: r.stage,
                second: r.second,
                sample,
                gait_contact: r.gait_contact,
            });
        }

        Ok((
            Run {
                start,
                preparation: self.preparation,
                samples,
                rejected_samples: Vec::new(),
                rejected: self.rejected,
                fault: self.fault,
            },
            self.base,
        ))
    }
}

fn load_saved(path: &Path) -> Result<(Run, Params), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let saved: SavedRun =
        serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;

    saved.into_run()
}

/// Read-only replay for diagnosis; does not open USB devices or write settings.
pub fn replay_file(path: &Path) -> Result<Fit, String> {
    let (run, base) = load_saved(path)?;

    fit(&run, &base)
}

/// Fit the latest saved recording against the current selected profile.
fn latest_saved_run() -> Result<Run, String> {
    let dir = Store::path().with_file_name("calibration");
    let entries =
        std::fs::read_dir(&dir).map_err(|e| format!("Cannot read saved calibrations: {e}"))?;
    let mut latest: Option<(u128, PathBuf)> = None;

    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        let stamp = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("capture-"))
            .and_then(|n| n.strip_suffix(".json"))
            .and_then(|n| n.parse::<u128>().ok());

        if let Some(stamp) = stamp
            && latest
                .as_ref()
                .is_none_or(|(previous, _)| stamp > *previous)
        {
            latest = Some((stamp, path));
        }
    }

    let (_, path) = latest.ok_or_else(|| "No saved calibration recording found.".to_owned())?;
    let (run, _) = load_saved(&path)?;
    if run.samples.iter().any(|r| r.gait_contact.is_none()) {
        return Err("This older capture lacks the live gait contact flags. Record a fresh guided calibration before applying settings.".into());
    }
    eprintln!("Replaying saved calibration: {}", path.display());

    Ok(run)
}

pub fn fit_latest(base: &Params) -> Result<Fit, String> {
    fit(&latest_saved_run()?, base)
}

pub fn fit_latest_shoe_steering(base: &Params) -> Result<[f32; 6], String> {
    fit_shoe_steering(&latest_saved_run()?, base)
}

#[derive(Default)]
pub struct Capture {
    pub run: Option<Run>,
}

impl Capture {
    pub fn begin(&mut self, preparation: u64) {
        self.run = Some(Run {
            start: Instant::now(),
            preparation,
            samples: Vec::new(),
            rejected_samples: Vec::new(),
            rejected: [Rejected::default(); 7],
            fault: None,
        });
    }

    pub fn invalidate(&mut self, reason: &str) {
        if let Some(run) = &mut self.run {
            run.fault.get_or_insert_with(|| reason.to_owned());
        }
    }

    pub fn observe(&mut self, sample: Sample, gait_contact: [bool; 2]) -> bool {
        let Some(run) = &mut self.run else {
            return false;
        };
        if let (Phase::Measure(stage), left) = phase_at(
            sample.time.saturating_duration_since(run.start),
            run.preparation,
        ) {
            let recorded = Recorded {
                stage,
                second: STAGES[stage].seconds as f64 - left,
                sample,
                gait_contact: Some(gait_contact),
            };

            if sample.valid() {
                run.samples.push(recorded);
            } else {
                let rejected = &mut run.rejected[stage];
                rejected.direction += usize::from(!valid_quaternion(sample.q));
                rejected.left += usize::from(!sample.fresh_left);
                rejected.right += usize::from(!sample.fresh_right);
                run.rejected_samples.push(recorded);
            }
        }

        // Keep game output neutral until the UI finishes/cancels the run.
        true
    }
}

pub const KEYS: [&str; 34] = [
    "pace_model",
    "deadzone",
    "accuracy",
    "speed_scale",
    "accel_up",
    "accel_down",
    "sprint_threshold",
    "walk_speed_type",
    "cruise_enabled",
    "pace_cadence_floor",
    "pace_cadence_gate",
    "pace_cadence_weight",
    "sprint_reference_scale",
    "sprint_classifier_cut",
    "sprint_classifier_release",
    "sprint_classifier_delay",
    "sprint_classifier_floor",
    "sprint_speed_mid",
    "sprint_speed_scale",
    "sprint_speed_direction",
    "sprint_speed_weight",
    "sprint_cadence_mid",
    "sprint_cadence_scale",
    "sprint_cadence_direction",
    "sprint_cadence_weight",
    "sprint_contact_mid",
    "sprint_contact_scale",
    "sprint_contact_direction",
    "sprint_contact_weight",
    "sprint_stride_mid",
    "sprint_stride_scale",
    "sprint_stride_direction",
    "sprint_stride_weight",
    "sprint_classifier_enabled",
];

/// Apply the validated calibration atomically to its selected scope. The manual
/// slider setter invalidates learned models; it is not a calibration transaction.
pub fn calibrated_store(baseline: &Store, game: Option<&str>, params: &Params) -> Store {
    let mut next = baseline.clone();
    if let Some(id) = game {
        let overrides = next.game_overrides.entry(id.to_owned()).or_default();
        for key in KEYS {
            overrides.insert(key.to_owned(), params.get(key));
        }
    } else {
        let profile = next.profiles.entry(next.active.clone()).or_default();
        for key in KEYS {
            profile.set(key, params.get(key));
        }
    }
    next
}

/// Validate the effective profile that will actually be written, rather than a
/// hypothetical profile containing settings outside the calibration contract.
fn effective_candidate(base: &Params, params: &Params) -> Result<Params, String> {
    let mut baseline = Store::default();
    baseline
        .profiles
        .insert(baseline.active.clone(), base.clone());
    let global = calibrated_store(&baseline, None, params).effective(None);
    let game = calibrated_store(&baseline, Some("calibration-check"), params)
        .effective(Some("calibration-check"));
    if global != game || global != *params {
        return Err("Calibration writeback differs from the validated movement profile. No settings changed.".into());
    }
    if !global.valid_calibration_model() {
        return Err("Invalid learned movement parameters. No settings changed.".into());
    }
    Ok(global)
}

#[derive(Clone, Debug)]
pub struct Fit {
    pub params: Params,
    pub levels: [f64; 7],
    pub before_levels: [f64; 7],
    pub samples: usize,
    pub validation_error: f64,
    pub turning_degrees: f64,
    pub sprint_walk_fraction: f64,
    pub sprint_run_fraction: f64,
    pub stop_response_seconds: f64,
}

fn quantile(mut data: Vec<f64>, p: f64) -> f64 {
    if data.is_empty() {
        return f64::NAN;
    }

    data.sort_by(f64::total_cmp);

    data[((data.len() - 1) as f64 * p).round() as usize]
}

fn median(data: &[f64]) -> f64 {
    quantile(data.to_vec(), 0.5)
}

fn wrap(a: f64) -> f64 {
    (a + 180.0).rem_euclid(360.0) - 180.0
}

fn validate_capture(run: &Run) -> Result<f64, String> {
    if let Some(fault) = &run.fault {
        return Err(fault.clone());
    }

    let data = &run.samples;
    if data.iter().any(|r| {
        !r.sample.valid()
            || r.sample
                .time
                .checked_duration_since(run.start)
                .is_none_or(|elapsed| {
                    !valid_prompt_label(elapsed, run.preparation, r.stage, r.second)
                })
    }) || data
        .windows(2)
        .any(|w| w[1].sample.time <= w[0].sample.time)
    {
        return Err(
            "Invalid sensor sample, timestamp or prompted stage in capture. No settings changed."
                .into(),
        );
    }
    let mut model = Model::default();
    let mut headings = Vec::new();

    for i in 0..STAGES.len() {
        let part: Vec<_> = data.iter().filter(|r| r.stage == i).collect();

        if part.len() < (STAGES[i].seconds * MIN_CAPTURE_SAMPLES_PER_SECOND) as usize
            || part
                .first()
                .is_none_or(|r| r.second > CAPTURE_EDGE_TOLERANCE_SECONDS)
            || part.last().is_none_or(|r| {
                r.second < STAGES[i].seconds as f64 - CAPTURE_EDGE_TOLERANCE_SECONDS
            })
            || part.windows(2).any(|w| {
                w[1].sample
                    .time
                    .duration_since(w[0].sample.time)
                    .as_secs_f64()
                    > MAX_CAPTURE_SAMPLE_GAP_SECONDS
            })
        {
            return Err(format!(
                "Incomplete sensor data during {}: {} valid samples; invalid direction {}, missing left {}, missing right {}. Expected continuous readings from all three sensors. No settings changed.",
                STAGES[i].name,
                part.len(),
                run.rejected[i].direction,
                run.rejected[i].left,
                run.rejected[i].right
            ));
        }
        if i == TURN {
            for r in &part {
                model.update_at(&r.sample, &Params::default());
                headings.push(model.heading);
            }
        }
        if (FINE..STOP).contains(&i)
            && quantile(
                part.iter().map(|r| r.gait_sample().magnitude()).collect(),
                0.75,
            ) < MIN_CAPTURE_MOTION_COUNTS
        {
            return Err(format!("Not enough movement during {}.", STAGES[i].name));
        }
    }

    let first = headings[0];
    let spread = quantile(headings.iter().map(|h| wrap(h - first)).collect(), 0.95)
        - quantile(headings.iter().map(|h| wrap(h - first)).collect(), 0.05);

    if spread < MIN_CAPTURE_TURN_DEGREES {
        return Err(
            "Turning stage did not record enough rotation. Repeat and turn gently left and right."
                .into(),
        );
    }

    Ok(spread)
}

#[derive(Clone, Default)]
struct Portion {
    pace: Vec<f64>,  // time-window average joystick travel (whole gait cycle proxy)
    speed: Vec<f64>, // actual output speed before stick clipping, for sprint
    stick: Vec<f64>, // frame-level stick travel for idle checks
    sprint: Vec<bool>,
}

#[derive(Clone)]
struct Replay {
    train: [Portion; 7],
    held: [Portion; 7],
}

impl Replay {
    fn portion_mut(&mut self, stage: usize, held: bool) -> &mut Portion {
        if held {
            &mut self.held[stage]
        } else {
            &mut self.train[stage]
        }
    }

    fn levels(&self, held: bool) -> [f64; 7] {
        let data = if held { &self.held } else { &self.train };

        std::array::from_fn(|i| median(&data[i].pace))
    }
}

fn replay(data: &[Recorded], p: &Params) -> Replay {
    let mut model = Model::default();
    let mut result = Replay {
        train: std::array::from_fn(|_| Portion::default()),
        held: std::array::from_fn(|_| Portion::default()),
    };
    let mut bin: Option<(usize, bool, u64)> = None;
    let mut integral = 0.0;
    let mut weight = 0.0;
    let mut prev: Option<(Instant, f64)> = None;
    let flush =
        |result: &mut Replay, bin: Option<(usize, bool, u64)>, integral: f64, weight: f64| {
            if let Some((stage, held, _)) = bin {
                // 1-second pace windows tolerate alternating footfalls; reject incomplete windows.
                if weight >= 0.75 {
                    result.portion_mut(stage, held).pace.push(integral / weight);
                }
            }
        };

    for r in data {
        model.update_at(&r.sample_for(p), p);

        if r.second < 1.0 {
            prev = None;

            continue;
        }

        let (x, y) = model.stick(0.0);
        let level = x.hypot(y);
        let held = r.second >= STAGES[r.stage].seconds as f64 / 2.0;
        let next = (r.stage, held, r.second.floor() as u64);

        if bin != Some(next) {
            flush(&mut result, bin, integral, weight);
            bin = Some(next);
            integral = 0.0;
            weight = 0.0;
            prev = None;
        }

        let part = result.portion_mut(r.stage, held);
        part.speed.push(model.out_speed);
        part.stick.push(level);
        part.sprint.push(model.sprinting);

        if let Some((t, previous)) = prev {
            let dt = r.sample.time.duration_since(t).as_secs_f64();
            integral += (level + previous) * 0.5 * dt;
            weight += dt;
        }

        prev = Some((r.sample.time, level));
    }

    flush(&mut result, bin, integral, weight);

    result
}

fn loss(r: &Replay) -> f64 {
    let levels = r.levels(false);
    let mut error = 0.0;

    for i in STILL..STOP {
        let target = STAGES[i].target;
        error += (levels[i] - target).powi(2);
        let hi = quantile(r.train[i].pace.clone(), 0.90);
        let lo = quantile(r.train[i].pace.clone(), 0.10);

        if target == 0.0 {
            error += 4.0 * hi.powi(2);
        } else {
            error += 0.18 * (hi - lo).powi(2);
            error += 0.8 * (hi - 0.98).max(0.0).powi(2);
        }
    }

    error
}

fn pace_check(r: &Replay, held: bool) -> Result<(), String> {
    let data = if held { &r.held } else { &r.train };
    let l = r.levels(held);

    if l[..STOP].iter().any(|v| !v.is_finite()) || (held && !l[STOP].is_finite()) {
        return Err("Not enough complete one-second pace windows".into());
    }

    {
        let i = STILL;
        let idle = quantile(data[i].stick.clone(), 0.95);

        if idle > MAX_IDLE_STICK {
            return Err(format!(
                "{} still produces {:.1}% joystick travel (95th percentile)",
                STAGES[i].name,
                idle * 100.0
            ));
        }
    }
    // Check useful control range, not exact preselected target percentages.
    // The targets still guide optimization, but measured progression is decisive.
    if l[FINE] < 0.03 || l[FINE] > 0.40 {
        return Err(format!(
            "Fine steps produce {:.0}% travel; need detectable, low-speed movement",
            l[FINE] * 100.0
        ));
    }
    for (a, b) in [(FINE, WALK), (WALK, BRISK), (BRISK, RUN)] {
        if l[b] - l[a] < MIN_PACE_SEPARATION {
            return Err(format!(
                "{} ({:.0}%) and {} ({:.0}%) are too close to distinguish",
                STAGES[a].name,
                l[a] * 100.0,
                STAGES[b].name,
                l[b] * 100.0
            ));
        }
    }
    if l[TURN] < 0.03 {
        return Err("Walking while turning produces almost no movement".into());
    }
    if l[RUN] < 0.60 {
        return Err(format!(
            "Running reaches only {:.0}% of joystick travel",
            l[RUN] * 100.0
        ));
    }

    Ok(())
}

fn sprint_interval(r: &Replay) -> Result<(f64, f64), String> {
    let walking_quantile = |p| {
        WALKING_STAGES
            .into_iter()
            .map(|i| quantile(r.train[i].speed.clone(), p))
            .fold(0.0, f64::max)
    };
    // The release boundary must also be above the high walking envelope.
    // Use the midpoint between that conservative boundary and lower running envelope.
    let walk = walking_quantile(0.90) / SPRINT_RELEASE_RATIO;
    let run = quantile(r.train[RUN].speed.clone(), 0.20);

    if !run.is_finite() || run - walk < 0.10 {
        return Err(format!(
            "Sprint separation is insufficient: walking upper {:.2}, running lower {:.2} output units",
            walk, run
        ));
    }

    let lower = walk.max(1.0);
    let upper = run.min(8.0);

    if lower >= upper {
        return Err(format!(
            "Sprint interval {:.2}–{:.2} is outside the supported settings range",
            walk, run
        ));
    }

    Ok((lower, upper))
}

// Select only with training observations. A midpoint can satisfy the speed
// envelope but fail the real sprint debounce/hysteresis duty requirement.
fn training_sprint_candidate(
    data: &[Recorded],
    params: &Params,
    result: &Replay,
) -> Result<(Params, Replay, f64), String> {
    let (lower, upper) = sprint_interval(result)?;
    let mut last = (0.0, 0.0);
    for fraction in [0.5, 0.25, 0.75, 0.0, 1.0] {
        let mut candidate = params.clone();
        candidate.sprint_threshold = (lower + (upper - lower) * fraction) as f32;
        let replayed = replay(data, &candidate);
        last = sprint_duty(&replayed, false);
        if last.0 <= MAX_WALK_SPRINT_DUTY && last.1 >= MIN_RUN_SPRINT_DUTY {
            let cutoff = f64::from(candidate.sprint_threshold);
            return Ok((candidate, replayed, cutoff));
        }
    }
    Err(format!(
        "No training sprint threshold met both duty requirements (last walking {:.0}%, running {:.0}%)",
        last.0 * 100.0,
        last.1 * 100.0
    ))
}

fn sprint_check(r: &Replay, cutoff: f64) -> Result<(), String> {
    let walk = WALKING_STAGES
        .into_iter()
        .map(|i| quantile(r.held[i].speed.clone(), 0.75))
        .fold(0.0, f64::max);
    let run = quantile(r.held[RUN].speed.clone(), 0.25);

    if walk >= cutoff || run <= cutoff {
        return Err(format!(
            "Sprint threshold {:.2} did not separate held-out walking ({:.2}) and running ({:.2}) output units",
            cutoff, walk, run
        ));
    }

    Ok(())
}

fn describe(r: &Replay, held: bool) -> String {
    let levels = r.levels(held);

    STAGES
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{} {:.0}%", s.name, levels[i] * 100.0))
        .collect::<Vec<_>>()
        .join(", ")
}

fn stop_response(data: &[Recorded], p: &Params, noise: f64) -> Result<f64, String> {
    let mut stops = data.iter().filter(|r| r.stage == STOP);
    let first_stop = stops.next().ok_or("No measured final stop")?.second;
    let last_stop = stops.next_back().map_or(first_stop, |r| r.second);
    let last_motion = data
        .iter()
        .filter(|r| r.stage == STOP && r.gait_sample().magnitude() > noise)
        .map(|r| r.second)
        .next_back()
        .unwrap_or(0.0);

    if last_stop - last_motion.max(first_stop) < MIN_FINAL_STILLNESS_SECONDS {
        return Err("Final stop contains less than 1.5 seconds of measured stillness".into());
    }

    let mut model = Model::default();
    let mut last_output = last_motion;

    for r in data {
        model.update_at(&r.sample_for(p), p);

        if r.stage == STOP
            && r.second >= last_motion
            && (model.stick(0.0).0.hypot(model.stick(0.0).1) > MAX_IDLE_STICK || model.sprinting)
        {
            last_output = r.second;
        }
    }

    let response = (last_output - last_motion).max(0.0);

    if response > MAX_STOP_RESPONSE_SECONDS {
        return Err(format!(
            "Movement continued {:.2}s after the feet stopped",
            response
        ));
    }

    Ok(response)
}

fn sprint_duty(r: &Replay, held: bool) -> (f64, f64) {
    let data = if held { &r.held } else { &r.train };
    let fraction =
        |p: &Portion| p.sprint.iter().filter(|&&b| b).count() as f64 / p.sprint.len().max(1) as f64;

    (
        WALKING_STAGES
            .into_iter()
            .map(|i| fraction(&data[i]))
            .fold(0.0, f64::max),
        fraction(&data[RUN]),
    )
}

pub fn fit(run: &Run, base: &Params) -> Result<Fit, String> {
    let data = &run.samples;
    let turning_degrees = validate_capture(run)?;

    if ![
        base.base_scale,
        base.speed_multiplier,
        base.forward_sens,
        base.lateral_sens,
        base.back_sens,
    ]
    .iter()
    .all(|v| v.is_finite() && *v > 0.0)
    {
        return Err("Existing speed or direction gain is invalid.".into());
    }
    let idle: Vec<_> = data
        .iter()
        .filter(|r| r.stage == STILL && r.second >= 1.0 && r.second < 3.0)
        .map(|r| r.gait_sample().magnitude())
        .collect();
    let noise = quantile(idle, 0.99);
    let fine = quantile(
        data.iter()
            .filter(|r| r.stage == FINE && r.second >= 1.0 && r.second < 5.0)
            .map(|r| r.gait_sample().magnitude())
            .collect(),
        0.75,
    );

    if noise + 5.0 >= fine {
        return Err("Small steps cannot be separated from idle sensor noise. Repeat with clear small steps.".into());
    }

    let base_deadzone = (noise + 5.0).clamp(5.0, 300.0) as f32;
    let deadzones = [
        base_deadzone,
        (base_deadzone + 10.0).min(300.0),
        (fine * 0.25).max(base_deadzone as f64).min(300.0) as f32,
    ];
    let training = combined::training_traces(data);
    let clean_base = combined::without_learned(base);
    let (best, best_unqualified, optical) =
        select_pace_candidates(&training[0], &clean_base, deadzones);

    // Train a single new candidate without inspecting held-out observations.
    // Where a legacy candidate already works, compare its training performance
    // to the new profile before deciding which one to qualify.
    let reference = best
        .as_ref()
        .map(|candidate| &candidate.params)
        .or(optical.as_ref().map(|(_, params)| params));
    let learned =
        reference.and_then(|params| combined::fit_candidate(&training, params, best.is_some()));
    if let Some(params) = learned {
        let training_replay = replay(&training[0], &params);
        let candidate = PaceCandidate {
            score: loss(&training_replay),
            sprint_cutoff: f64::from(params.sprint_threshold),
            params,
            #[cfg(test)]
            replay: training_replay,
        };
        match qualify_pace_candidate(data, base, candidate, noise, turning_degrees) {
            Ok(fit) => return Ok(fit),
            Err(reason) => {
                eprintln!("Learned movement calibration rejected: {reason}");
                if best.is_none() {
                    return Err(reason);
                }
            }
        }
    }

    // Independently trained legacy calibration is an explicit fallback. It must
    // still pass every ordinary training/held-out gate on the actual recording.
    let Some(candidate) = best else {
        let detail = best_unqualified
            .map(|rejected| {
                format!(
                    "{}. Recorded pace fit: {}.",
                    rejected.reason, rejected.levels
                )
            })
            .unwrap_or_else(|| "No usable pace candidate".into());
        return Err(format!("{detail} No settings changed."));
    };
    qualify_pace_candidate(data, base, candidate, noise, turning_degrees)
}

fn qualify_pace_candidate(
    data: &[Recorded],
    base: &Params,
    candidate: PaceCandidate,
    noise: f64,
    turning_degrees: f64,
) -> Result<Fit, String> {
    let PaceCandidate {
        mut params,
        sprint_cutoff: cutoff,
        ..
    } = candidate;
    params.sprint_threshold = cutoff as f32;
    let params = effective_candidate(base, &params)?;
    let result = replay(data, &params);
    let levels = result.levels(true);
    let validation_error = (FINE..STOP)
        .map(|i| (levels[i] - STAGES[i].target).abs())
        .fold(0.0, f64::max);
    eprintln!(
        "Calibration training: {}; held-out: {}; sprint cutoff: {:.3}",
        describe(&result, false),
        describe(&result, true),
        cutoff
    );
    pace_check(&result, false)
        .and_then(|_| pace_check(&result, true))
        .and_then(|_| {
            if params.sprint_classifier_enabled >= 0.5 {
                Ok(())
            } else {
                sprint_check(&result, cutoff)
            }
        })
        .map_err(|reason| {
            format!(
                "{reason}. Held-out fit: {}. No settings changed.",
                describe(&result, true)
            )
        })?;
    if params.sprint_classifier_enabled >= 0.5 {
        if [&result.train[STILL], &result.held[STILL]]
            .into_iter()
            .any(|part| {
                part.sprint.iter().any(|&active| active)
                    || part.stick.iter().any(|&level| level > MAX_IDLE_STICK)
            })
        {
            return Err(
                "Learned movement was not neutral during measured stillness. No settings changed."
                    .into(),
            );
        }
        if params.pace_cadence_weight > 0.0 {
            let mut reference = combined::without_learned(&params);
            reference.speed_scale = params.sprint_reference_scale;
            let reference = replay(data, &reference);
            for held in [false, true] {
                let target = STAGES[FINE].target;
                let before = (reference.levels(held)[FINE] - target).abs();
                let after = (result.levels(held)[FINE] - target).abs();
                if !before.is_finite() || !after.is_finite() || after > before + 0.005 {
                    return Err(
                        "Cadence assistance reduced fine movement accuracy. No settings changed."
                            .into(),
                    );
                }
            }
        }
    }
    eprintln!("Selected params: {:?}", params);
    let stop_response_seconds = stop_response(data, &params, (noise + 5.0).max(5.0))?;
    let (sprint_walk_fraction, sprint_run_fraction) = sprint_duty(&result, true);
    let (training_walk, training_run) = sprint_duty(&result, false);

    if training_walk > MAX_WALK_SPRINT_DUTY || training_run < MIN_RUN_SPRINT_DUTY {
        return Err(format!(
            "Training sprint duty: walking {:.0}%, running {:.0}%. No settings changed.",
            training_walk * 100.0,
            training_run * 100.0
        ));
    }
    if sprint_walk_fraction > MAX_WALK_SPRINT_DUTY || sprint_run_fraction < MIN_RUN_SPRINT_DUTY {
        return Err(format!(
            "Held-out sprint output: walking {:.0}%, running {:.0}%. No settings changed.",
            sprint_walk_fraction * 100.0,
            sprint_run_fraction * 100.0
        ));
    }

    Ok(Fit {
        params,
        levels,
        before_levels: replay(data, base).levels(true),
        samples: data.len(),
        validation_error,
        turning_degrees,
        sprint_walk_fraction,
        sprint_run_fraction,
        stop_response_seconds,
    })
}

struct PaceCandidate {
    score: f64,
    params: Params,
    #[cfg(test)]
    replay: Replay,
    sprint_cutoff: f64,
}

struct RejectedPaceCandidate {
    score: f64,
    reason: String,
    levels: String,
}

#[cfg(test)]
fn select_pace_candidate(
    data: &[Recorded],
    base: &Params,
    deadzones: [f32; 3],
) -> (Option<PaceCandidate>, Option<RejectedPaceCandidate>) {
    let (best, rejected, _) = select_pace_candidates(data, base, deadzones);
    (best, rejected)
}

fn select_pace_candidates(
    data: &[Recorded],
    base: &Params,
    deadzones: [f32; 3],
) -> (
    Option<PaceCandidate>,
    Option<RejectedPaceCandidate>,
    Option<(f64, Params)>,
) {
    let mut optical: Option<(f64, Params)> = None;
    let mut best: Option<PaceCandidate> = None;
    let mut best_unqualified: Option<RejectedPaceCandidate> = None;

    for deadzone in deadzones {
        for accuracy in [0.0, 0.15, 0.30, 0.55, 0.80] {
            for (accel_up, accel_down) in [(0.20, 0.35), (0.30, 0.45), (0.45, 0.60)] {
                let mut candidate = base.clone();
                candidate.pace_model = 1.0;
                candidate.deadzone = deadzone;
                candidate.accuracy = accuracy;
                candidate.accel_up = accel_up;
                candidate.accel_down = accel_down;
                candidate.walk_speed_type = 0.0;
                candidate.cruise_enabled = 0.0;
                // Infer gain from unsaturated run replay, then test adjacent gains.
                candidate.speed_scale = 0.25;
                let low_gain_replay = replay(data, &candidate);
                let run_level = median(&low_gain_replay.train[RUN].pace);

                if !run_level.is_finite() || run_level <= 0.0 {
                    continue;
                }

                let gain = (0.25 * 0.90 / run_level).clamp(0.05, 20.0);

                for factor in [0.85, 1.0, 1.15] {
                    candidate.speed_scale = (gain * factor).clamp(0.05, 20.0) as f32;
                    let result = replay(data, &candidate);
                    let score = loss(&result);

                    if !score.is_finite() {
                        continue;
                    }
                    // Preserve a pace-only reference even when brisk and run optical
                    // magnitudes overlap; the cadence feature must earn separation.
                    if combined::optical_reference_ok(&result)
                        && optical.as_ref().is_none_or(|(cost, _)| score < *cost)
                    {
                        optical = Some((score, candidate.clone()));
                    }
                    // Select only from candidates that meet progression, idle and sprint
                    // criteria on TRAINING data. Never search on held-out observations.
                    if best.as_ref().is_some_and(|b| score >= b.score) {
                        continue;
                    }
                    match pace_check(&result, false)
                        .and_then(|_| training_sprint_candidate(data, &candidate, &result))
                    {
                        Ok((params, training_replay, cutoff)) => {
                            #[cfg(not(test))]
                            let _ = training_replay;
                            best = Some(PaceCandidate {
                                score,
                                params,
                                #[cfg(test)]
                                replay: training_replay,
                                sprint_cutoff: cutoff,
                            });
                        }
                        Err(reason)
                            if best_unqualified.as_ref().is_none_or(|b| score < b.score) =>
                        {
                            best_unqualified = Some(RejectedPaceCandidate {
                                score,
                                reason,
                                levels: describe(&result, false),
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    (best, best_unqualified, optical)
}

pub const SHOE_STEERING_KEYS: [&str; 6] = [
    "left_gait_yaw",
    "left_gait_yaw_fast",
    "right_gait_yaw",
    "right_gait_yaw_fast",
    "gait_yaw_fade_start",
    "gait_yaw_fade_end",
];

#[derive(Clone, Copy)]
struct SteeringMetrics {
    speed: f64,
    lateral: f64,
    angle_p90: f64,
    angle_rmse: f64,
}

impl SteeringMetrics {
    fn is_finite(self) -> bool {
        [self.speed, self.lateral, self.angle_p90, self.angle_rmse]
            .iter()
            .all(|value| value.is_finite())
    }

    fn regresses(self, reference: Self) -> bool {
        !self.is_finite()
            || !reference.is_finite()
            || (self.speed - reference.speed).abs() > 0.002
            || self.lateral > reference.lateral + 0.002
            || self.angle_p90 > reference.angle_p90 + 0.5
            || self.angle_rmse > reference.angle_rmse + 0.5
    }
}

pub fn fit_shoe_steering(run: &Run, profile: &Params) -> Result<[f32; 6], String> {
    validate_capture(run)?;
    if crate::runtime::movement::PaceModel::from_param(profile.pace_model)
        != crate::runtime::movement::PaceModel::Gait
        || profile.paired_steering < 0.5
        || profile.walk_speed_type >= 0.5
        || profile.cruise_enabled >= 0.5
    {
        return Err(
            "Shoe steering fit requires gait-adaptive, balanced, measured pace mode.".into(),
        );
    }
    if ![
        profile.speed_scale,
        profile.speed_multiplier,
        profile.base_scale,
    ]
    .iter()
    .all(|v| v.is_finite() && *v > 0.0)
    {
        return Err("Invalid existing pace scale.".into());
    }
    let mut base = profile.clone();
    base.heading_mode = 1.0;
    for key in SHOE_STEERING_KEYS {
        base.set(key, 0.0);
    }

    let (biases, fade) = select_shoe_steering(&run.samples, &base)?;
    let baseline_metrics = evaluate_shoe_steering(&run.samples, &base, [[0.0; 2]; 2], [0.0; 2]);
    let candidate_metrics = evaluate_shoe_steering(&run.samples, &base, biases, fade);

    // No selection on the held-out half. Reject if walking/turning or
    // running is worse beyond the declared measurement tolerance.
    for i in MOVEMENT_STAGES {
        if candidate_metrics[1][i].regresses(baseline_metrics[1][i]) {
            return Err(format!(
                "Held-out {} steering stability regressed. Settings unchanged.",
                STAGES[i].name
            ));
        }
    }

    let old_loss = [FINE, WALK, BRISK]
        .iter()
        .map(|&i| baseline_metrics[1][i].angle_rmse)
        .sum::<f64>();
    let new_loss = [FINE, WALK, BRISK]
        .iter()
        .map(|&i| candidate_metrics[1][i].angle_rmse)
        .sum::<f64>();

    if !new_loss.is_finite() || new_loss >= old_loss {
        return Err("Saved capture does not support a better shoe correction.".into());
    }

    // A correction that beats zero bias is not necessarily better than the
    // user's existing correction. Use that profile only as an acceptance
    // reference, never to rank or retune candidates against held-out data.
    let current_biases = [
        [profile.left_gait_yaw, profile.left_gait_yaw_fast],
        [profile.right_gait_yaw, profile.right_gait_yaw_fast],
    ];
    let current_fade = [profile.gait_yaw_fade_start, profile.gait_yaw_fade_end];
    if current_fade.iter().all(|v| v.is_finite())
        && current_fade[0] > 0.0
        && current_fade[1] > current_fade[0]
        && current_biases.iter().flatten().any(|&v| v != 0.0)
        && current_biases
            .iter()
            .flatten()
            .all(|v| v.is_finite() && v.abs() <= 30.0)
    {
        let current_metrics =
            evaluate_shoe_steering(&run.samples, &base, current_biases, current_fade);
        for i in MOVEMENT_STAGES {
            if candidate_metrics[1][i].regresses(current_metrics[1][i]) {
                return Err(format!(
                    "Held-out {} steering regressed against the existing correction. Settings unchanged.",
                    STAGES[i].name
                ));
            }
        }
        let current_loss = [FINE, WALK, BRISK]
            .iter()
            .map(|&i| current_metrics[1][i].angle_rmse)
            .sum::<f64>();
        if new_loss >= current_loss {
            return Err(
                "Saved capture does not improve the existing shoe correction. Settings unchanged."
                    .into(),
            );
        }
    }

    eprintln!("SHOE TRAINED {biases:?} fade={fade:?}");

    for i in MOVEMENT_STAGES {
        eprintln!(
            "SHOE HELD {} speed={:.4}->{:.4} lateral={:.4}->{:.4} p90={:.2}->{:.2} rmse={:.2}->{:.2}",
            STAGES[i].name,
            baseline_metrics[1][i].speed,
            candidate_metrics[1][i].speed,
            baseline_metrics[1][i].lateral,
            candidate_metrics[1][i].lateral,
            baseline_metrics[1][i].angle_p90,
            candidate_metrics[1][i].angle_p90,
            baseline_metrics[1][i].angle_rmse,
            candidate_metrics[1][i].angle_rmse
        );
    }

    Ok([
        biases[0][0],
        biases[0][1],
        biases[1][0],
        biases[1][1],
        fade[0],
        fade[1],
    ])
}

fn select_shoe_steering(
    samples: &[Recorded],
    base: &Params,
) -> Result<([[f32; 2]; 2], [f32; 2]), String> {
    // Reconstruct the nominal training trace before any stateful replay.
    // Otherwise a prior stage's held-out half influences the next stage.
    let training = combined::training_traces(samples);
    let samples = &training[0];
    let biases = fit_forward_shoe_biases(samples)?;
    let baseline_metrics = evaluate_shoe_steering(samples, base, [[0.0; 2]; 2], [0.0; 2]);
    let mut model = Model::default();
    let mut pace: [Vec<f64>; 7] = std::array::from_fn(|_| Vec::new());

    for r in samples {
        model.update_at(&r.sample_for(base), base);

        if r.second >= 1.0 && r.second < 5.0 {
            pace[r.stage].push(model.unscaled_gait_pace(base));
        }
    }

    let slow = median(&pace[BRISK]);
    let fast = median(&pace[RUN]);
    eprintln!("SHOE TRAIN PACE speedwalk={slow} run={fast}");

    if !slow.is_finite() || !fast.is_finite() || slow <= 0.0 || fast <= slow {
        return Err("Walking and running paces are not separated in the capture.".into());
    }

    // Select the fade only on training data; a distinct forward-run
    // stage represents a different gait, not evidence to extrapolate.
    let mut ranked_candidates = Vec::new();

    for fade_start_factor in [0.6, 0.8, 1.0] {
        for fade_end_factor in [0.2, 0.5, 0.8, 1.0] {
            let fade = [
                (slow * fade_start_factor) as f32,
                (slow + (fast - slow) * fade_end_factor) as f32,
            ];
            let candidate_metrics = evaluate_shoe_steering(samples, base, biases, fade);

            if candidate_metrics[0][RUN].angle_p90 <= baseline_metrics[0][RUN].angle_p90 + 0.3
                && candidate_metrics[0][RUN].lateral <= baseline_metrics[0][RUN].lateral + 0.001
            {
                let loss = FORWARD_GAIT_STAGES
                    .iter()
                    .map(|&i| candidate_metrics[0][i].angle_rmse)
                    .sum::<f64>();
                ranked_candidates.push((loss, fade));
            }
        }
    }

    ranked_candidates.sort_by(|left, right| left.0.total_cmp(&right.0));
    let (_, fade) = ranked_candidates
        .first()
        .ok_or("No shoe correction passed training stability checks.")?;

    Ok((biases, *fade))
}

fn evaluate_shoe_steering(
    samples: &[Recorded],
    base: &Params,
    biases: [[f32; 2]; 2],
    fade: [f32; 2],
) -> [[SteeringMetrics; 7]; 2] {
    let params = Params {
        left_gait_yaw: biases[0][0],
        left_gait_yaw_fast: biases[0][1],
        right_gait_yaw: biases[1][0],
        right_gait_yaw_fast: biases[1][1],
        gait_yaw_fade_start: fade[0],
        gait_yaw_fade_end: fade[1],
        ..base.clone()
    };
    let mut model = Model::default();
    let mut data: [[Vec<(f64, f64, f64)>; 7]; 2] =
        std::array::from_fn(|_| std::array::from_fn(|_| Vec::new()));

    for record in samples {
        model.update_at(&record.sample_for(&params), &params);

        if record.second < 1.0 {
            continue;
        }

        let (x, y) = model.stick_for_game(None, &params);
        let half = usize::from(record.second >= STAGES[record.stage].seconds as f64 / 2.);
        data[half][record.stage].push((x.hypot(y), x.abs(), x.atan2(y).to_degrees()));
    }

    let result: [[SteeringMetrics; 7]; 2] = std::array::from_fn(|h| {
        std::array::from_fn(|i| {
            let observations = &data[h][i];
            let count = observations.len().max(1) as f64;
            let moving: Vec<_> = observations.iter().filter(|v| v.0 > 0.05).collect();
            let moving_count = moving.len().max(1) as f64;

            SteeringMetrics {
                speed: observations.iter().map(|v| v.0).sum::<f64>() / count,
                lateral: observations.iter().map(|v| v.1).sum::<f64>() / count,
                angle_p90: quantile(moving.iter().map(|v| v.2.abs()).collect(), 0.9),
                angle_rmse: (moving.iter().map(|v| v.2 * v.2).sum::<f64>() / moving_count).sqrt(),
            }
        })
    });

    result
}

fn fit_forward_shoe_biases(samples: &[Recorded]) -> Result<[[f32; 2]; 2], String> {
    let mut biases = [[0.0f32; 2]; 2];

    for (side, bias) in biases.iter_mut().enumerate() {
        let mut sum_pace = 0.0;
        let mut sum_angle = 0.0;
        let mut sum_pace_squared = 0.0;
        let mut sum_pace_angle = 0.0;
        let mut sample_count = 0.0;

        for record in samples {
            if !FORWARD_GAIT_STAGES.contains(&record.stage)
                || record.second < 1.0
                || record.second >= 5.0
            {
                continue;
            }

            let sample = record.gait_sample();
            let (grounded, foot) = if side == 0 {
                (sample.gl, sample.left)
            } else {
                (sample.gr, sample.right)
            };

            if let (true, Some((a, b))) = (grounded, foot) {
                let (a, b) = (-f64::from(a), f64::from(b));
                let magnitude = a.hypot(b);

                if magnitude < 100.0 {
                    continue;
                }

                let pace_fraction = ((magnitude.max(200.0) / 200.0).ln()
                    / (3000.0f64 / 200.0).ln())
                .clamp(0.0, 1.0);
                let angle_degrees = a.atan2(b).to_degrees();
                sum_pace += pace_fraction;
                sum_angle += angle_degrees;
                sum_pace_squared += pace_fraction * pace_fraction;
                sum_pace_angle += pace_fraction * angle_degrees;
                sample_count += 1.0;
            }
        }

        let denominator = sample_count * sum_pace_squared - sum_pace * sum_pace;

        if sample_count <= 100.0 || denominator <= 0.0 {
            return Err("Not enough varied forward shoe readings.".into());
        }

        let slope = (sample_count * sum_pace_angle - sum_pace * sum_angle) / denominator;
        let intercept = (sum_angle - slope * sum_pace) / sample_count;
        *bias = [intercept as f32, (intercept + slope) as f32];
    }
    if biases
        .iter()
        .flatten()
        .any(|v| !v.is_finite() || v.abs() > 30.0)
    {
        return Err("Shoe directional bias is too large or inconsistent; repeat the forward gait recording.".into());
    }
    Ok(biases)
}

#[cfg(test)]
mod tests;
