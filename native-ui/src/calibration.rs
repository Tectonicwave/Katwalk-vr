//! Guided, timestamped sensor capture and offline fitting of the real locomotion model.
//! Targets are relative joystick travel, not measured physical walking speed.

use crate::runtime::movement::{Model, SPRINT_RELEASE_RATIO};
use crate::sensors::valid_quaternion;
use crate::store::{Params, Store};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Number of guided calibration stages. Stage indices are persisted in saved
/// calibration recordings; new stages are appended so version-1 captures keep
/// their original indices and timing.
pub const STAGE_COUNT: usize = 12;

pub mod stage_index {
    pub const STILL: usize = 0;
    pub const FINE: usize = 1;
    pub const WALK: usize = 2;
    pub const TURN: usize = 3;
    pub const BRISK: usize = 4;
    pub const RUN: usize = 5;
    pub const STOP: usize = 6;
    pub const SHUFFLE: usize = 7;
    pub const DIAGONAL: usize = 8;
    pub const CIRCLE: usize = 9;
    pub const REVERSE: usize = 10;
    pub const SPRINT: usize = 11;
}

use stage_index::{
    BRISK, CIRCLE, DIAGONAL, FINE, REVERSE, RUN, SHUFFLE, SPRINT, STILL, STOP, TURN, WALK,
};

mod combined;
mod evidence;

// Walking envelope used for sprint false-activation checks. Includes every
// non-sprint locomotion style the user was prompted to perform.
const WALKING_STAGES: [usize; 8] = [FINE, SHUFFLE, WALK, DIAGONAL, TURN, CIRCLE, REVERSE, BRISK];
const RUNNING_STAGES: [usize; 2] = [RUN, SPRINT];
const FORWARD_GAIT_STAGES: [usize; 5] = [FINE, WALK, BRISK, RUN, SPRINT];
pub const MOVEMENT_STAGES: [usize; 10] = [
    FINE, SHUFFLE, WALK, DIAGONAL, TURN, CIRCLE, REVERSE, BRISK, RUN, SPRINT,
];

/// Prompt order for new captures. Stop stays last while the new movement
/// stages are inserted before brisk/run/sprint. Existing stage indices are
/// unchanged, so version-1 captures can be replayed without relabeling.
pub const CAPTURE_ORDER: [usize; STAGE_COUNT] = [
    STILL, FINE, WALK, SHUFFLE, DIAGONAL, TURN, CIRCLE, REVERSE, BRISK, RUN, SPRINT, STOP,
];
const LEGACY_ORDER: [usize; 7] = [STILL, FINE, WALK, TURN, BRISK, RUN, STOP];
const LEGACY_STAGES: [usize; 7] = [STILL, FINE, WALK, TURN, BRISK, RUN, STOP];
const MIN_CAPTURE_SAMPLES_PER_SECOND: u64 = 15;
const CAPTURE_EDGE_TOLERANCE_SECONDS: f64 = 0.6;
const MAX_CAPTURE_SAMPLE_GAP_SECONDS: f64 = 0.5;
const MIN_CAPTURE_MOTION_COUNTS: f64 = 15.0;
const MIN_CAPTURE_TURN_DEGREES: f64 = 20.0;
const MAX_IDLE_STICK: f64 = 0.025;
const MIN_PACE_SEPARATION: f64 = 0.04;
const MAX_STOP_RESPONSE_SECONDS: f64 = 0.2;
const MIN_FINAL_STILLNESS_SECONDS: f64 = 1.5;
const MAX_WALK_SPRINT_DUTY: f64 = 0.10;
const MIN_RUN_SPRINT_DUTY: f64 = 0.90;
/// Required relative margin between walking/running envelopes and the selected
/// sprint threshold so normal variation still activates or releases sprint.
const SPRINT_THRESHOLD_MARGIN: f64 = 0.04;
/// Maximum held-out forward direction error (90th percentile) in the gait
/// stages used to predict gameplay steering.
const MAX_FORWARD_DIRECTION_ERROR_DEGREES: f64 = 18.0;

/// Stage definitions are indexed by stage_index. Prompts play in CAPTURE_ORDER.
pub const STAGES: [Stage; STAGE_COUNT] = [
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
        cue: "Stop moving and stand still.",
        seconds: 6,
        target: 0.0,
    },
    Stage {
        name: "Shuffle steps",
        cue: "Take quick, short shuffle steps forward.",
        seconds: 8,
        target: 0.10,
    },
    Stage {
        name: "Diagonal movement",
        cue: "Keep walking while steering gently forward-left and forward-right.",
        seconds: 10,
        target: 0.40,
    },
    Stage {
        name: "Walk in a circle",
        cue: "Walk at your usual pace in a steady circle.",
        seconds: 10,
        target: 0.40,
    },
    Stage {
        name: "Backward and sideways",
        cue: "Walk backward, then take sideways steps left and right.",
        seconds: 10,
        target: 0.25,
    },
    Stage {
        name: "Sprint",
        cue: "Sprint at a faster running pace.",
        seconds: 8,
        target: 0.98,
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

/// Playback position (1-based) of a stage in the active prompt order.
pub fn capture_position(stage: usize) -> Option<usize> {
    CAPTURE_ORDER
        .iter()
        .position(|&id| id == stage)
        .map(|i| i + 1)
}

// Guided voice playback and the physical change of pace take time.
// Version 3 records those transitions too, before the full measured stage.
// Keep old timestamps and the simulator's existing prompt schedule intact.
pub fn guided_stage_seconds(stage: usize) -> u64 {
    STAGES[stage].seconds + lead_seconds(stage, 3)
}
pub fn guided_duration() -> u64 {
    CAPTURE_ORDER.into_iter().map(guided_stage_seconds).sum()
}
fn lead_seconds(stage: usize, version: u32) -> u64 {
    if version == 3 && matches!(stage, BRISK | RUN) {
        2
    } else {
        0
    }
}
fn phase_at_order(
    elapsed: Duration,
    preparation: u64,
    order: &[usize],
    version: u32,
) -> (Phase, f64) {
    let elapsed_measurement = elapsed.as_secs_f64() - preparation as f64;

    if elapsed_measurement < 0.0 {
        return (Phase::Prepare, -elapsed_measurement);
    }

    let mut remaining = elapsed_measurement;

    for &stage_id in order {
        let seconds = STAGES[stage_id].seconds + lead_seconds(stage_id, version);
        if remaining < seconds as f64 {
            return (Phase::Measure(stage_id), seconds as f64 - remaining);
        }

        remaining -= seconds as f64;
    }

    (Phase::Done, 0.0)
}

pub fn phase_at(elapsed: Duration, preparation: u64) -> (Phase, f64) {
    phase_at_order(elapsed, preparation, &CAPTURE_ORDER, 2)
}

fn valid_prompt_label_order(
    elapsed: Duration,
    preparation: u64,
    stage: usize,
    second: f64,
    order: &[usize],
    version: u32,
) -> bool {
    let (phase, remaining) = phase_at_order(elapsed, preparation, order, version);
    if let Phase::Measure(expected) = phase {
        // Permit sub-microsecond serialization/rounding differences, not a
        // different prompted phase or a relabeled training/held-out sample.
        stage == expected
            && second.is_finite()
            && second >= -(lead_seconds(stage, version) as f64)
            && second < STAGES[expected].seconds as f64
            && (second - (STAGES[expected].seconds as f64 - remaining)).abs() <= 1e-6
    } else {
        false
    }
}

fn smooth_step(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

fn keyed_prompt(t: f64, keys: &[(f64, f64)]) -> f64 {
    if t <= keys[0].0 {
        return keys[0].1;
    }
    for pair in keys.windows(2) {
        let (t0, v0) = pair[0];
        let (t1, v1) = pair[1];
        if t < t1 {
            return v0 + (v1 - v0) * smooth_step((t - t0) / (t1 - t0));
        }
    }
    keys.last().map_or(0.0, |key| key.1)
}

/// Prompted travel direction relative to the body for guided validation. Only
/// guided calibration uses this intent; unlabeled recordings never get labels.
pub fn prompt_direction(stage: usize, second: f64) -> f64 {
    match stage {
        DIAGONAL => 45.0 * (std::f64::consts::TAU * 0.2 * second).sin(),
        REVERSE => keyed_prompt(
            second,
            &[
                (0.0, 0.0),
                (0.6, 180.0),
                (3.0, 180.0),
                (3.6, 90.0),
                (5.0, 90.0),
                (5.6, -90.0),
                (7.0, -90.0),
                (7.8, 0.0),
                (10.0, 0.0),
            ],
        ),
        _ => 0.0,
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
    rejected: [Rejected; STAGE_COUNT],
    fault: Option<String>,
    version: u32,
    available: [bool; STAGE_COUNT],
}

impl Run {
    pub fn phase(&self, elapsed: Duration) -> (Phase, f64) {
        phase_at_order(elapsed, self.preparation, self.order(), self.version)
    }
    fn order(&self) -> &'static [usize] {
        if self.version == 1 {
            &LEGACY_ORDER
        } else {
            &CAPTURE_ORDER
        }
    }

    fn available(&self, stage: usize) -> bool {
        self.available.get(stage).copied().unwrap_or(false)
    }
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
    #[serde(default)]
    rejected: Vec<Rejected>,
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
        crate::secure_fs::create_shared_dir(&dir).map_err(|e| e.to_string())?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let path = dir.join(format!("capture-{timestamp}.json"));
        let saved = self.snapshot(base);
        let bytes = serde_json::to_vec(&saved).map_err(|e| e.to_string())?;
        crate::secure_fs::atomic_create(&path, &bytes, 0o600).map_err(|e| e.to_string())?;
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
            version: self.version,
            preparation: self.preparation,
            stages: self
                .order()
                .iter()
                .map(|&id| STAGES[id].name.to_owned())
                .collect(),
            base: base.clone(),
            rejected: self.rejected.to_vec(),
            fault: self.fault.clone(),
            samples: self.samples.iter().map(encode).collect(),
            rejected_samples: self.rejected_samples.iter().map(encode).collect(),
        }
    }
}

impl SavedRun {
    fn into_run(self) -> Result<(Run, Params), String> {
        if !(1..=3).contains(&self.version) || self.preparation > 120 {
            return Err("Unsupported calibration capture".into());
        }
        if !self.base.valid_calibration_model() {
            return Err("Invalid base parameters in calibration capture".into());
        }
        let legacy = self.version == 1;
        let order: &[usize] = if legacy {
            &LEGACY_ORDER
        } else {
            &CAPTURE_ORDER
        };
        let mut available = [!legacy; STAGE_COUNT];
        if legacy {
            for stage in LEGACY_STAGES {
                available[stage] = true;
            }
        }
        let order_duration: u64 = order
            .iter()
            .map(|&stage| STAGES[stage].seconds + lead_seconds(stage, self.version))
            .sum();

        let start = Instant::now();
        let mut samples = Vec::with_capacity(self.samples.len());
        let mut previous = None;

        for r in self.samples {
            if r.stage >= STAGE_COUNT
                || !available[r.stage]
                || previous.is_some_and(|t| r.elapsed_ns <= t)
                || r.elapsed_ns > (self.preparation + order_duration) * 1_000_000_000
                || !valid_prompt_label_order(
                    Duration::from_nanos(r.elapsed_ns),
                    self.preparation,
                    r.stage,
                    r.second,
                    order,
                    self.version,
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
                rejected: std::array::from_fn(|i| {
                    self.rejected.get(i).copied().unwrap_or_default()
                }),
                fault: self.fault,
                version: self.version,
                available,
            },
            self.base,
        ))
    }
}

fn load_saved(path: &Path) -> Result<(Run, Params), String> {
    let bytes = crate::secure_fs::read_shared_bounded(path, 16 * 1024 * 1024)
        .map_err(|error| error.to_string())?;
    let saved: SavedRun = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;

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
        self.begin_version(preparation, Instant::now(), 3);
    }

    pub fn begin_at(&mut self, preparation: u64, start: Instant) {
        self.begin_version(preparation, start, 2);
    }

    fn begin_version(&mut self, preparation: u64, start: Instant, version: u32) {
        self.run = Some(Run {
            start,
            preparation,
            samples: Vec::new(),
            rejected_samples: Vec::new(),
            rejected: [Rejected::default(); STAGE_COUNT],
            fault: None,
            version,
            available: [true; STAGE_COUNT],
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
        if let (Phase::Measure(stage), left) =
            run.phase(sample.time.saturating_duration_since(run.start))
        {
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

pub const KEYS: [&str; 43] = [
    "paired_steering",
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
    "sprint_entry_peak",
    "run_stance_left",
    "run_stance_right",
    "sprint_stance_left",
    "sprint_stance_right",
    "sprint_effort_hz",
    "sprint_duty_left",
    "sprint_duty_right",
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
    pub levels: [f64; STAGE_COUNT],
    pub before_levels: [f64; STAGE_COUNT],
    pub samples: usize,
    pub validation_error: f64,
    pub turning_degrees: f64,
    pub sprint_walk_fraction: f64,
    pub sprint_run_fraction: f64,
    pub stop_response_seconds: f64,
    /// Confidence from capture coverage, held-out directional stability and
    /// sprint separation and movement quality, in 0..=1.
    pub confidence: f64,
    pub recommendations: Vec<String>,
    pub validation_direction_before: f64,
    pub validation_direction_after: f64,
    pub validation_moving_before: f64,
    pub validation_moving_after: f64,
    pub sprint_onset_fraction: f64,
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
    let order = run.order();
    if data.iter().any(|r| {
        r.stage >= STAGE_COUNT
            || !run.available(r.stage)
            || !r.sample.valid()
            || r.sample
                .time
                .checked_duration_since(run.start)
                .is_none_or(|elapsed| {
                    !valid_prompt_label_order(
                        elapsed,
                        run.preparation,
                        r.stage,
                        r.second,
                        order,
                        run.version,
                    )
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

    for i in 0..STAGE_COUNT {
        if !run.available(i) {
            continue;
        }
        let part: Vec<_> = data.iter().filter(|r| r.stage == i).collect();

        let lead = lead_seconds(i, run.version);
        if part.iter().filter(|r| r.second >= 0.).count()
            < (STAGES[i].seconds * MIN_CAPTURE_SAMPLES_PER_SECOND) as usize
            || part
                .first()
                .is_none_or(|r| r.second + lead as f64 > CAPTURE_EDGE_TOLERANCE_SECONDS)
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
        if MOVEMENT_STAGES.contains(&i)
            && quantile(
                part.iter()
                    .filter(|r| r.second >= 0.)
                    .map(|r| r.gait_sample().magnitude())
                    .collect(),
                0.75,
            ) < MIN_CAPTURE_MOTION_COUNTS
        {
            return Err(format!(
                "Not enough movement during {}. Repeat only this movement.",
                STAGES[i].name
            ));
        }
    }

    let spread = if headings.is_empty() {
        0.0
    } else {
        let first = headings[0];
        quantile(headings.iter().map(|h| wrap(h - first)).collect(), 0.95)
            - quantile(headings.iter().map(|h| wrap(h - first)).collect(), 0.05)
    };

    if run.available(TURN) && spread < MIN_CAPTURE_TURN_DEGREES {
        return Err(
            "Turning stage did not record enough rotation. Repeat only the turn stage and turn gently left and right."
                .into(),
        );
    }

    Ok(spread)
}

#[derive(Clone, Default)]
struct Portion {
    pace: Vec<f64>,  // time-window average joystick travel (whole gait cycle proxy)
    speed: Vec<f64>, // manual sprint decision signal
    stick: Vec<f64>, // frame-level stick travel for idle checks
    sprint: Vec<bool>,
    moving: Vec<bool>,
    direction: Vec<f64>,
    frames: usize,
}

#[derive(Clone)]
struct Replay {
    train: [Portion; STAGE_COUNT],
    held: [Portion; STAGE_COUNT],
    timeline: Vec<(usize, f64, bool)>,
}

impl Replay {
    fn portion_mut(&mut self, stage: usize, held: bool) -> &mut Portion {
        if held {
            &mut self.held[stage]
        } else {
            &mut self.train[stage]
        }
    }

    fn levels(&self, held: bool) -> [f64; STAGE_COUNT] {
        let data = if held { &self.held } else { &self.train };

        std::array::from_fn(|i| median(&data[i].pace))
    }
}

// Older cues have no preparation lead. The first two seconds include
// reaction and acceleration. Keep every sample in the live timeline for
// onset and transitions. Only the steady window starts later.
fn pace_warmup(data: &[Recorded]) -> [f64; STAGE_COUNT] {
    let mut start = [1.; STAGE_COUNT];
    for stage in [BRISK, RUN] {
        if data
            .iter()
            .find(|r| r.stage == stage)
            .is_some_and(|r| r.second >= 0.)
        {
            start[stage] = 2.;
        }
    }
    start
}

fn replay(data: &[Recorded], p: &Params) -> Replay {
    let mut model = Model::default();
    let mut result = Replay {
        train: std::array::from_fn(|_| Portion::default()),
        held: std::array::from_fn(|_| Portion::default()),
        timeline: Vec::with_capacity(data.len()),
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

    let warmup = pace_warmup(data);
    for r in data {
        model.update_at(&r.sample_for(p), p);
        result.timeline.push((r.stage, r.second, model.sprinting));

        if r.second < warmup[r.stage] {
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
        part.speed.push(model.manual_sprint_speed());
        part.stick.push(level);
        part.sprint.push(model.sprinting);
        let moving = model.out_speed > 0.05 || level > 0.025;
        part.moving.push(moving);
        part.frames += 1;
        if moving {
            let (sx, sy) = model.stick_for_game(None, p);
            let expected = prompt_direction(r.stage, r.second);
            part.direction
                .push(wrap(sx.atan2(sy).to_degrees() - expected));
        }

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

    for i in 0..STAGE_COUNT {
        if i == STOP || r.train[i].pace.is_empty() {
            continue;
        }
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

    // The STOP cue includes human reaction time. Score braking separately
    // from the last measured foot motion in select_pace_candidates.
    error
}

fn stage_present(r: &Replay, i: usize) -> bool {
    !r.train[i].pace.is_empty() || !r.held[i].pace.is_empty()
}

fn stage_used(data: &[Portion], r: &Replay, i: usize) -> bool {
    !data[i].pace.is_empty() && stage_present(r, i)
}

fn pace_check(r: &Replay, held: bool) -> Result<(), String> {
    pace_check_inner(r, held, false)
}
fn pace_check_inner(r: &Replay, held: bool, stressed: bool) -> Result<(), String> {
    check_pace_targets(r, held, stressed, false)
}

// Judge the optional Sprint travel target separately from loss of control.
// A low-travel Sprint must still beat brisk walking, sustain the running
// range and improve on the previous profile without worsening the Sprint/Run ratio.
fn usable_sprint_travel(r: &Replay, baseline: &Replay) -> bool {
    let l = r.levels(true);
    let b = baseline.levels(true);
    let (walk, run) = sprint_duty(r, true);
    walk <= MAX_WALK_SPRINT_DUTY
        && run >= MIN_RUN_SPRINT_DUTY
        && l[SPRINT] >= 0.60
        && l[SPRINT] >= l[BRISK] + MIN_PACE_SEPARATION
        && l[SPRINT] > b[SPRINT]
        && b[RUN] > 0.
        && l[SPRINT] * b[RUN] >= b[SPRINT] * l[RUN]
}

fn check_pace_targets(
    r: &Replay,
    held: bool,
    stressed: bool,
    sprint_advisory: bool,
) -> Result<(), String> {
    let data = if held { &r.held } else { &r.train };
    let l = r.levels(held);
    let active = |i: usize| stage_present(r, i) && stage_used(data, r, i);

    if (0..STAGE_COUNT).any(|i| active(i) && !l[i].is_finite()) {
        return Err("Not enough complete one-second pace windows".into());
    }

    if active(STILL) {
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
    if active(FINE) && (l[FINE] < 0.03 || l[FINE] > 0.40) {
        return Err(format!(
            "Fine steps produce {:.0}% travel; need detectable, low-speed movement",
            l[FINE] * 100.0
        ));
    }
    for (a, b) in [(FINE, WALK), (WALK, BRISK), (BRISK, RUN)] {
        if !active(a) || !active(b) || l[b] - l[a] >= MIN_PACE_SEPARATION {
            continue;
        }
        // Never tolerate a reversal or compress the fine control range.
        // Under gain stress, accept a smaller positive margin. On real
        // data, only the Run boundary has a second output to separate it.
        let (walk, run) = sprint_duty(r, held);
        let separated_by_sprint =
            a == BRISK && walk <= MAX_WALK_SPRINT_DUTY && run >= MIN_RUN_SPRINT_DUTY;
        if l[b] <= l[a] || a == FINE || !(stressed || separated_by_sprint) {
            return Err(format!(
                "{} ({:.0}%) and {} ({:.0}%) are too close to distinguish",
                STAGES[a].name,
                l[a] * 100.0,
                STAGES[b].name,
                l[b] * 100.0
            ));
        }
    }
    // Running and sprinting share the sprint state; near full stick deflection
    // leaves little room for an output increase. Require sprint not to collapse
    // below running, while the duty gates verify both running stages engage.
    if !sprint_advisory && active(RUN) && active(SPRINT) && l[SPRINT] + 0.08 < l[RUN] {
        return Err(format!(
            "{} joystick travel ({:.1}%) fell more than 8 percentage points below {} ({:.1}%). Sprint needs at least {:.1}%",
            STAGES[SPRINT].name,
            l[SPRINT] * 100.0,
            STAGES[RUN].name,
            l[RUN] * 100.0,
            (l[RUN] - 0.08).max(0.75) * 100.0
        ));
    }
    for i in [SHUFFLE, DIAGONAL, TURN, CIRCLE, REVERSE] {
        if active(i) && l[i] < 0.03 {
            return Err(format!("{} produces almost no movement", STAGES[i].name));
        }
    }
    if active(RUN) && l[RUN] < 0.60 {
        return Err(format!(
            "Running reaches only {:.0}% of joystick travel",
            l[RUN] * 100.0
        ));
    }
    if !sprint_advisory && active(SPRINT) && l[SPRINT] < 0.75 {
        return Err(format!(
            "Sprinting reaches only {:.0}% of joystick travel",
            l[SPRINT] * 100.0
        ));
    }
    // Speed consistency: stride-to-stride pace windows must stay in a bounded
    // band around the learned level, not only in their median.
    for i in [WALK, BRISK, RUN, SPRINT] {
        if !active(i) {
            continue;
        }
        let median = l[i].abs().max(0.05);
        let spread = quantile(data[i].pace.clone(), 0.90) - quantile(data[i].pace.clone(), 0.10);
        if !spread.is_finite() || spread > 0.80 * median + 0.05 {
            return Err(format!(
                "{} pace is inconsistent between strides",
                STAGES[i].name
            ));
        }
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
            "Sprint separation is insufficient: walking upper {:.2}, running lower {:.2} including the release margin. Keep brisk walking and running distinct throughout each stage",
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
    let mut best: Option<(f64, Params, Replay, f64)> = None;
    for fraction in [
        0.5, 0.45, 0.55, 0.35, 0.65, 0.25, 0.75, 0.15, 0.85, 0.0, 1.0,
    ] {
        let mut candidate = params.clone();
        candidate.sprint_threshold = (lower + (upper - lower) * fraction) as f32;
        let replayed = replay(data, &candidate);
        last = sprint_duty(&replayed, false);
        if last.0 <= MAX_WALK_SPRINT_DUTY && last.1 >= MIN_RUN_SPRINT_DUTY {
            // Prefer the threshold with the largest margin to both duty limits,
            // with a small preference for a centered threshold.
            let margin = (MAX_WALK_SPRINT_DUTY - last.0).min(last.1 - MIN_RUN_SPRINT_DUTY)
                - 0.02 * (fraction - 0.5).abs();
            if best.as_ref().is_none_or(|(score, ..)| margin > *score) {
                let cutoff = f64::from(candidate.sprint_threshold);
                best = Some((margin, candidate, replayed, cutoff));
            }
        }
    }
    best.map(|(_, params, replayed, cutoff)| (params, replayed, cutoff))
        .ok_or_else(|| {
            format!(
                "No training sprint threshold met both duty requirements (last walking {:.0}%, running {:.0}%)",
                last.0 * 100.0,
                last.1 * 100.0
            )
        })
}

// Only count switches away from the prompted gait within a stage.
// A normal engagement after the run cue does not count as instability.
fn wrong_sprint_edge(running: bool, previous: bool, current: bool) -> bool {
    previous == running && current != running
}

fn training_sprint_edges(r: &Replay) -> usize {
    WALKING_STAGES
        .into_iter()
        .chain(RUNNING_STAGES)
        .map(|stage| {
            let running = RUNNING_STAGES.contains(&stage);
            r.train[stage]
                .sprint
                .windows(2)
                .filter(|pair| wrong_sprint_edge(running, pair[0], pair[1]))
                .count()
        })
        .sum()
}

/// Re-select the manual sprint threshold against every training perturbation,
/// not only the unperturbed capture. A threshold that separates the exact
/// recording can still false-trigger on a slightly louder walking pass.
fn retune_training_threshold(traces: &[Vec<Recorded>], params: &Params) -> Option<(Params, f64)> {
    let first = replay(&traces[0], params);
    let (lower, upper) = sprint_interval(&first).ok()?;
    let mut best = None;
    for fraction in [1.0, 0.9, 0.8, 0.7, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1, 0.0] {
        let mut candidate = params.clone();
        candidate.sprint_threshold = (lower + (upper - lower) * fraction) as f32;
        let cutoff = f64::from(candidate.sprint_threshold);
        let mut ok = true;
        let mut switches = 0;
        for trace in traces {
            let r = replay(trace, &candidate);
            let (walk, run) = sprint_duty(&r, false);
            switches += training_sprint_edges(&r);
            if walk > MAX_WALK_SPRINT_DUTY
                || run < MIN_RUN_SPRINT_DUTY
                || r.train[STILL].sprint.iter().any(|&active| active)
                || r.train[STILL]
                    .stick
                    .iter()
                    .any(|&level| level > MAX_IDLE_STICK)
            {
                ok = false;
                break;
            }
        }
        // Prefer fewer false starts and running dropouts. Keep the higher
        // threshold on ties and stop as soon as no switch can be improved.
        if ok && best.as_ref().is_none_or(|(n, _, _)| switches < *n) {
            best = Some((switches, candidate, cutoff));
            if switches == 0 {
                break;
            }
        }
    }
    best.map(|(_, p, c)| (p, c))
}

fn sprint_check(r: &Replay, cutoff: f64) -> Result<(), String> {
    let walk = WALKING_STAGES
        .into_iter()
        .filter(|&i| !r.held[i].speed.is_empty())
        .map(|i| quantile(r.held[i].speed.clone(), 0.75))
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max);
    let run = quantile(r.held[RUN].speed.clone(), 0.25);

    if walk * (1.0 + SPRINT_THRESHOLD_MARGIN) >= cutoff
        || run * (1.0 - SPRINT_THRESHOLD_MARGIN) <= cutoff
    {
        return Err(format!(
            "Sprint threshold {:.2} did not separate held-out walking ({:.2}) and running ({:.2}) output units with safety margin",
            cutoff, walk, run
        ));
    }

    Ok(())
}

fn forward_direction_check(data: &[Recorded], params: &Params) -> Result<(), String> {
    let mut model = Model::default();
    let mut errors: [Vec<f64>; STAGE_COUNT] = std::array::from_fn(|_| Vec::new());
    for r in data {
        model.update_at(&r.sample_for(params), params);
        if r.second < 1.0
            || !matches!(
                r.stage,
                FINE | SHUFFLE | WALK | TURN | CIRCLE | BRISK | RUN | SPRINT
            )
        {
            continue;
        }
        let (x, y) = model.stick_for_game(None, params);
        if x.hypot(y) > 0.05 {
            errors[r.stage].push(x.atan2(y).to_degrees().abs());
        }
    }
    let mut failures = Vec::new();
    for stage in [FINE, SHUFFLE, WALK, TURN, CIRCLE, BRISK, RUN, SPRINT] {
        if errors[stage].len() >= 20 {
            let angle = quantile(std::mem::take(&mut errors[stage]), 0.90);
            if angle > MAX_FORWARD_DIRECTION_ERROR_DEGREES {
                failures.push(format!("{} {angle:.1}°", STAGES[stage].name));
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Forward error above {MAX_FORWARD_DIRECTION_ERROR_DEGREES:.0}° at the 90th percentile ({})",
            failures.join(", ")
        ))
    }
}

fn steering_advice(data: &[Recorded], params: &Params) -> String {
    let Err(reason) = forward_direction_check(data, params) else {
        return String::new();
    };
    let mut message = format!(" {reason}.");
    if params.paired_steering < 0.5 {
        let balanced = Params {
            paired_steering: 1.0,
            ..params.clone()
        };
        if forward_direction_check(data, &balanced).is_ok() {
            let before = replay(data, params);
            let after = replay(data, &balanced);
            if direction_validation(&after, &before, |i| stage_present(&after, i))
                .is_ok_and(|d| d.cand_rmse < d.base_rmse)
            {
                message.push_str(" Balanced foot steering passed the direction check and reduced held-out error. Try enabling it before recalibrating.");
            }
        }
    }
    message
}

/// Replay deterministic training-only perturbations of the capture. A profile
/// must keep fine movement, progression, stopping and sprint duty under
/// realistic speed/amplitude/tempo variation, not only on the exact recording.
fn perturbation_check(data: &[Recorded], params: &Params) -> Result<bool, String> {
    let mut marginal = false;
    for (index, trace) in combined::training_traces(data).into_iter().enumerate() {
        let r = replay(&trace, params);
        evidence::require_windows(data, &r, false)?;
        pace_check_inner(&r, false, index != 0)?;
        let levels = r.levels(false);
        marginal |= levels[BRISK] - levels[WALK] < MIN_PACE_SEPARATION
            || levels[RUN] - levels[BRISK] < MIN_PACE_SEPARATION;
        let (walk, run) = sprint_duty(&r, false);
        marginal |= run < MIN_RUN_SPRINT_DUTY;
        if walk > MAX_WALK_SPRINT_DUTY || run < combined::TRAIN_MIN_RUN_SPRINT_FLOOR {
            return Err(format!(
                "Perturbed capture sprint duty: walking {:.0}%, running {:.0}%",
                walk * 100.0,
                run * 100.0
            ));
        }
        if r.train[STILL].sprint.iter().any(|&active| active)
            || r.train[STILL]
                .stick
                .iter()
                .any(|&level| level > MAX_IDLE_STICK)
        {
            return Err("Perturbed capture produced movement or sprint during stillness".into());
        }
    }
    Ok(marginal)
}

fn describe(r: &Replay, held: bool) -> String {
    let levels = r.levels(held);

    STAGES
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != STOP && levels[*i].is_finite())
        .map(|(i, s)| format!("{} {:.0}%", s.name, levels[i] * 100.0))
        .collect::<Vec<_>>()
        .join(", ")
}

fn stop_response_parts(data: &[Recorded], p: &Params, noise: f64) -> (f64, f64) {
    let mut stops = data.iter().filter(|r| r.stage == STOP);
    let Some(first_stop) = stops.next().map(|r| r.second) else {
        return (0.0, 0.0);
    };
    let last_stop = stops.next_back().map_or(first_stop, |r| r.second);
    let last_motion = data
        .iter()
        .filter(|r| r.stage == STOP && r.gait_sample().magnitude() > noise)
        .map(|r| r.second)
        .next_back()
        .unwrap_or(0.0);
    let stillness = last_stop - last_motion.max(first_stop);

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

    ((last_output - last_motion).max(0.0), stillness)
}

fn stop_response(data: &[Recorded], p: &Params, noise: f64) -> Result<f64, String> {
    let (response, stillness) = stop_response_parts(data, p, noise);
    if stillness < MIN_FINAL_STILLNESS_SECONDS {
        return Err("Final stop contains less than 1.5 seconds of measured stillness".into());
    }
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
    let walk = WALKING_STAGES
        .into_iter()
        .filter(|&i| !data[i].sprint.is_empty())
        .map(|i| fraction(&data[i]))
        .fold(0.0, f64::max);
    let run = RUNNING_STAGES
        .into_iter()
        .filter(|&i| !data[i].sprint.is_empty())
        .map(|i| fraction(&data[i]))
        .fold(1.0, f64::min);

    (walk, run)
}

fn onset_sprint_duty(r: &Replay, stage: usize) -> (f64, usize) {
    // Count the start of a running stage too: gameplay sprint duty includes the
    // ramp into running, while the steady 1-second windows do not.
    let mut frames = 0usize;
    let mut active = 0usize;
    for &(s, second, sprinting) in &r.timeline {
        if s == stage && second >= 0.35 {
            frames += 1;
            active += usize::from(sprinting);
        }
    }
    (active as f64 / frames.max(1) as f64, frames)
}

#[derive(Clone, Copy, Default)]
struct StageQuality {
    direction_rmse: f64,
    direction_count: usize,
    moving_fraction: f64,
}

fn stage_quality(r: &Replay, stage: usize) -> StageQuality {
    let p = &r.held[stage];
    let count = p.direction.len();
    let direction_rmse = if count >= 30 {
        (p.direction.iter().map(|e| e * e).sum::<f64>() / count as f64).sqrt()
    } else {
        f64::NAN
    };
    let moving_fraction = if p.frames > 0 {
        p.moving.iter().filter(|&&m| m).count() as f64 / p.frames as f64
    } else {
        f64::NAN
    };
    StageQuality {
        direction_rmse,
        direction_count: count,
        moving_fraction,
    }
}

fn overall_direction_rms(r: &Replay) -> (f64, usize) {
    let mut sum = 0.0;
    let mut count = 0usize;
    for &stage in &MOVEMENT_STAGES {
        for &error in &r.held[stage].direction {
            sum += error * error;
            count += 1;
        }
    }
    (
        if count > 0 {
            (sum / count as f64).sqrt()
        } else {
            f64::NAN
        },
        count,
    )
}

struct DirectionValidation {
    base_rmse: f64,
    cand_rmse: f64,
    moving_before: f64,
    moving_after: f64,
}

fn direction_validation(
    result: &Replay,
    baseline: &Replay,
    available: impl Fn(usize) -> bool,
) -> Result<DirectionValidation, String> {
    let (base_rms, _) = overall_direction_rms(baseline);
    let (cand_rms, _) = overall_direction_rms(result);
    let mut moving_before_sum = 0.0;
    let mut moving_after_sum = 0.0;
    let mut moving_stages = 0usize;
    for &stage in &MOVEMENT_STAGES {
        if !available(stage) {
            continue;
        }
        let before = stage_quality(baseline, stage);
        let after = stage_quality(result, stage);
        if before.direction_count >= 30 && after.direction_count >= 30 {
            let tolerance = before.direction_rmse * 0.06 + 0.25;
            if after.direction_rmse > before.direction_rmse + tolerance {
                return Err(format!(
                    "{} direction accuracy worsened on held-out movement ({:.2} -> {:.2} deg). Repeat that movement or adjust the harness; no settings changed.",
                    STAGES[stage].name, before.direction_rmse, after.direction_rmse
                ));
            }
        }
        // Guard against stuck or non-responsive small steps. A moderate drop
        // against an unusually high baseline is not stuck movement when the
        // candidate still moves through most frames; fail only when movement is
        // lost outright or collapses relative to the baseline.
        if matches!(stage, FINE | SHUFFLE)
            && (!after.moving_fraction.is_finite()
                || after.moving_fraction < 0.50
                || after.moving_fraction < before.moving_fraction - 0.30)
        {
            return Err(format!(
                "{} responsiveness dropped on held-out movement ({:.0}% -> {:.0}% moving frames). No settings changed.",
                STAGES[stage].name,
                before.moving_fraction * 100.0,
                after.moving_fraction * 100.0
            ));
        }
        if before.moving_fraction.is_finite() && after.moving_fraction.is_finite() {
            moving_before_sum += before.moving_fraction;
            moving_after_sum += after.moving_fraction;
            moving_stages += 1;
        }
    }
    if base_rms.is_finite() && cand_rms.is_finite() && cand_rms > base_rms * 1.03 + 0.20 {
        return Err(format!(
            "Overall held-out direction accuracy worsened ({:.2} -> {:.2} deg). No settings changed.",
            base_rms, cand_rms
        ));
    }
    let denom = moving_stages.max(1) as f64;
    Ok(DirectionValidation {
        base_rmse: if base_rms.is_finite() {
            base_rms
        } else {
            cand_rms
        },
        cand_rmse: cand_rms,
        moving_before: moving_before_sum / denom,
        moving_after: moving_after_sum / denom,
    })
}

// Decide before pace and sprint training so every downstream replay sees
// the same shoe estimator. Only compare observed first halves, never the
// repeated suffix of a training trace or the capture validation partition.
fn select_steering(training: &[Vec<Recorded>], base: &mut Params) {
    if base.paired_steering >= 0.5 || training.is_empty() {
        return;
    }
    let single = Params {
        pace_model: 1.0,
        walk_speed_type: 0.0,
        cruise_enabled: 0.0,
        ..base.clone()
    };
    let paired = Params {
        paired_steering: 1.0,
        ..single.clone()
    };
    let improves = training.iter().all(|trace| {
        let before = replay(trace, &single);
        let after = replay(trace, &paired);
        let rms = |r: &Replay, i: usize| {
            let angles = &r.train[i].direction;
            if angles.is_empty() {
                return f64::NAN;
            }
            (angles.iter().map(|x| x * x).sum::<f64>() / angles.len() as f64).sqrt()
        };
        // Require a repeatable benefit on both straight gait and turns.
        // Keep independent fine, angled and reverse checks in qualification.
        rms(&after, WALK) < rms(&before, WALK) && rms(&after, TURN) < rms(&before, TURN)
    });
    if improves {
        base.paired_steering = 1.0;
        eprintln!("Balanced shoe steering improved walking and turning on every training trace");
    }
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

    evidence::stationary(data, noise + 5.0);
    if noise + 5.0 >= fine {
        return Err("Small steps cannot be separated from idle sensor noise. Repeat with clear small steps.".into());
    }

    // Prefer the current deadzone. If it already masks most measured
    // fine slides, replay a second candidate between idle noise and fine
    // movement rather than increasing the threshold and masking even more.
    // Use only training samples and keep every held-out gate unchanged.
    let noise_deadzone = (noise + 5.0).clamp(5.0, 300.0) as f32;
    let base_deadzone = base.deadzone.clamp(5.0, 300.0);
    let alternative = if noise_deadzone > base_deadzone {
        noise_deadzone
    } else if f64::from(base_deadzone) >= fine {
        (0.5 * (f64::from(noise_deadzone) + fine)) as f32
    } else {
        (base_deadzone + 10.0).min(300.0)
    };
    let deadzones = [base_deadzone, alternative];
    let training = combined::training_traces(data);
    let mut clean_base = combined::without_learned(base);
    select_steering(&training, &mut clean_base);
    let (best, best_unqualified, optical) =
        select_pace_candidates(&training[0], &clean_base, deadzones, noise);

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
    let Some(mut candidate) = best else {
        let detail = best_unqualified
            .map(|rejected| {
                // Diagnostics only, after training has exhausted every candidate.
                let direction = steering_advice(data, &rejected.params);
                format!(
                    "{}.{} Training stop response {:.0} ms. Recorded training pace: {}.",
                    rejected.reason,
                    direction,
                    rejected.response * 1000.,
                    rejected.levels
                )
            })
            .unwrap_or_else(|| "No usable pace candidate".into());
        return Err(format!("{detail} No settings changed."));
    };
    if let Some((params, cutoff)) = retune_training_threshold(&training, &candidate.params) {
        candidate.params = params;
        candidate.sprint_cutoff = cutoff;
    }
    qualify_pace_candidate(data, base, candidate, noise, turning_degrees)
}

fn quiet_reverse_tail(data: &[Recorded], deadzone: f64) -> usize {
    let end = STAGES[REVERSE].seconds as usize;
    let mut quiet = 0;
    for second in (end / 2..end).rev() {
        let mut first = None;
        let mut last = None;
        for r in data
            .iter()
            .filter(|r| r.stage == REVERSE && r.second.floor() == second as f64)
        {
            let s = r.gait_sample();
            if !s.fresh_left
                || !s.fresh_right
                || s.magnitude() >= deadzone
                || last.is_some_and(|t| r.second - t > 0.05)
            {
                return if end / 2 - quiet >= 2 { quiet } else { 0 };
            }
            first.get_or_insert(r.second);
            last = Some(r.second);
        }
        if !first.zip(last).is_some_and(|(a, b)| b - a >= 0.95) {
            break;
        }
        quiet += 1;
    }
    if end / 2 - quiet >= 2 { quiet } else { 0 }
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
    let mut result = replay(data, &params);
    let mut baseline = replay(data, base);
    // The last part of a backward/sideways prompt can be quiet. Score
    // travel only through the last active second, retaining every frame
    // for idle, sprint, direction, responsiveness and stopping checks.
    let mut notes = Vec::new();
    let tail = quiet_reverse_tail(data, f64::from(base.deadzone.min(params.deadzone)));
    if tail > 0 {
        for replay in [&mut result, &mut baseline] {
            let pace = &mut replay.held[REVERSE].pace;
            if pace.len() == STAGES[REVERSE].seconds as usize / 2 {
                pace.truncate(pace.len() - tail);
            }
        }
        notes.push(format!("The last {tail} seconds of backward and sideways movement were quiet. Check both directions before adjusting sensitivity."));
    }
    let available = |stage: usize| stage_present(&result, stage);
    let levels = result.levels(true);
    let before_levels = baseline.levels(true);
    let validation_error = MOVEMENT_STAGES
        .into_iter()
        .filter(|&i| available(i) && levels[i].is_finite())
        .map(|i| (levels[i] - STAGES[i].target).abs())
        .fold(0.0, f64::max);
    let base_validation_error = MOVEMENT_STAGES
        .into_iter()
        .filter(|&i| available(i) && before_levels[i].is_finite())
        .map(|i| (before_levels[i] - STAGES[i].target).abs())
        .fold(0.0, f64::max);
    eprintln!(
        "Calibration median joystick travel, training: {}; held-out: {}; sprint cutoff: {:.3}",
        describe(&result, false),
        describe(&result, true),
        cutoff
    );
    if std::env::var_os("KATWALK_CAL_DIAG").is_some() {
        eprintln!(
            "Baseline held-out joystick travel: {}",
            describe(&baseline, true)
        );
    }
    evidence::report(&result);
    let advisory = (levels[SPRINT] < 0.75 || levels[SPRINT] + 0.08 < levels[RUN])
        && usable_sprint_travel(&result, &baseline);
    if advisory {
        notes.push(format!("Sprint travel improved from {:.0}% to {:.0}%, while Run reaches {:.0}%. Check fast slides before increasing speed.",before_levels[SPRINT]*100.,levels[SPRINT]*100.,levels[RUN]*100.));
    }
    let marginal = evidence::require_windows(data, &result, false)
        .and_then(|_| evidence::require_windows(data, &result, true))
        .and_then(|_| pace_check(&result, false).map_err(|e| format!("Training: {e}")))
        .and_then(|_| {
            check_pace_targets(&result, true, false, advisory).map_err(|e| format!("Held-out: {e}"))
        })
        .and_then(|_| {
            if params.sprint_classifier_enabled >= 0.5 {
                Ok(())
            } else {
                sprint_check(&result, cutoff)
            }
        })
        .and_then(|_| forward_direction_check(data, &params))
        .and_then(|_| perturbation_check(data, &params))
        .map_err(|reason| {
            format!(
                "{reason}. Held-out joystick travel: {}. No settings changed.",
                describe(&result, true)
            )
        })?;
    if marginal {
        notes.push("Sensor variation reduced pace separation or running engagement. Check transitions before increasing speed.".to_owned());
    }
    if levels[RUN] - levels[BRISK] < MIN_PACE_SEPARATION
        || result.levels(false)[RUN] - result.levels(false)[BRISK] < MIN_PACE_SEPARATION
    {
        notes.push(format!("Speed Walk and Run rely on the sprint button ({:.1}% and {:.1}% stick travel). Check that your game uses this button.",levels[BRISK]*100.,levels[RUN]*100.));
    }
    for stage in [FINE, SHUFFLE] {
        let before = stage_quality(&baseline, stage).moving_fraction;
        let after = stage_quality(&result, stage).moving_fraction;
        if available(stage) && after < before - 0.06 {
            notes.push(format!("{} responded on {:.0}% of frames, down from {:.0}%. Check short steps before changing deadzone.",STAGES[stage].name,after*100.,before*100.));
        }
    }
    let direction = direction_validation(&result, &baseline, available)?;
    let mut onset_min = 1.0_f64;
    for stage in RUNNING_STAGES {
        if !available(stage) {
            continue;
        }
        let (onset, frames) = onset_sprint_duty(&result, stage);
        if frames >= 20 {
            onset_min = onset_min.min(onset);
            if onset < 0.80 {
                return Err(format!(
                    "{} sprint engages too slowly ({:.0}% of onset frames). Repeat that running stage or keep safer settings. No settings changed.",
                    STAGES[stage].name,
                    onset * 100.0
                ));
            }
        }
    }
    let (base_walk, base_run) = sprint_duty(&baseline, true);
    let base_stop = stop_response_parts(data, base, (noise + 5.0).max(5.0)).0;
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
            let mut fine_warning = false;
            for held in [false, true] {
                let target = STAGES[FINE].target;
                let before = (reference.levels(held)[FINE] - target).abs();
                let after = (result.levels(held)[FINE] - target).abs();
                if after > before + 0.005 && !fine_warning {
                    fine_warning = true;
                    notes.push("Cadence assistance changed fine-step travel. Check small steps before adjusting sensitivity.".to_owned());
                }
                if !before.is_finite() || !after.is_finite() {
                    return Err(
                        "Cadence assistance reduced fine movement accuracy. No settings changed."
                            .into(),
                    );
                }
            }
        }
    }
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
    if base_run.is_finite() && sprint_run_fraction + 0.03 < base_run {
        return Err(format!(
            "Running sprint consistency dropped against the existing profile ({:.0}% -> {:.0}%). No settings changed.",
            base_run * 100.0,
            sprint_run_fraction * 100.0
        ));
    }
    if base_walk.is_finite() && sprint_walk_fraction > base_walk + 0.02 {
        return Err(format!(
            "Walking sprint false activation increased ({:.0}% -> {:.0}%). No settings changed.",
            base_walk * 100.0,
            sprint_walk_fraction * 100.0
        ));
    }
    if stop_response_seconds > base_stop + 0.05 {
        return Err(format!(
            "Stopping response worsened ({:.0} -> {:.0} ms). No settings changed.",
            base_stop * 1000.0,
            stop_response_seconds * 1000.0
        ));
    }
    if base_validation_error.is_finite() && validation_error > base_validation_error + 0.02 {
        let worst = MOVEMENT_STAGES
            .into_iter()
            .filter(|&i| available(i))
            .max_by(|&a, &b| {
                (levels[a] - STAGES[a].target)
                    .abs()
                    .total_cmp(&(levels[b] - STAGES[b].target).abs())
            })
            .unwrap();
        notes.push(format!("The largest pace difference occurred during {} ({:.0}% travel, target {:.0}%). Check this movement before changing speed.",STAGES[worst].name,levels[worst]*100.,STAGES[worst].target*100.));
    }
    if std::env::var_os("KATWALK_CAL_DIAG").is_some() {
        eprintln!(
            "  compare validation_error {:.3}->{:.3} walk_sprint {:.3}->{:.3} run_sprint {:.3}->{:.3} stop_ms {:.0}->{:.0} speed_scale={:.3} cad_weight={:.3} classifier={:.0} cut={:.3}",
            base_validation_error,
            validation_error,
            base_walk,
            sprint_walk_fraction,
            base_run,
            sprint_run_fraction,
            base_stop * 1000.0,
            stop_response_seconds * 1000.0,
            params.speed_scale,
            params.pace_cadence_weight,
            params.sprint_classifier_enabled,
            params.sprint_classifier_cut
        );
    }
    // Pace accuracy is graded relative to the existing worst-stage deviation:
    // a fixed 1% absolute step rejected genuine 5-6% relative improvements on
    // accurate (about 0.10) captures. Non-regression gates above still bound
    // every measure, so this only decides whether the candidate improved
    // something on held-out movement rather than leaving settings unchanged.
    let pace_improved = base_validation_error.is_finite()
        && validation_error <= base_validation_error * 0.95
        && base_validation_error - validation_error >= 0.005;
    let improved = pace_improved
        || sprint_walk_fraction + 0.01 < base_walk
        || sprint_run_fraction > base_run + 0.02
        || stop_response_seconds + 0.01 < base_stop;
    if !improved {
        // A repeat capture can confirm an already good fit. This is a
        // recommendation only, after all safety and regression checks.
        notes.push("This starting profile passed the checks, but showed no clear improvement over your current settings. Keep your current settings if they feel comfortable.".to_owned());
    }
    let coverage = MOVEMENT_STAGES
        .into_iter()
        .filter(|&i| available(i))
        .count() as f64
        / MOVEMENT_STAGES.len() as f64;
    let direction_gain = if direction.cand_rmse.is_finite() && direction.base_rmse.is_finite() {
        (1.0 / (1.0 + (direction.cand_rmse - direction.base_rmse).max(0.0))).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let sprint_margin = ((MAX_WALK_SPRINT_DUTY - sprint_walk_fraction).max(0.0)
        / MAX_WALK_SPRINT_DUTY)
        .min((sprint_run_fraction - MIN_RUN_SPRINT_DUTY + 0.10).max(0.0) / 0.10)
        .clamp(0.0, 1.0);
    let confidence =
        (0.35 * coverage + 0.35 * direction_gain + 0.30 * sprint_margin).clamp(0.0, 1.0);

    Ok(Fit {
        params,
        levels,
        before_levels,
        samples: data.len(),
        validation_error,
        turning_degrees,
        sprint_walk_fraction,
        sprint_run_fraction,
        stop_response_seconds,
        // Quality score, not a calibrated probability. Include pace error
        // and observed responsiveness as well as the binary safety checks.
        confidence: confidence
            * (1. - validation_error).clamp(0., 1.)
            * direction.moving_after.clamp(0., 1.),
        recommendations: notes,
        validation_direction_before: direction.base_rmse,
        validation_direction_after: direction.cand_rmse,
        validation_moving_before: direction.moving_before,
        validation_moving_after: direction.moving_after,
        sprint_onset_fraction: onset_min,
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
    progress: (bool, bool),
    params: Params,
    response: f64,
    score: f64,
    reason: String,
    levels: String,
}

#[cfg(test)]
fn select_pace_candidate(
    data: &[Recorded],
    base: &Params,
    deadzones: [f32; 2],
) -> (Option<PaceCandidate>, Option<RejectedPaceCandidate>) {
    let noise = quantile(
        data.iter()
            .filter(|r| r.stage == STILL && r.second >= 1.0 && r.second < 3.0)
            .map(|r| r.gait_sample().magnitude())
            .collect(),
        0.99,
    );
    let (best, rejected, _) = select_pace_candidates(data, base, deadzones, noise);
    (best, rejected)
}

fn select_pace_candidates(
    data: &[Recorded],
    base: &Params,
    deadzones: [f32; 2],
    noise: f64,
) -> (
    Option<PaceCandidate>,
    Option<RejectedPaceCandidate>,
    Option<(f64, Params)>,
) {
    let mut optical: Option<(f64, Params)> = None;
    let mut optical_pace_ok = false;
    let mut best: Option<PaceCandidate> = None;
    let mut best_unqualified: Option<RejectedPaceCandidate> = None;

    for deadzone in deadzones {
        // Accuracy is a known-good universal steering/pace smoothing setting.
        // The capture cannot independently validate changing it, so preserve
        // the existing profile value instead of optimizing it on paced stages.
        {
            let accuracy = base.accuracy;
            // Acceleration/braking response is a universal, directly manual
            // feel setting. The guided capture has no graded speed ramps that
            // could identify a personal value, so keep the validated current
            // setting instead of trading stop responsiveness for capture loss.
            for (accel_up, accel_down) in [(base.accel_up, base.accel_down)] {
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
                    // Match final validation. A single idle count must not reset
                    // the measured stop time after the stick has already cleared.
                    let response = stop_response_parts(data, &candidate, (noise + 5.0).max(5.0)).0;
                    let mut score =
                        loss(&result) + 400.0 * (response / STAGES[STOP].seconds as f64).powi(2);
                    if deadzone != base.deadzone.clamp(5.0, 300.0) {
                        // Prefer the manual deadzone when it passes all gates.
                        score += 10.0;
                    }

                    if !score.is_finite() {
                        continue;
                    }
                    // Preserve a pace-only reference even when brisk and run optical
                    // magnitudes overlap; the cadence feature must earn separation.
                    let pace = pace_check(&result, false);
                    let pace_ok = pace.is_ok();
                    if combined::optical_reference_ok(&result)
                        && response <= MAX_STOP_RESPONSE_SECONDS * 0.75
                        && optical
                            .as_ref()
                            .is_none_or(|(cost, _)| (!pace_ok, score) < (!optical_pace_ok, *cost))
                    {
                        optical_pace_ok = pace_ok;
                        optical = Some((score, candidate.clone()));
                    }
                    // Select only from candidates that meet progression, idle and sprint
                    // criteria on TRAINING data. Never search on held-out observations.
                    if best.as_ref().is_some_and(|b| score >= b.score) {
                        continue;
                    }
                    let passed_stop = response <= MAX_STOP_RESPONSE_SECONDS * 0.85;
                    let progress = (pace_ok, pace_ok && passed_stop);
                    match pace
                        .and_then(|_| {
                            if !passed_stop {
                                Err(format!(
                                    "Movement would continue {:.2}s after the feet stopped",
                                    response
                                ))
                            } else {
                                Ok(())
                            }
                        })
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
                            if best_unqualified.as_ref().is_none_or(|b| {
                                progress > b.progress || (progress == b.progress && score < b.score)
                            }) =>
                        {
                            best_unqualified = Some(RejectedPaceCandidate {
                                progress,
                                response,
                                params: candidate.clone(),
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
    let mut pace: [Vec<f64>; STAGE_COUNT] = std::array::from_fn(|_| Vec::new());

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
) -> [[SteeringMetrics; STAGE_COUNT]; 2] {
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
    let mut data: [[Vec<(f64, f64, f64)>; STAGE_COUNT]; 2] =
        std::array::from_fn(|_| std::array::from_fn(|_| Vec::new()));

    for record in samples {
        model.update_at(&record.sample_for(&params), &params);

        if record.second < 1.0 {
            continue;
        }

        let (x, y) = model.stick_for_game(None, &params);
        let half = usize::from(record.second >= STAGES[record.stage].seconds as f64 / 2.);
        // A requested sideways or backward step is not forward drift.
        // Use the same prompted frame as the main guided validation.
        let speed = x.hypot(y);
        let error = wrap(x.atan2(y).to_degrees() - prompt_direction(record.stage, record.second));
        data[half][record.stage].push((speed, speed * error.to_radians().sin().abs(), error));
    }

    let result: [[SteeringMetrics; STAGE_COUNT]; 2] = std::array::from_fn(|h| {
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
