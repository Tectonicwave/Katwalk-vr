use super::*;

pub(super) const RATE_WINDOW: Duration = Duration::from_secs(1);
pub(super) const RATE_STALE_AFTER: Duration = Duration::from_millis(250);
pub(super) const RATE_MIN_OBSERVATION_SECONDS: f64 = 0.05;
pub(super) const SENSOR_FRESHNESS_DEFAULT: Duration = Duration::from_millis(50);
pub(super) const SENSOR_FRESHNESS_MIN: Duration = Duration::from_millis(20);
pub(super) const SENSOR_FRESHNESS_MAX: Duration = Duration::from_millis(250);
pub(super) const SENSOR_FRESHNESS_REPORT_PERIODS: f64 = 4.0;
pub(super) const CONTACT_CONFIRM_REPORTS: u8 = 2;

#[derive(Default)]
pub(super) struct RateMeter {
    pub(super) samples: VecDeque<Instant>,
}

impl RateMeter {
    pub(super) fn observe(&mut self, at: Instant) {
        while self
            .samples
            .front()
            .is_some_and(|first| at.saturating_duration_since(*first) > RATE_WINDOW)
        {
            self.samples.pop_front();
        }
        self.samples.push_back(at);
    }

    pub(super) fn hz(&self, now: Instant) -> u16 {
        let (Some(first), Some(last)) = (self.samples.front(), self.samples.back()) else {
            return 0;
        };
        if now.saturating_duration_since(*last) > RATE_STALE_AFTER {
            return 0;
        }

        let elapsed = last.saturating_duration_since(*first).as_secs_f64();

        if self.samples.len() < 2 || elapsed < RATE_MIN_OBSERVATION_SECONDS {
            return 0;
        }

        (((self.samples.len() - 1) as f64 / elapsed).round()).clamp(0.0, u16::MAX as f64) as u16
    }
}

#[derive(Default)]
pub(super) struct SensorRates {
    channels: [RateMeter; 3],
}

impl SensorRates {
    pub(super) fn observe(&mut self, channel: usize, at: Instant) {
        if let Some(rate) = self.channels.get_mut(channel) {
            rate.observe(at);
        }
    }

    pub(super) fn snapshot(&self, now: Instant) -> [u16; 3] {
        std::array::from_fn(|index| self.channels[index].hz(now))
    }

    pub(super) fn freshness_window(&self, channel: usize, now: Instant) -> Duration {
        let hz = self.channels[channel].hz(now);

        // Allow four expected report periods for occasional dropped packets while limiting stale
        // motion.
        if hz == 0 {
            SENSOR_FRESHNESS_DEFAULT
        } else {
            Duration::from_secs_f64(SENSOR_FRESHNESS_REPORT_PERIODS / f64::from(hz))
                .clamp(SENSOR_FRESHNESS_MIN, SENSOR_FRESHNESS_MAX)
        }
    }
}

#[derive(Default)]
pub(super) struct ShoeReading {
    pub(super) position: Option<(i16, i16)>,
    pub(super) last_report: Option<Instant>,
    pub(super) grounded: bool,
    pub(super) confidence: f64,
    pub(super) contact_reports: u8,
}

impl ShoeReading {
    pub(super) fn observe(
        &mut self,
        position: Option<(i16, i16)>,
        idle: bool,
        now: Instant,
        rates: &SensorRates,
        channel: usize,
    ) {
        if self.last_report.is_none_or(|previous| {
            now.saturating_duration_since(previous) > rates.freshness_window(channel, now)
        }) {
            // A report arriving after a gap may reach us before sample_at
            // expires the previous observation. Never inherit its contact
            // confidence when reacquiring the shoe.
            self.expire_measurement();
        }

        self.contact_reports = next_contact(self.contact_reports, position.is_some() && !idle);

        if let Some(position) = position {
            self.position = Some(position);
            self.last_report = Some(now);
            self.confidence += 0.2 * ((if idle { 0.0 } else { 1.0 }) - self.confidence);
            self.grounded = !idle && self.confidence > 0.65;
        } else {
            self.position = None;
            self.last_report = None;
            self.grounded = false;
            self.confidence = 0.0;
        }
    }

    pub(super) fn expire_measurement(&mut self) {
        // Keep the timestamp for the next report's freshness check.
        self.position = None;
        self.grounded = false;
        self.confidence = 0.0;
        self.contact_reports = 0;
    }
}

pub(super) fn optical_contact_idle(
    idle: bool,
    optical: Option<crate::sensors::OpticalReading>,
    quality_supported: bool,
) -> bool {
    idle || !crate::sensors::optical_admitted(optical, quality_supported)
}

pub(super) fn next_contact(previous: u8, valid_non_idle: bool) -> u8 {
    if valid_non_idle {
        previous.saturating_add(1)
    } else {
        0
    }
}

pub(super) fn signed_angle(angle: f64) -> f64 {
    (angle + 180.0).rem_euclid(360.0) - 180.0
}
