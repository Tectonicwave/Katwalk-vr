//! Local activity history: cadence estimates and explicitly sourced event deltas.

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

    // SAFETY: localtime_r writes into the uninitialized tm buffer and reads
    // only the time pointer supplied above.
    if unsafe { libc::localtime_r(&time, tm.as_mut_ptr()) }.is_null() {
        None
    } else {
        // SAFETY: localtime_r returned non-null, so it initialized the full tm value.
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

    // SAFETY: libc::tm is a plain C struct for which an all-zero value is valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year.checked_sub(1900)?;
    tm.tm_mon = month - 1;
    tm.tm_mday = day.checked_add(delta)?;
    tm.tm_hour = 12;
    tm.tm_isdst = -1;
    // SAFETY: tm is a fully initialized local libc::tm with valid calendar fields.
    let epoch = unsafe { libc::mktime(&mut tm) };

    Some(date(epoch.try_into().ok()?))
}

pub fn recent_days(end: &str, n: usize) -> Vec<String> {
    (0..n).filter_map(|i| shift_day(end, -(i as i32))).collect()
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

// Gateway 2.4.3 C2 base fitness arithmetic, without the optional armband
// heart-rate correction. Local step counts remain unvalidated estimates.
const GATEWAY_KM_PER_STEP: f64 = 0.7 / 1000.0;
const GATEWAY_KCAL_PER_STEP: f64 = 60.0 * 1.2 / 1000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedSource {
    /// Locally observed integer step events supplied by the caller.
    /// This does not establish equivalence to the official Gateway counter.
    ShoeGroundEvents,
}

impl ObservedSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::ShoeGroundEvents => "shoe_ground_events",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "shoe_ground_events" => Some(Self::ShoeGroundEvents),
            _ => None,
        }
    }
}

/// Exact half-open coverage interval and integer count. The public Session
/// fields remain compatible with the existing journal display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservedDelta {
    pub start_epoch_ms: u64,
    pub end_epoch_ms: u64,
    pub count: u64,
    pub active_duration: Duration,
    pub source: ObservedSource,
}

impl ObservedDelta {
    fn valid(self) -> bool {
        // The existing f64 display must be able to represent the integer
        // exactly; retain the integer itself in the persisted provenance.
        self.start_epoch_ms < self.end_epoch_ms
            && self.count <= (1_u64 << 53)
            && (self.count != 0 || !self.active_duration.is_zero())
            && self.active_duration
                <= Duration::from_millis(self.end_epoch_ms - self.start_epoch_ms)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitnessMethod {
    LegacyCadence,
    GatewayFormulaCadence,
    ObservedShoeEvents(ObservedDelta),
}

impl FitnessMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::LegacyCadence => "legacy_cadence",
            Self::GatewayFormulaCadence => "gateway_formula_cadence",
            Self::ObservedShoeEvents(_) => "observed",
        }
    }
    fn parse(value: &str) -> Option<Self> {
        match value {
            "legacy_cadence" => Some(Self::LegacyCadence),
            "gateway_formula_cadence" => Some(Self::GatewayFormulaCadence),
            _ => None,
        }
    }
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
    pub method: FitnessMethod,
}

impl Session {
    fn coverage_ms(&self) -> (u128, u128) {
        match self.method {
            FitnessMethod::ObservedShoeEvents(delta) => {
                (delta.start_epoch_ms.into(), delta.end_epoch_ms.into())
            }
            // Historical timestamps have only second precision. Conservatively
            // include the whole last second rather than assume exact boundaries.
            _ => (
                u128::from(self.start) * 1000,
                (u128::from(self.end) + 1) * 1000,
            ),
        }
    }

    fn observed(&self) -> bool {
        matches!(self.method, FitnessMethod::ObservedShoeEvents(_))
    }
}

// Walks are independent of the active game. Keep short interruptions within
// one walk, without counting those interruptions as active time.
const WALK_GAP: Duration = Duration::from_secs(60);

/// A presentation-only grouping of historical fragments. Keep the stored
/// intervals unchanged for hourly activity charts and data recovery.
pub fn combined_walks<'a>(rows: impl Iterator<Item = &'a Session>) -> Vec<Session> {
    let mut ordered: Vec<_> = rows.collect();
    ordered.sort_by(|a, b| (&a.day, a.coverage_ms()).cmp(&(&b.day, b.coverage_ms())));
    let mut walks: Vec<Session> = Vec::new();

    for row in ordered {
        if let Some((walk, method)) = walks.last_mut().and_then(|walk| {
            let method = combined_method(walk, row)?;
            Some((walk, method))
        }) {
            walk.end = row.end;
            walk.seconds += row.seconds;
            walk.steps += row.steps;
            walk.method = method;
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

fn combined_method(walk: &Session, row: &Session) -> Option<FitnessMethod> {
    if walk.day != row.day {
        return None;
    }
    match (walk.method, row.method) {
        (FitnessMethod::ObservedShoeEvents(a), FitnessMethod::ObservedShoeEvents(b))
            if a.source == b.source
                && b.start_epoch_ms >= a.end_epoch_ms
                && b.start_epoch_ms - a.end_epoch_ms < WALK_GAP.as_millis() as u64 =>
        {
            let combined = ObservedDelta {
                end_epoch_ms: b.end_epoch_ms,
                count: a.count.checked_add(b.count)?,
                active_duration: a.active_duration.checked_add(b.active_duration)?,
                ..a
            };
            combined
                .valid()
                .then_some(FitnessMethod::ObservedShoeEvents(combined))
        }
        (a, b)
            if !walk.observed()
                && !row.observed()
                && a == b
                && row.start >= walk.end
                && row.start - walk.end < WALK_GAP.as_secs() =>
        {
            Some(a)
        }
        _ => None,
    }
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

#[cfg(test)]
#[derive(Clone)]
struct Sample {
    instant: Instant,
    epoch: u64,
    day: String,
    cadence: f64,
}

pub struct Activity {
    pub profile: Profile,
    pub sessions: Vec<Session>,
    pub error: Option<String>,
    directory: PathBuf,
    #[cfg(test)]
    previous: Option<Sample>,
    #[cfg(test)]
    active: Option<usize>,
    #[cfg(test)]
    last_active: Option<Instant>,
    last_save: Instant,
    dirty: bool,
    history_writable: bool,
    profile_writable: bool,
    observed_end_ms: u64,
}

impl Activity {
    pub fn load(directory: PathBuf) -> Self {
        let mut activity = Self {
            profile: Profile::default(),
            sessions: Vec::new(),
            error: None,
            directory,
            #[cfg(test)]
            previous: None,
            #[cfg(test)]
            active: None,
            #[cfg(test)]
            last_active: None,
            last_save: Instant::now(),
            dirty: false,
            history_writable: true,
            profile_writable: true,
            observed_end_ms: 0,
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
                Ok(rows) => {
                    activity.observed_end_ms = rows
                        .iter()
                        .filter_map(|row| match row.method {
                            FitnessMethod::ObservedShoeEvents(delta) => Some(delta.end_epoch_ms),
                            _ => None,
                        })
                        .max()
                        .unwrap_or(0);
                    activity.sessions = rows;
                }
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
        #[cfg(test)]
        {
            self.previous = None;
            self.active = None;
        }

        Ok(())
    }

    /// Record a caller-supplied event count, not a cadence estimate or a
    /// cumulative counter. Caller must split at local calendar-hour boundaries and
    /// provide the actual active duration for the half-open interval.
    /// Replays and overlapping coverage are rejected, including after reload.
    /// No official step definition, speed classification or native parity is
    /// inferred. The receiver supplies ordered optical-event estimates.
    /// The persistence owner must call flush after ingestion.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn flush_completed(&mut self) -> Result<(), String> {
        self.flush();
        if self.dirty || !self.history_writable {
            return Err("Cannot complete session: activity history was not persisted".into());
        }
        Ok(())
    }

    pub fn record_verified_interval(
        &mut self,
        interval: &crate::session::journal::ObservedInterval,
    ) -> Result<(), String> {
        let (start, end, count, active) = interval.parts();
        self.record_observed_delta(
            start,
            end,
            count,
            Duration::from_millis(active),
            ObservedSource::ShoeGroundEvents,
        )
    }

    fn record_observed_delta(
        &mut self,
        start_epoch_ms: u64,
        end_epoch_ms: u64,
        count: u64,
        active_duration: Duration,
        source: ObservedSource,
    ) -> Result<(), String> {
        if !self.history_writable {
            return Err("History file could not be read safely; original preserved.".into());
        }
        let delta = ObservedDelta {
            start_epoch_ms,
            end_epoch_ms,
            count,
            active_duration,
            source,
        };
        if !delta.valid() {
            return Err("Invalid observed step delta or active duration.".into());
        }
        let start = start_epoch_ms / 1000;
        let end = (end_epoch_ms - 1) / 1000;
        let day = date(start);
        if day == "Unknown date"
            || date(end) != day
            || hour(start).is_none()
            || hour(start) != hour(end)
        {
            return Err("Observed interval must be within one local calendar hour.".into());
        }
        // An observed stream is append-only. The first accepted delta cannot
        // overlap any existing estimate, including coarse historical seconds.
        if start_epoch_ms < self.observed_end_ms
            || (self.observed_end_ms == 0
                && self
                    .sessions
                    .iter()
                    .any(|row| row.coverage_ms().1 > u128::from(start_epoch_ms)))
        {
            return Err(
                "Observed interval overlaps or precedes recorded activity; no steps added.".into(),
            );
        }
        #[cfg(test)]
        {
            self.previous = None;
            self.active = None;
            self.last_active = None;
        }
        let merged = self
            .sessions
            .last_mut()
            .and_then(|row| {
                let FitnessMethod::ObservedShoeEvents(previous) = row.method else {
                    return None;
                };
                if previous.source != source
                    || previous.end_epoch_ms != start_epoch_ms
                    || row.day != day
                    || hour(row.start) != hour(start)
                {
                    return None;
                }
                let combined = ObservedDelta {
                    end_epoch_ms,
                    count: previous.count.checked_add(count)?,
                    active_duration: previous.active_duration.checked_add(active_duration)?,
                    ..previous
                };
                if !combined.valid() {
                    return None;
                }
                row.end = end;
                row.steps = combined.count as f64;
                row.seconds = combined.active_duration.as_secs_f64();
                row.distance_km = Some(row.steps * GATEWAY_KM_PER_STEP);
                row.calories_kcal = Some(row.steps * GATEWAY_KCAL_PER_STEP);
                row.method = FitnessMethod::ObservedShoeEvents(combined);
                Some(())
            })
            .is_some();
        if !merged {
            self.sessions.push(Session {
                start,
                end,
                day,
                game: "Walk".into(),
                seconds: active_duration.as_secs_f64(),
                steps: count as f64,
                distance_km: Some(count as f64 * GATEWAY_KM_PER_STEP),
                calories_kcal: Some(count as f64 * GATEWAY_KCAL_PER_STEP),
                method: FitnessMethod::ObservedShoeEvents(delta),
            });
        }
        self.dirty = true;
        self.observed_end_ms = self.observed_end_ms.max(end_epoch_ms);
        Ok(())
    }

    #[cfg(test)]
    fn sample_at(&mut self, instant: Instant, epoch: u64, connected: bool, cadence: f64) {
        // Once observed coverage exists, never fill its gaps with estimates.
        // This also holds after reload; production uses cadence only until
        // a verified producer supplies the first observed delta.
        if self.observed_end_ms != 0 {
            return;
        }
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
                && epoch >= previous.epoch
            {
                self.record_interval(&previous, &current, instant, epoch, elapsed_seconds);
            } else if !connected
                || elapsed_seconds > 1.0
                || previous.day != current.day
                || epoch < previous.epoch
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

    #[cfg(test)]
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
                && self.sessions[i].method == FitnessMethod::GatewayFormulaCadence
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
                distance_km: Some(0.0),
                calories_kcal: Some(0.0),
                method: FitnessMethod::GatewayFormulaCadence,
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
        row.distance_km = Some(row.steps * GATEWAY_KM_PER_STEP);
        row.calories_kcal = Some(row.steps * GATEWAY_KCAL_PER_STEP);
        self.dirty = true;
    }

    pub fn flush(&mut self) {
        if !self.dirty || !self.history_writable {
            return;
        }

        self.last_save = Instant::now();
        let has_observed = self.sessions.iter().any(Session::observed);
        let mut text = String::from(if has_observed { "v4\n" } else { "v3\n" });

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
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                session.start,
                session.end,
                session.day,
                clean(&session.game),
                session.seconds,
                session.steps,
                distance,
                calories,
                session.method.as_str()
            ));
            if has_observed {
                if let FitnessMethod::ObservedShoeEvents(delta) = session.method {
                    text.push_str(&format!(
                        "\t{}\t{}\t{}\t{}\t{}",
                        delta.start_epoch_ms,
                        delta.end_epoch_ms,
                        delta.count,
                        delta.active_duration.as_nanos(),
                        delta.source.as_str()
                    ));
                } else {
                    text.push_str("\t\t\t\t\t");
                }
            }
            text.push('\n');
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
    match crate::secure_fs::read_shared_bounded(path, 16 * 1024 * 1024) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "history is not UTF-8")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn atomic_write(path: &Path, data: &str) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing parent"))?;
    fs::create_dir_all(parent)?;
    crate::secure_fs::atomic_replace(path, data.as_bytes(), 0o600, true)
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
        Some("v3") => 3,
        Some("v4") => 4,
        _ => return Err("Unknown history format; original preserved.".into()),
    };

    let rows: Vec<Session> = lines
        .enumerate()
        .map(|(row_index, line)| {
            let row_error =
                || format!("Invalid history row {}; original preserved.", row_index + 2);
            let fields: Vec<_> = line.split('\t').collect();

            if fields.len() != (if version == 4 { 14 } else { 6 + version }) {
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

            let method = if version == 4 && fields[8] == "observed" {
                let nanos = fields[12].parse::<u128>().map_err(|_| row_error())?;
                let duration = Duration::new(
                    u64::try_from(nanos / 1_000_000_000).map_err(|_| row_error())?,
                    (nanos % 1_000_000_000) as u32,
                );
                let delta = ObservedDelta {
                    start_epoch_ms: fields[9].parse().map_err(|_| row_error())?,
                    end_epoch_ms: fields[10].parse().map_err(|_| row_error())?,
                    count: fields[11].parse().map_err(|_| row_error())?,
                    active_duration: duration,
                    source: ObservedSource::parse(fields[13]).ok_or_else(row_error)?,
                };
                if !delta.valid()
                    || start != delta.start_epoch_ms / 1000
                    || end != (delta.end_epoch_ms - 1) / 1000
                    || steps != delta.count as f64
                    || seconds != duration.as_secs_f64()
                {
                    return Err(row_error());
                }
                FitnessMethod::ObservedShoeEvents(delta)
            } else if version >= 3 {
                if version == 4 && fields[9..].iter().any(|field| !field.is_empty()) {
                    return Err(row_error());
                }
                FitnessMethod::parse(fields[8]).ok_or_else(row_error)?
            } else {
                FitnessMethod::LegacyCadence
            };
            Ok(Session {
                start,
                end,
                day: fields[2].into(),
                game: fields[3].into(),
                seconds,
                steps,
                distance_km,
                calories_kcal,
                method,
            })
        })
        .collect::<Result<_, String>>()?;
    if version == 4 {
        // Preserve historical estimate-estimate overlaps. Once observed
        // rows start, require append order and no later estimate fallback.
        let mut last_end = 0;
        let mut observed_started = false;
        for row in &rows {
            let (start, end) = row.coverage_ms();
            if (row.observed() && start < last_end) || (observed_started && !row.observed()) {
                return Err("Overlapping observed activity; original history preserved.".into());
            }
            last_end = last_end.max(end);
            observed_started |= row.observed();
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod calendar_tests {
    use super::*;

    #[test]
    fn observed_integer_events_roundtrip_and_reject_overlap_in_both_directions() {
        let dir =
            std::env::temp_dir().join(format!("katwalk-observed-test-{}", std::process::id()));
        assert!(!dir.exists());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("walk_history.tsv");
        let epoch = 1796990000_u64;
        let ms = epoch * 1000;
        let day = date(epoch);
        // Preserve an old fractional estimate and missing calorie field.
        fs::write(
            &path,
            format!(
                "v2\n{}\t{}\t{}\tWalk\t0.5\t1.25\t0.001\t\n",
                epoch - 2,
                epoch - 2,
                day
            ),
        )
        .unwrap();
        let mut activity = Activity::load(dir.clone());
        let source = ObservedSource::ShoeGroundEvents;
        assert!(
            activity
                .record_observed_delta(ms - 1950, ms - 1900, 1, Duration::from_millis(40), source)
                .is_err()
        );
        assert!(
            activity
                .record_observed_delta(ms + 100, ms + 200, 3, Duration::from_millis(101), source)
                .is_err()
        );
        assert!(
            activity
                .record_observed_delta(ms + 100, ms + 100, 3, Duration::ZERO, source)
                .is_err()
        );
        activity
            .record_observed_delta(
                ms + 100,
                ms + 200,
                3,
                Duration::from_nanos(90_123_456),
                source,
            )
            .unwrap();
        activity
            .record_observed_delta(ms + 200, ms + 300, 2, Duration::from_millis(75), source)
            .unwrap();
        assert!(
            activity
                .record_observed_delta(ms + 150, ms + 250, 9, Duration::from_millis(50), source)
                .is_err()
        );
        assert_eq!(activity.sessions.len(), 2);
        let t = Instant::now();
        activity.sample_at(t, epoch, true, 120.0);
        activity.sample_at(t + Duration::from_millis(100), epoch, true, 120.0);
        assert_eq!(activity.sessions.len(), 2);
        // No estimate fallback even after observed coverage ends.
        activity.sample_at(t + Duration::from_secs(1), epoch + 1, true, 120.0);
        activity.sample_at(t + Duration::from_millis(1100), epoch + 1, true, 120.0);
        assert_eq!(activity.sessions.len(), 2);
        assert!(
            activity
                .record_observed_delta(ms, ms + 50, 1, Duration::from_millis(50), source)
                .is_err()
        );
        activity
            .record_observed_delta(ms + 1500, ms + 1600, 1, Duration::from_millis(50), source)
            .unwrap();
        assert_eq!(activity.sessions.len(), 3); // gap preserved
        activity.flush();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with("v4\n"));
        let mut reloaded = Activity::load(dir.clone());
        assert!(reloaded.error.is_none());
        assert_eq!(reloaded.sessions.len(), 3);
        assert_eq!(reloaded.sessions[0].steps, 1.25);
        assert_eq!(reloaded.sessions[0].distance_km, Some(0.001));
        assert_eq!(reloaded.sessions[0].calories_kcal, None);
        assert_eq!(
            reloaded.sessions[1].method,
            FitnessMethod::ObservedShoeEvents(ObservedDelta {
                start_epoch_ms: ms + 100,
                end_epoch_ms: ms + 300,
                count: 5,
                active_duration: Duration::from_nanos(165_123_456),
                source,
            })
        );
        assert!(
            reloaded
                .record_observed_delta(
                    ms + 100,
                    ms + 200,
                    3,
                    Duration::from_nanos(90_123_456),
                    source
                )
                .is_err()
        );
        let grouped = combined_walks(reloaded.sessions.iter());
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[1].steps, 6.0);
        assert_eq!(
            reloaded.sessions[1].distance_km,
            Some(5.0 * GATEWAY_KM_PER_STEP)
        );
        assert_eq!(
            reloaded.sessions[1].calories_kcal,
            Some(5.0 * GATEWAY_KCAL_PER_STEP)
        );
        assert_eq!(
            grouped[1].method,
            FitnessMethod::ObservedShoeEvents(ObservedDelta {
                start_epoch_ms: ms + 100,
                end_epoch_ms: ms + 1600,
                count: 6,
                active_duration: Duration::from_nanos(215_123_456),
                source,
            })
        );
        reloaded.sample_at(t + Duration::from_secs(2), epoch + 2, true, 120.0);
        reloaded.sample_at(t + Duration::from_millis(2100), epoch + 2, true, 120.0);
        assert_eq!(reloaded.sessions.len(), 3);
        reloaded.flush();
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        // Corrupt overlap on disk must fail closed and preserve bytes.
        let row = saved.lines().nth(2).unwrap();
        let corrupt = format!("{saved}{row}\n");
        fs::write(&path, &corrupt).unwrap();
        let mut broken = Activity::load(dir.clone());
        assert!(broken.error.is_some());
        assert!(
            broken
                .record_observed_delta(ms + 3000, ms + 3100, 1, Duration::from_millis(50), source)
                .is_err()
        );
        broken.flush();
        assert_eq!(fs::read_to_string(&path).unwrap(), corrupt);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn observed_intervals_reject_calendar_boundary_and_preserve_gaps() {
        let dir =
            std::env::temp_dir().join(format!("katwalk-observed-hour-test-{}", std::process::id()));
        assert!(!dir.exists());
        let mut activity = Activity::load(dir.clone());
        let source = ObservedSource::ShoeGroundEvents;
        let t = 1796990000_u64;
        // Find an actual hour transition in the current timezone.
        let boundary = (t + 1..t + 7201).find(|&s| hour(s) != hour(s - 1)).unwrap() * 1000;
        assert!(
            activity
                .record_observed_delta(
                    boundary - 100,
                    boundary + 100,
                    2,
                    Duration::from_millis(100),
                    source
                )
                .is_err()
        );
        activity
            .record_observed_delta(
                boundary - 100,
                boundary,
                1,
                Duration::from_millis(80),
                source,
            )
            .unwrap();
        activity
            .record_observed_delta(
                boundary + 10,
                boundary + 110,
                2,
                Duration::from_millis(50),
                source,
            )
            .unwrap();
        assert_eq!(activity.sessions[0].end, boundary / 1000 - 1);
        assert_eq!(activity.sessions[1].start, boundary / 1000);
        assert_eq!(Totals::from(activity.sessions.iter()).steps, 3.0);
        assert!((Totals::from(activity.sessions.iter()).seconds - 0.13).abs() < 1e-12);
        assert!(
            activity
                .record_observed_delta(boundary + 200, boundary + 300, 0, Duration::ZERO, source)
                .is_err()
        );
        activity
            .record_observed_delta(
                boundary + 60_200,
                boundary + 60_300,
                1,
                Duration::from_millis(10),
                source,
            )
            .unwrap();
        assert_eq!(
            combined_walks(activity.sessions.iter())
                .last()
                .unwrap()
                .steps,
            1.0
        );
        assert!(!dir.exists()); // ingestion alone does not perform persistence I/O.
    }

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
            method: FitnessMethod::LegacyCadence,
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

    #[test]
    fn gateway_formula_and_legacy_history_remain_distinct() {
        let dir = std::env::temp_dir().join(format!(
            "katwalk-fitness-method-test-{}",
            std::process::id()
        ));
        assert!(!dir.exists());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("walk_history.tsv");
        fs::write(
            &path,
            "v2\n100\t160\t2026-12-12\tWalk\t60\t100\t0.075\t3.75\n",
        )
        .unwrap();
        let mut activity = Activity::load(dir.clone());
        assert_eq!(activity.sessions[0].method, FitnessMethod::LegacyCadence);
        let t = Instant::now();
        let epoch = 1796990000;
        activity.sample_at(t, epoch, true, 120.0);
        activity.sample_at(t + Duration::from_millis(500), epoch, true, 120.0);
        assert_eq!(activity.sessions.len(), 2);
        let new = &activity.sessions[1];
        assert_eq!(new.method, FitnessMethod::GatewayFormulaCadence);
        assert_eq!(new.steps, 1.0);
        assert_eq!(new.distance_km, Some(0.0007));
        assert_eq!(new.calories_kcal, Some(0.072));
        activity.flush();
        let reloaded = Activity::load(dir.clone());
        assert_eq!(reloaded.sessions.len(), 2);
        assert_eq!(reloaded.sessions[0].method, FitnessMethod::LegacyCadence);
        assert_eq!(reloaded.sessions[0].distance_km, Some(0.075));
        assert_eq!(reloaded.sessions[0].calories_kcal, Some(3.75));
        assert_eq!(
            reloaded.sessions[1].method,
            FitnessMethod::GatewayFormulaCadence
        );
        assert_eq!(reloaded.sessions[1].calories_kcal, Some(0.072));
        let v1 = parse_sessions("v1\n100\t160\t2026-12-12\tWalk\t60\t100\t0.075\n").unwrap();
        assert_eq!(v1[0].method, FitnessMethod::LegacyCadence);
        assert_eq!(v1[0].calories_kcal, None);
        assert!(
            parse_sessions("v3\n100\t160\t2026-12-12\tWalk\t60\t100\t0.075\t3.75\tunknown\n")
                .is_err()
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod parser_properties {
    use super::*;
    use proptest::prelude::*;

    fn field() -> impl Strategy<Value = String> {
        prop_oneof![
            any::<u64>().prop_map(|v| v.to_string()),
            any::<f64>()
                .prop_filter("finite", |v| v.is_finite())
                .prop_map(|v| v.to_string()),
            "[^\t\r\n]{0,24}".prop_map(String::from),
        ]
    }
    fn row(count: usize) -> impl Strategy<Value = String> {
        prop::collection::vec(field(), count..=count).prop_map(|v| v.join("\t"))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]
        #[test]
        fn profile_and_session_text_parsers_never_panic(
            raw in any::<String>(),
            profile in row(5),
            session in row(11),
        ) {
            if let Ok(p) = parse_profile(&raw) { prop_assert!(p.validate().is_ok()); }
            if let Ok(rows) = parse_sessions(&raw) {
                for r in rows {
                    prop_assert!(r.steps.is_finite() && r.steps >= 0.0);
                    prop_assert!(r.seconds.is_finite() && r.seconds >= 0.0);
                }
            }
            let profile_doc = format!("v1\n{profile}");
            let parsed = parse_profile(&profile_doc);
            if let Ok(p) = &parsed { prop_assert!(p.validate().is_ok()); }
            let session_doc = format!("v4\n{session}");
            if let Ok(rows) = parse_sessions(&session_doc) {
                for r in rows {
                    prop_assert!(r.steps.is_finite() && r.steps >= 0.0);
                    prop_assert!(r.seconds.is_finite() && r.seconds >= 0.0);
                    prop_assert!(r.start <= r.end);
                }
            }
        }
    }
}
