//! Local activity estimates derived from UI cadence snapshots.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug)]
pub struct Profile {
    pub name: String,
    pub height_cm: String,
    pub weight_kg: String,
    pub step_cm: String,
    pub goal_minutes: String,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "Local user".into(),
            height_cm: String::new(),
            weight_kg: String::new(),
            step_cm: String::new(),
            goal_minutes: "30".into(),
        }
    }
}

impl Profile {
    pub fn stride(&self) -> Option<f64> {
        positive(&self.step_cm)
    }

    /// Step length in centimetres for calorie estimates, preferring a measured value.
    pub fn calorie_stride(&self) -> Option<f64> {
        self.stride()
            .or_else(|| positive(&self.height_cm).map(|height| height * 0.414))
    }

    pub fn weight(&self) -> Option<f64> {
        positive(&self.weight_kg)
    }

    pub fn goal(&self) -> Option<f64> {
        positive(&self.goal_minutes)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Enter a profile name.".into());
        }
        for (label, value) in [
            ("Height", &self.height_cm),
            ("Weight", &self.weight_kg),
            ("Step length", &self.step_cm),
            ("Daily goal", &self.goal_minutes),
        ] {
            if !value.trim().is_empty() && positive(value).is_none() {
                return Err(format!("{label} must be a positive number."));
            }
        }

        Ok(())
    }
}

fn positive(s: &str) -> Option<f64> {
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x > 0.0)
}

fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ").trim().to_owned()
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |x| x.as_secs())
}

fn local_parts(epoch: u64) -> Option<libc::tm> {
    let time: libc::time_t = epoch.try_into().ok()?;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();

    // Linux local timezone, including DST; no extra dependency beyond existing libc.
    if unsafe { libc::localtime_r(&time, tm.as_mut_ptr()) }.is_null() {
        None
    } else {
        Some(unsafe { tm.assume_init() })
    }
}

pub fn date(epoch: u64) -> String {
    local_parts(epoch)
        .map(|t| {
            format!(
                "{:04}-{:02}-{:02}",
                t.tm_year + 1900,
                t.tm_mon + 1,
                t.tm_mday
            )
        })
        .unwrap_or_else(|| "Unknown date".into())
}

pub fn hour(epoch: u64) -> Option<usize> {
    local_parts(epoch)
        .and_then(|t| usize::try_from(t.tm_hour).ok())
        .filter(|h| *h < 24)
}

pub fn today() -> String {
    date(now_epoch())
}

/// Shift a local calendar date, not a fixed 24-hour duration (DST safe).
pub fn shift_day(day: &str, delta: i32) -> Option<String> {
    let mut parts = day.split('-');
    let year = parts.next()?.parse::<i32>().ok()?;
    let month = parts.next()?.parse::<i32>().ok()?;
    let day = parts.next()?.parse::<i32>().ok()?;

    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year.checked_sub(1900)?;
    tm.tm_mon = month - 1;
    tm.tm_mday = day.checked_add(delta)?;
    tm.tm_hour = 12;
    tm.tm_isdst = -1;
    let epoch = unsafe { libc::mktime(&mut tm) };

    Some(date(epoch.try_into().ok()?))
}

pub fn recent_days(end: &str, n: usize) -> Vec<String> {
    (0..n).filter_map(|i| shift_day(end, -(i as i32))).collect()
}

pub fn time_label(epoch: u64) -> String {
    local_parts(epoch)
        .map(|t| format!("{:02}:{:02}", t.tm_hour, t.tm_min))
        .unwrap_or_else(|| "—".into())
}

pub fn duration_label(seconds: f64) -> String {
    let rounded_seconds = seconds.round() as u64;

    if rounded_seconds >= 3600 {
        format!(
            "{}h {:02}m",
            rounded_seconds / 3600,
            (rounded_seconds % 3600) / 60
        )
    } else {
        format!("{}m {:02}s", rounded_seconds / 60, rounded_seconds % 60)
    }
}

pub fn distance_label(km: Option<f64>) -> String {
    km.map(|v| format!("{v:.2} km"))
        .unwrap_or_else(|| "—".into())
}

pub fn calories_label(kcal: Option<f64>) -> String {
    kcal.map(|v| format!("{v:.0} kcal"))
        .unwrap_or_else(|| "—".into())
}

// Net level-walking estimate from steps and step length: 0.5 kcal/kg/km.
// Not calibrated for a low-friction VR treadmill.
fn active_calories(steps: f64, weight_kg: f64, stride_cm: f64) -> f64 {
    0.5 * weight_kg * (steps * stride_cm / 100_000.0)
}

#[derive(Clone, Debug)]
pub struct Session {
    pub start: u64,
    pub end: u64,
    pub day: String,
    pub game: String,
    pub seconds: f64,
    pub steps: f64,
    pub distance_km: Option<f64>,
    pub calories_kcal: Option<f64>,
}
// Walks are independent of the active game. Keep short interruptions within
// one walk, without counting those interruptions as active time.
const WALK_GAP: Duration = Duration::from_secs(60);

/// A presentation-only grouping of historical fragments. Keep the stored
/// intervals unchanged for hourly activity charts and data recovery.
pub fn combined_walks<'a>(rows: impl Iterator<Item = &'a Session>) -> Vec<Session> {
    let mut ordered: Vec<_> = rows.collect();
    ordered.sort_by(|a, b| (&a.day, a.start, a.end).cmp(&(&b.day, b.start, b.end)));
    let mut walks: Vec<Session> = Vec::new();

    for row in ordered {
        if let Some(walk) = walks.last_mut().filter(|walk| {
            walk.day == row.day
                && row.start >= walk.end
                && row.start - walk.end < WALK_GAP.as_secs()
        }) {
            walk.end = row.end;
            walk.seconds += row.seconds;
            walk.steps += row.steps;
            walk.distance_km = walk.distance_km.zip(row.distance_km).map(|(a, b)| a + b);
            walk.calories_kcal = walk
                .calories_kcal
                .zip(row.calories_kcal)
                .map(|(a, b)| a + b);
        } else {
            let mut walk = row.clone();
            walk.game = "Walk".into();
            walks.push(walk);
        }
    }

    walks
}

#[derive(Default)]
pub struct Totals {
    pub count: usize,
    pub seconds: f64,
    pub steps: f64,
    pub distance_km: Option<f64>,
    pub calories_kcal: Option<f64>,
}

impl Totals {
    pub fn from<'a>(rows: impl Iterator<Item = &'a Session>) -> Self {
        let mut totals = Self {
            distance_km: Some(0.0),
            calories_kcal: Some(0.0),
            ..Self::default()
        };

        for row in combined_walks(rows) {
            totals.count += 1;
            totals.seconds += row.seconds;
            totals.steps += row.steps;
            totals.distance_km = totals.distance_km.zip(row.distance_km).map(|(a, b)| a + b);
            totals.calories_kcal = totals
                .calories_kcal
                .zip(row.calories_kcal)
                .map(|(a, b)| a + b);
        }
        if totals.count == 0 {
            totals.distance_km = None;
            totals.calories_kcal = None;
        }

        totals
    }
}

#[derive(Clone)]
struct Sample {
    instant: Instant,
    epoch: u64,
    day: String,
    cadence: f64,
    stride: Option<f64>,
}

pub struct Activity {
    pub profile: Profile,
    pub sessions: Vec<Session>,
    pub error: Option<String>,
    directory: PathBuf,
    previous: Option<Sample>,
    active: Option<usize>,
    last_active: Option<Instant>,
    last_save: Instant,
    dirty: bool,
    history_writable: bool,
    profile_writable: bool,
}

impl Activity {
    pub fn load(directory: PathBuf) -> Self {
        let mut activity = Self {
            profile: Profile::default(),
            sessions: Vec::new(),
            error: None,
            directory,
            previous: None,
            active: None,
            last_active: None,
            last_save: Instant::now(),
            dirty: false,
            history_writable: true,
            profile_writable: true,
        };

        match read_optional(&activity.directory.join("fitness_profile.tsv")) {
            Ok(Some(text)) => match parse_profile(&text) {
                Ok(profile) => activity.profile = profile,
                Err(e) => {
                    activity.profile_writable = false;
                    activity.error = Some(e);
                }
            },
            Ok(None) => {}
            Err(e) => {
                activity.profile_writable = false;
                activity.error = Some(format!("Profile read failed: {e}"));
            }
        }
        match read_optional(&activity.directory.join("walk_history.tsv")) {
            Ok(Some(text)) => match parse_sessions(&text) {
                Ok(rows) => activity.sessions = rows,
                Err(e) => {
                    activity.history_writable = false;
                    activity.error = Some(e);
                }
            },
            Ok(None) => {}
            Err(e) => {
                activity.history_writable = false;
                activity.error = Some(format!("History read failed: {e}"));
            }
        }

        activity
    }

    pub fn save_profile(&mut self, profile: Profile) -> Result<(), String> {
        profile.validate()?;
        if !self.profile_writable {
            return Err("Profile file could not be read safely; original preserved.".into());
        }

        let data = format!(
            "v1\n{}\t{}\t{}\t{}\t{}\n",
            clean(&profile.name),
            clean(&profile.height_cm),
            clean(&profile.weight_kg),
            clean(&profile.step_cm),
            clean(&profile.goal_minutes)
        );
        atomic_write(&self.directory.join("fitness_profile.tsv"), &data)
            .map_err(|e| format!("Profile save failed: {e}"))?;
        self.profile = profile;
        self.previous = None;
        self.active = None;

        Ok(())
    }

    pub fn sample(&mut self, connected: bool, cadence: f64) {
        self.sample_at(Instant::now(), now_epoch(), connected, cadence);
    }

    fn sample_at(&mut self, instant: Instant, epoch: u64, connected: bool, cadence: f64) {
        let cadence = if connected && cadence.is_finite() {
            cadence.max(0.0)
        } else {
            0.0
        };
        let current = Sample {
            instant,
            epoch,
            day: date(epoch),
            cadence,
            stride: self.profile.stride(),
        };

        if self.history_writable
            && let Some(previous) = self.previous.take()
        {
            let elapsed_seconds = instant.duration_since(previous.instant).as_secs_f64();

            // UI samples arrive about every 100 ms; gaps over 1 s are unobserved.
            if connected
                && previous.cadence > 0.0
                && current.cadence > 0.0
                && elapsed_seconds <= 1.0
                && previous.day == current.day
            {
                self.record_interval(&previous, &current, instant, epoch, elapsed_seconds);
            } else if !connected
                || elapsed_seconds > 1.0
                || previous.day != current.day
                || self
                    .last_active
                    .is_some_and(|t| instant.duration_since(t) >= WALK_GAP)
            {
                self.active = None;
            }
        }
        self.previous = Some(current);

        if self.dirty && instant.duration_since(self.last_save) >= Duration::from_secs(10) {
            self.flush();
        }
    }

    fn record_interval(
        &mut self,
        previous: &Sample,
        current: &Sample,
        instant: Instant,
        epoch: u64,
        elapsed_seconds: f64,
    ) {
        let existing_session = self.active.filter(|&i| {
            self.sessions[i].day == current.day
                && self
                    .last_active
                    .is_some_and(|t| instant.duration_since(t) < WALK_GAP)
        });
        let session_index = existing_session.unwrap_or_else(|| {
            self.sessions.push(Session {
                start: previous.epoch,
                end: epoch,
                day: current.day.clone(),
                game: "Walk".into(),
                seconds: 0.0,
                steps: 0.0,
                distance_km: current.stride.map(|_| 0.0),
                calories_kcal: self
                    .profile
                    .calorie_stride()
                    .zip(self.profile.weight())
                    .map(|_| 0.0),
            });

            self.sessions.len() - 1
        });
        self.active = Some(session_index);
        self.last_active = Some(instant);
        let row = &mut self.sessions[session_index];
        let steps = (previous.cadence + current.cadence) * 0.5 * elapsed_seconds / 60.0;
        row.end = epoch;
        row.seconds += elapsed_seconds;
        row.steps += steps;
        let distance = current.stride.map(|s| steps * s / 100_000.0);
        row.distance_km = row.distance_km.zip(distance).map(|(a, b)| a + b);
        row.calories_kcal = row
            .calories_kcal
            .zip(self.profile.calorie_stride().zip(self.profile.weight()))
            .map(|(total, (stride_cm, kg))| total + active_calories(steps, kg, stride_cm));
        self.dirty = true;
    }

    pub fn flush(&mut self) {
        if !self.dirty || !self.history_writable {
            return;
        }

        self.last_save = Instant::now();
        let mut text = String::from("v2\n");

        for session in &self.sessions {
            let distance = session
                .distance_km
                .map(|v| v.to_string())
                .unwrap_or_default();
            let calories = session
                .calories_kcal
                .map(|v| v.to_string())
                .unwrap_or_default();
            text.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                session.start,
                session.end,
                session.day,
                clean(&session.game),
                session.seconds,
                session.steps,
                distance,
                calories
            ));
        }
        match atomic_write(&self.directory.join("walk_history.tsv"), &text) {
            Ok(()) => {
                self.dirty = false;

                if self.profile_writable {
                    self.error = None;
                }
            }
            Err(e) => {
                self.error = Some(format!(
                    "History save failed: {e}. Unsaved activity remains in memory."
                ))
            }
        }
    }
}

fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn atomic_write(path: &Path, data: &str) -> io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing parent"))?;
    fs::create_dir_all(parent)?;
    let temp = path.with_extension("tsv.tmp");
    let mut file = fs::File::create(&temp)?;
    file.write_all(data.as_bytes())?;
    file.sync_all()?;
    fs::rename(temp, path)?;

    fs::File::open(parent)?.sync_all()
}

fn parse_profile(text: &str) -> Result<Profile, String> {
    let mut lines = text.lines();

    if lines.next() != Some("v1") {
        return Err("Unknown profile format; original preserved.".into());
    }

    let fields: Vec<_> = lines.next().unwrap_or_default().split('\t').collect();

    if fields.len() != 5 || lines.next().is_some() {
        return Err("Invalid profile file; original preserved.".into());
    }

    let profile = Profile {
        name: fields[0].into(),
        height_cm: fields[1].into(),
        weight_kg: fields[2].into(),
        step_cm: fields[3].into(),
        goal_minutes: fields[4].into(),
    };
    profile.validate()?;

    Ok(profile)
}

fn parse_sessions(text: &str) -> Result<Vec<Session>, String> {
    let mut lines = text.lines();
    let version = match lines.next() {
        Some("v1") => 1,
        Some("v2") => 2,
        _ => return Err("Unknown history format; original preserved.".into()),
    };

    lines
        .enumerate()
        .map(|(row_index, line)| {
            let row_error =
                || format!("Invalid history row {}; original preserved.", row_index + 2);
            let fields: Vec<_> = line.split('\t').collect();

            if fields.len() != (if version == 1 { 7 } else { 8 }) {
                return Err(row_error());
            }

            let start = fields[0].parse::<u64>().map_err(|_| row_error())?;
            let end = fields[1].parse::<u64>().map_err(|_| row_error())?;
            let seconds = fields[4].parse::<f64>().map_err(|_| row_error())?;
            let steps = fields[5].parse::<f64>().map_err(|_| row_error())?;
            let distance_km = if fields[6].is_empty() {
                None
            } else {
                Some(fields[6].parse::<f64>().map_err(|_| row_error())?)
            };
            let calories_kcal = if version == 1 || fields[7].is_empty() {
                None
            } else {
                Some(fields[7].parse::<f64>().map_err(|_| row_error())?)
            };

            if calories_kcal.is_some_and(|v| !v.is_finite() || v < 0.0)
                || end < start
                || !seconds.is_finite()
                || seconds < 0.0
                || !steps.is_finite()
                || steps < 0.0
                || distance_km.is_some_and(|v| !v.is_finite() || v < 0.0)
                || fields[2].is_empty()
            {
                return Err(row_error());
            }

            Ok(Session {
                start,
                end,
                day: fields[2].into(),
                game: fields[3].into(),
                seconds,
                steps,
                distance_km,
                calories_kcal,
            })
        })
        .collect()
}

#[cfg(test)]
mod calendar_tests {
    use super::*;

    fn fragment(day: &str, start: u64, end: u64, game: &str, seconds: f64, steps: f64) -> Session {
        Session {
            start,
            end,
            day: day.into(),
            game: game.into(),
            seconds,
            steps,
            distance_km: Some(steps * 0.00075),
            calories_kcal: Some(steps * 0.04),
        }
    }

    #[test]
    fn combines_game_and_desktop_fragments_without_counting_idle_time() {
        let rows = [
            fragment("2026-12-11", 100, 110, "No game detected", 5., 10.),
            fragment("2026-12-11", 120, 150, "Skyrim VR", 15., 30.),
            fragment("2026-12-11", 160, 180, "No game detected", 8., 16.),
            fragment("2026-12-11", 240, 250, "Another game", 6., 12.),
            fragment("2026-12-12", 251, 260, "No game detected", 4., 8.),
        ];
        // Out-of-order input is grouped by chronological day and time.
        let walks = combined_walks(rows.iter().rev());

        assert_eq!(walks.len(), 3);
        assert_eq!((walks[0].start, walks[0].end), (100, 180));
        assert_eq!((walks[0].seconds, walks[0].steps), (28., 56.));
        assert_eq!(walks[0].game, "Walk");

        let totals = Totals::from(rows.iter());

        assert_eq!((totals.count, totals.seconds, totals.steps), (3, 38., 76.));
        assert!((totals.distance_km.unwrap() - 0.057).abs() < 1e-9);
        assert!((totals.calories_kcal.unwrap() - 3.04).abs() < 1e-9);
        assert_eq!(rows[1].game, "Skyrim VR");
    }

    #[test]
    fn history_grouping_preserves_unknown_values_and_overlapping_records() {
        let first = fragment("2026-12-11", 100, 120, "game", 10., 20.);
        let mut missing_calories = fragment("2026-12-11", 121, 130, "desktop", 5., 10.);
        missing_calories.calories_kcal = None;
        let overlap = fragment("2026-12-11", 125, 135, "overlap", 5., 10.);
        let rows = [first, missing_calories, overlap];
        let walks = combined_walks(rows.iter());

        assert_eq!(walks.len(), 2);
        assert_eq!(walks[0].calories_kcal, None);
        assert_eq!(Totals::from(rows.iter()).steps, 40.);
    }

    #[test]
    fn continuous_walk_accounting_across_short_pause_and_long_break() {
        let dir =
            std::env::temp_dir().join(format!("katwalk-activity-walk-test-{}", std::process::id()));

        assert!(!dir.exists());

        let mut activity = Activity::load(dir.clone());
        activity.profile.step_cm = "75".into();
        activity.profile.weight_kg = "100".into();
        let t = Instant::now();
        let epoch = 1796990000;

        for i in 0..=20 {
            activity.sample_at(
                t + Duration::from_millis(i * 100),
                epoch + i / 10,
                true,
                120.,
            );
        }

        assert_eq!(activity.sessions.len(), 1);
        assert!((activity.sessions[0].seconds - 2.).abs() < 1e-9);

        // A normal short pause does not add duration or create a walk.
        for i in 21..=120 {
            activity.sample_at(t + Duration::from_millis(i * 100), epoch + i / 10, true, 0.);
        }
        for i in 121..=141 {
            activity.sample_at(
                t + Duration::from_millis(i * 100),
                epoch + i / 10,
                true,
                120.,
            );
        }

        assert_eq!(activity.sessions.len(), 1);
        assert!((activity.sessions[0].seconds - 4.).abs() < 1e-9);
        assert!((activity.sessions[0].steps - 8.).abs() < 1e-9);

        // A long break is still a separate walk.
        activity.sample_at(t + Duration::from_secs(80), epoch + 80, true, 120.);
        activity.sample_at(t + Duration::from_millis(80100), epoch + 80, true, 120.);

        assert_eq!(activity.sessions.len(), 2);

        activity.flush();
        let reloaded = Activity::load(dir.clone());

        assert_eq!(reloaded.sessions.len(), 2);
        assert_eq!(reloaded.sessions[0].game, "Walk");
        assert_eq!(reloaded.sessions[0].seconds, activity.sessions[0].seconds);

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn calendar_includes_empty_days_and_crosses_months() {
        assert_eq!(
            recent_days("2026-12-02", 4),
            ["2026-12-02", "2026-12-01", "2026-11-30", "2026-11-29"]
        );
        assert_eq!(shift_day("2024-03-01", -1).as_deref(), Some("2024-02-29"));
        assert_eq!(shift_day("2026-01-01", -1).as_deref(), Some("2025-12-31"));
    }
}
