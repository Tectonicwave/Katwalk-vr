//! Conservative local gait classification. No default or invented thresholds.
//! Calibration uses labelled, measured samples from the same receiver and
//! the same optical observation method. It does not attest physical steps.
use crate::runtime::fitness_observer::VerifiedHidFrame;
use serde::Deserialize;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Gait {
    Unknown,
    Walking,
    Running,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Measurement {
    interval_ms: u64,
    contact_ms: u64,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CalibrationFile {
    version: u32,
    receiver_product: u16,
    receiver_serial: String,
    walking: Vec<Measurement>,
    running: Vec<Measurement>,
}

#[derive(Clone, Copy)]
struct Range {
    min: u64,
    max: u64,
}
impl Range {
    fn contains(self, value: u64) -> bool {
        (self.min..=self.max).contains(&value)
    }
    fn disjoint(self, other: Self) -> bool {
        self.max < other.min || other.max < self.min
    }
}

#[derive(Clone, Copy)]
struct Band {
    interval: Range,
    contact: Range,
}
impl Band {
    fn measured(rows: &[Measurement]) -> Result<Self, String> {
        // Require repeated observations, not a single guessed threshold.
        if rows.len() < 2 || rows.iter().any(|r| r.interval_ms == 0 || r.contact_ms == 0) {
            return Err(
                "Gait calibration requires repeated positive measured intervals and contacts"
                    .into(),
            );
        }
        let range = |f: fn(&Measurement) -> u64| Range {
            min: rows.iter().map(f).min().unwrap(),
            max: rows.iter().map(f).max().unwrap(),
        };
        Ok(Self {
            interval: range(|r| r.interval_ms),
            contact: range(|r| r.contact_ms),
        })
    }
    fn contains(self, interval: u64, contact: u64) -> bool {
        self.interval.contains(interval) && self.contact.contains(contact)
    }
}

#[derive(Clone)]
pub(super) struct Calibration {
    pid: u16,
    serial: String,
    walking: Band,
    running: Band,
}

impl Calibration {
    fn parse(raw: &[u8]) -> Result<Self, String> {
        let f: CalibrationFile =
            serde_json::from_slice(raw).map_err(|e| format!("Invalid gait calibration: {e}"))?;
        if f.version != 1
            || !matches!(f.receiver_product, 0x2f37 | 0x3f37 | 0x3f12)
            || f.receiver_serial.is_empty()
            || f.receiver_serial.len() >= 64
            || f.receiver_serial.chars().any(char::is_control)
        {
            return Err("Invalid gait calibration receiver binding/version".into());
        }
        let walking = Band::measured(&f.walking)?;
        let running = Band::measured(&f.running)?;
        if walking.interval.max >= running.interval.min
            && walking.interval.min <= running.interval.max
            && !walking.contact.disjoint(running.contact)
        {
            return Err("Walking and running calibration envelopes overlap".into());
        }
        // A running cadence must actually be faster than a walking cadence.
        // If the measured bands cross, the data cannot reliably classify gait.
        if running.interval.max >= walking.interval.min {
            return Err("Calibration does not separate walking and running cadence".into());
        }
        Ok(Self {
            pid: f.receiver_product,
            serial: f.receiver_serial,
            walking,
            running,
        })
    }
    pub(super) fn load(directory: &Path) -> Result<Option<Self>, String> {
        match std::fs::read(directory.join("gait_calibration.json")) {
            Ok(raw) => Self::parse(&raw).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Gait calibration read failed: {e}")),
        }
    }
    fn classify(&self, interval: u64, contact: u64) -> Gait {
        match (
            self.walking.contains(interval, contact),
            self.running.contains(interval, contact),
        ) {
            (true, false) => Gait::Walking,
            (false, true) => Gait::Running,
            _ => Gait::Unknown,
        }
    }
    fn max_interval(&self, gait: Gait) -> u64 {
        match gait {
            Gait::Walking => self.walking.interval.max,
            Gait::Running => self.running.interval.max,
            Gait::Unknown => 0,
        }
    }
}

// Only derived from the opaque frame in production. Test fixtures exercise the
// pure classifier without introducing a production frame-construction API.
struct Sample {
    start: u64,
    end: u64,
    ns: u64,
    ground: Option<u32>,
    steps: [u32; 2],
    active: u64,
}

pub(super) struct Classifier {
    calibration: Option<Calibration>,
    last_end: Option<u64>,
    last_ns: Option<u64>,
    ground: Option<u32>,
    contact_start: [Option<u64>; 2],
    previous_contact: [Option<u64>; 2],
    last_step: Option<(usize, u64)>,
    gait: Gait,
}
impl Default for Classifier {
    fn default() -> Self {
        Self::new(None)
    }
}
impl Classifier {
    pub(super) fn new(calibration: Option<Calibration>) -> Self {
        Self {
            calibration,
            last_end: None,
            last_ns: None,
            ground: None,
            contact_start: [None; 2],
            previous_contact: [None; 2],
            last_step: None,
            gait: Gait::Unknown,
        }
    }
    fn reset(&mut self) {
        self.last_end = None;
        self.last_ns = None;
        self.ground = None;
        self.contact_start = [None; 2];
        self.previous_contact = [None; 2];
        self.last_step = None;
        self.gait = Gait::Unknown;
    }
    pub(super) fn observe(&mut self, frame: &VerifiedHidFrame) -> Gait {
        let t = frame.telemetry();
        let id = frame.identity();
        if !self.calibration.as_ref().is_some_and(|c| {
            c.pid == id.usb_product && id.receiver_serial() == Some(c.serial.as_str())
        }) {
            self.reset();
            return Gait::Unknown;
        }
        let (start, end, _, active) = frame.interval();
        self.sample(Sample {
            start,
            end,
            ns: t.monotonic_ns,
            ground: (t.known_fields & 2 != 0).then_some(t.ground_contact_flags),
            steps: [t.left_step_delta, t.right_step_delta],
            active,
        })
    }
    fn sample(&mut self, s: Sample) -> Gait {
        // No interpolation across missing samples or inactive coverage.
        if s.ground.is_none() || s.active != s.end.saturating_sub(s.start) || s.start >= s.end {
            self.reset();
            return Gait::Unknown;
        }
        if self.last_end != Some(s.start) || self.last_ns.is_some_and(|n| s.ns <= n) {
            self.reset();
        }
        let ground = s.ground.unwrap();
        let previous = self.ground;
        self.last_end = Some(s.end);
        self.last_ns = Some(s.ns);
        self.ground = Some(ground);
        let Some(old) = previous else {
            return Gait::Unknown;
        };
        for i in 0..2 {
            let bit = 1 << i;
            match (old & bit != 0, ground & bit != 0) {
                (false, true) => self.contact_start[i] = Some(s.start),
                (true, false) => {
                    self.previous_contact[i] = self.contact_start[i]
                        .take()
                        .and_then(|start| s.start.checked_sub(start))
                        .filter(|&n| n > 0);
                }
                _ => {}
            }
        }
        let foot = match s.steps {
            [1, 0] => Some(0),
            [0, 1] => Some(1),
            [0, 0] => None,
            _ => {
                self.reset();
                return Gait::Unknown;
            }
        };
        if let Some(i) = foot {
            if old & (1 << i) != 0 || ground & (1 << i) == 0 {
                self.reset();
                return Gait::Unknown;
            }
            let contact = self.previous_contact[i].take();
            let prior = self.last_step.replace((i, s.start));
            self.gait = match (prior, contact, self.calibration.as_ref()) {
                (Some((other, at)), Some(contact), Some(c)) if other != i => s
                    .start
                    .checked_sub(at)
                    .map_or(Gait::Unknown, |interval| c.classify(interval, contact)),
                _ => Gait::Unknown,
            };
        }
        // A sustained classification applies only to continuously observed
        // active coverage within its measured inter-step envelope.
        if let (Some((_, at)), Some(c)) = (self.last_step, self.calibration.as_ref())
            && s.end.saturating_sub(at) <= c.max_interval(self.gait)
        {
            return self.gait;
        }
        self.gait = Gait::Unknown;
        Gait::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn calibration() -> Calibration {
        // Synthetic test fixture only; never shipped as calibration data.
        Calibration::parse(br#"{"version":1,"receiver_product":12087,"receiver_serial":"test-only","walking":[{"interval_ms":450,"contact_ms":500},{"interval_ms":550,"contact_ms":650}],"running":[{"interval_ms":250,"contact_ms":200},{"interval_ms":350,"contact_ms":300}]}"#).unwrap()
    }
    #[test]
    fn measured_bands_and_ambiguous_values() {
        let c = calibration();
        assert_eq!(c.classify(500, 600), Gait::Walking);
        assert_eq!(c.classify(300, 250), Gait::Running);
        assert_eq!(c.classify(400, 400), Gait::Unknown);
        assert_eq!(c.classify(300, 600), Gait::Unknown);
        assert_eq!(c.classify(500, 250), Gait::Unknown);
        let bad=br#"{"version":1,"receiver_product":12087,"receiver_serial":"test-only","walking":[{"interval_ms":300,"contact_ms":200},{"interval_ms":350,"contact_ms":300}],"running":[{"interval_ms":300,"contact_ms":200},{"interval_ms":350,"contact_ms":300}]}"#;
        assert!(Calibration::parse(bad).is_err());
    }
    fn sample(c: &mut Classifier, t: u64, ground: u32, steps: [u32; 2], width: u64) -> Gait {
        c.sample(Sample {
            start: t,
            end: t + width,
            ns: t * 1_000_000,
            ground: Some(ground),
            steps,
            active: width,
        })
    }
    #[test]
    fn continuous_alternating_contacts_and_gaps() {
        let mut c = Classifier::new(Some(calibration()));
        // Full previous left stance: 100..700. Prior right landing at 600.
        assert_eq!(sample(&mut c, 0, 0, [0, 0], 100), Gait::Unknown);
        assert_eq!(sample(&mut c, 100, 1, [1, 0], 500), Gait::Unknown);
        assert_eq!(sample(&mut c, 600, 3, [0, 1], 100), Gait::Unknown);
        assert_eq!(sample(&mut c, 700, 2, [0, 0], 400), Gait::Unknown);
        assert_eq!(sample(&mut c, 1100, 3, [1, 0], 100), Gait::Walking);
        assert_eq!(sample(&mut c, 1200, 1, [0, 0], 100), Gait::Walking);
        assert_eq!(sample(&mut c, 1400, 3, [0, 1], 100), Gait::Unknown); // gap
        assert_eq!(sample(&mut c, 1500, 3, [1, 1], 100), Gait::Unknown);
    }
    #[test]
    fn running_requires_measured_contact_and_alternation() {
        let mut c = Classifier::new(Some(calibration()));
        sample(&mut c, 0, 0, [0, 0], 50);
        sample(&mut c, 50, 1, [1, 0], 250);
        sample(&mut c, 300, 0, [0, 0], 50);
        sample(&mut c, 350, 2, [0, 1], 250);
        sample(&mut c, 600, 0, [0, 0], 50);
        assert_eq!(sample(&mut c, 650, 1, [1, 0], 50), Gait::Running);
        assert_eq!(sample(&mut c, 700, 0, [0, 0], 250), Gait::Running);
        assert_eq!(sample(&mut c, 950, 1, [1, 0], 50), Gait::Unknown); // repeated same foot
    }
    #[test]
    fn missing_calibration_and_ground_are_unknown() {
        let f = VerifiedHidFrame::fixture(1000, 1010, 1, 10);
        assert_eq!(Classifier::default().observe(&f), Gait::Unknown);
        assert_eq!(
            Classifier::new(Some(calibration())).observe(&f),
            Gait::Unknown
        );
    }
}
