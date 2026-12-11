//! C2-series battery estimates. The 2025-11-03 C2 Plus Enhanced owner's
//! manual, p. 13, specifies 7 hours runtime and about 1 hour charging.
//! These are nominal values, not measured current or a charging-state flag.
//! Adapt only after an observed, uninterrupted discharge trend exceeds
//! integer-percent quantization and has adequate elapsed time.

use std::time::{Duration, Instant};

const NOMINAL_RUNTIME_HOURS: f64 = 7.0;
const NOMINAL_CHARGE_MINUTES: f64 = 60.0;
const MAX_DISCHARGE_SAMPLE_GAP: Duration = Duration::from_secs(30);
const MIN_DISCHARGE_PERCENT_DROP: u8 = 3;
const MIN_DISCHARGE_OBSERVATION_HOURS: f64 = 0.25;
pub(crate) const LOW_BATTERY_PERCENT: u8 = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub(crate) struct Estimate {
    pub remaining_minutes: Option<u32>,
    pub charge_minutes: Option<u32>,
    pub learned: bool,
}

#[derive(Default)]
pub(crate) struct Tracker {
    first: Option<(Instant, u8)>,
    last: Option<(Instant, u8)>,
    rate: Option<f64>,
}

impl Tracker {
    pub fn observe(&mut self, now: Instant, percent: Option<u8>) -> Estimate {
        let Some(percent) = percent.filter(|percent| *percent <= 100) else {
            self.disconnect();

            return Estimate::default();
        };

        // Never count time between disconnected/sleeping sensor sessions.
        // A rising percentage is not evidence of charging (voltage recovery
        // also occurs); start a new discharge observation instead.
        let reset = self.last.is_none_or(|(last_seen, previous_percent)| {
            now.saturating_duration_since(last_seen) > MAX_DISCHARGE_SAMPLE_GAP
                || percent > previous_percent
        });

        if reset {
            self.first = Some((now, percent));
        }

        self.last = Some((now, percent));

        if let Some((start, initial)) = self.first {
            let hours = now.saturating_duration_since(start).as_secs_f64() / 3600.0;
            let percent_drop = initial.saturating_sub(percent);

            // A conservative minimum of three percentage points across at
            // least fifteen minutes limits noise from quantized status reports.
            if percent_drop >= MIN_DISCHARGE_PERCENT_DROP
                && hours >= MIN_DISCHARGE_OBSERVATION_HOURS
            {
                let measured_rate = f64::from(percent_drop) / hours;

                if measured_rate.is_finite() && measured_rate > 0.0 {
                    self.rate = Some(measured_rate);
                }
            }
        }

        let rate = self.rate.unwrap_or(100.0 / NOMINAL_RUNTIME_HOURS);

        Estimate {
            remaining_minutes: Some((f64::from(percent) / rate * 60.0).round() as u32),
            charge_minutes: Some(
                (f64::from(100 - percent) / 100.0 * NOMINAL_CHARGE_MINUTES).ceil() as u32,
            ),
            learned: self.rate.is_some(),
        }
    }

    pub fn disconnect(&mut self) {
        self.first = None;
        self.last = None;
        // Retain the last valid observed rate across sleeps in this app run.
    }
}

pub(crate) fn duration(minutes: u32) -> String {
    if minutes == 0 {
        "0 min".into()
    } else if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{}h {:02}m", minutes / 60, minutes % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nominal_estimates_and_full_empty_endpoints() {
        let start = Instant::now();
        let mut tracker = Tracker::default();

        assert_eq!(
            tracker.observe(start, Some(20)),
            Estimate {
                remaining_minutes: Some(84),
                charge_minutes: Some(48),
                learned: false
            }
        );
        assert_eq!(tracker.observe(start, Some(100)).charge_minutes, Some(0));
        assert_eq!(tracker.observe(start, Some(0)).remaining_minutes, Some(0));
        assert_eq!(tracker.observe(start, None), Estimate::default());
        assert_eq!(tracker.observe(start, Some(101)), Estimate::default());
    }

    #[test]
    fn learns_only_from_continuous_measured_discharge() {
        let start = Instant::now();
        let mut tracker = Tracker::default();

        for i in 0..=180 {
            let estimate = tracker.observe(
                start + Duration::from_secs(i * 5),
                Some(80 - (i / 60) as u8),
            );

            assert_eq!(estimate.learned, i == 180);
        }

        // 3 points in 15 minutes = 12 points/hour; 77% -> 385 min.
        let estimate = tracker.observe(start + Duration::from_secs(900), Some(77));

        assert_eq!(estimate.remaining_minutes, Some(385));
        assert!(estimate.learned);
    }

    #[test]
    fn disconnect_and_rising_voltage_do_not_fake_discharge() {
        let start = Instant::now();
        let mut tracker = Tracker::default();
        tracker.observe(start, Some(90));

        assert!(
            !tracker
                .observe(start + Duration::from_secs(3600), Some(60))
                .learned
        );

        tracker.disconnect();

        assert!(
            !tracker
                .observe(start + Duration::from_secs(7200), Some(40))
                .learned
        );

        for i in 1..=180 {
            assert!(
                !tracker
                    .observe(
                        start + Duration::from_secs(7200 + i * 5),
                        Some(40 + (i / 60) as u8)
                    )
                    .learned
            );
        }
    }
}
