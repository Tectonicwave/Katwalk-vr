//! Walking feedback using the documented C2+ A1 receiver commands.
//! Levels 1 and 5 are captured values; level 3 uses the captured 500
//! intensity. Levels 2 and 4 interpolate between the captured endpoints.

use crate::calibration::Sample;
use crate::sensors::HID_REPORT_BYTES;
use std::io::{self, Write};
use std::time::{Duration, Instant};

const PULSE: Duration = Duration::from_millis(250);
const RETRY: Duration = Duration::from_millis(100);
const FOOT_ALTERNATION_RESET: Duration = Duration::from_millis(700);
const MIN_CONTACT_COUNTS: f64 = 5.0;
const CONTACT_RELEASE_RATIO: f64 = 0.5;
const MAX_VIBRATION_LEVEL: u8 = 5;

const INTENSITIES: [u16; 6] = [0, 166, 333, 500, 666, 833];

pub fn level(value: f32) -> u8 {
    // Fail closed for invalid configuration rather than selecting maximum.
    if value.is_finite() && (0.0..=f32::from(MAX_VIBRATION_LEVEL)).contains(&value) {
        value.round() as u8
    } else {
        0
    }
}

pub fn supported(pid: &str) -> bool {
    matches!(pid, "2F37" | "3F12")
}

fn command(level: u8) -> [u8; 10] {
    let [high_byte, low_byte] = INTENSITIES[level as usize].to_be_bytes();

    [0x1f, 0x55, 0xaa, 0, 0, 0xa1, 0, 2, high_byte, low_byte]
}

fn write_report(writer: &mut impl Write, payload: &[u8; 10]) -> io::Result<()> {
    let mut report = [0u8; HID_REPORT_BYTES];
    report[1..11].copy_from_slice(payload);

    // HID writes are whole reports. A short write must not send a second,
    // malformed report with only the remainder.
    if writer.write(&report)? != report.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short vibration HID report",
        ));
    }

    Ok(())
}

#[derive(Default)]
pub struct WalkingHaptics {
    supported: bool,
    feet: [bool; 2],
    last_foot: Option<usize>,
    last_pulse: Option<Instant>,
    until: Option<Instant>,
    active_level: u8,
    stop_pending: bool,
    next_retry: Option<Instant>,
    fault: Option<String>,
}

impl WalkingHaptics {
    pub fn new(pid: &str, writer: &mut impl Write, now: Instant) -> Self {
        let mut result = Self {
            supported: supported(pid),
            ..Self::default()
        };

        if result.supported {
            // Clear any previous motor state when claiming a known receiver.
            result.stop_pending = true;
            result.stop(writer, now);
        }

        result
    }

    pub fn supported(&self) -> bool {
        self.supported
    }

    pub fn active_level(&self) -> u8 {
        self.active_level
    }

    pub fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    fn fail(&mut self, action: &str, error: io::Error) {
        let message = format!(
            "Vibration {action} failed: {error}. Restart KatWalk after checking the receiver."
        );

        if self.fault.is_none() {
            eprintln!("{message}");
            self.fault = Some(message);
        }
    }

    fn stop(&mut self, writer: &mut impl Write, now: Instant) {
        self.until = None;

        if !self.stop_pending {
            return;
        }
        match write_report(writer, &command(0)) {
            Ok(()) => {
                self.active_level = 0;
                self.stop_pending = false;
                self.next_retry = None;
            }
            Err(e) => {
                self.fail("stop", e);
                self.next_retry = Some(now + RETRY);
            }
        }
    }

    pub fn tick(&mut self, writer: &mut impl Write, now: Instant) {
        if self.until.is_some_and(|t| now >= t)
            || (self.stop_pending && self.next_retry.is_some_and(|t| now >= t))
        {
            self.stop(writer, now);
        }
    }

    fn clear_contact_history(&mut self) {
        self.feet = [false; 2];
        self.last_foot = None;
        self.last_pulse = None;
    }

    pub fn suspend(&mut self, writer: &mut impl Write, now: Instant) {
        self.clear_contact_history();

        if self.next_retry.is_none_or(|t| now >= t) {
            self.stop(writer, now);
        }
    }

    pub fn disconnect(&mut self, writer: &mut impl Write, now: Instant) {
        self.clear_contact_history();
        // The descriptor is about to close; no later tick can retry a pending motor-off.
        self.stop(writer, now);
    }

    pub fn shutdown(&mut self, writer: &mut impl Write, now: Instant) {
        // Unconditionally attempt motor-off again on normal shutdown.
        if self.supported {
            self.stop_pending = true;
            self.stop(writer, now);
        }
    }

    pub fn observe(
        &mut self,
        writer: &mut impl Write,
        sample: &Sample,
        selected: u8,
        deadzone: f32,
        muted: bool,
    ) {
        let now = sample.time;
        self.tick(writer, now);

        if !self.supported
            || self.fault.is_some()
            || selected == 0
            || selected > MAX_VIBRATION_LEVEL
            || muted
            || !sample.fresh_left
            || !sample.fresh_right
            || sample.left.is_none()
            || sample.right.is_none()
            || !crate::sensors::valid_quaternion(sample.q)
            || !deadzone.is_finite()
            || deadzone < 0.0
        {
            self.suspend(writer, now);

            return;
        }
        // Changes to intensity never leave the previous level running.
        if self.active_level != 0 && self.active_level != selected {
            self.stop(writer, now);

            if self.fault.is_some() {
                return;
            }
        }

        // Preserve the receiver's current enable state. The enable command
        // is not a verified absolute setter and must not be sent automatically.
        let threshold = f64::from(deadzone).max(MIN_CONTACT_COUNTS);
        let mut new_contacts = [false; 2];

        for (i, (grounded, foot)) in [(sample.gl, sample.left), (sample.gr, sample.right)]
            .into_iter()
            .enumerate()
        {
            let magnitude = foot.map_or(0.0, |(x, y)| f64::from(x).hypot(f64::from(y)));
            let active = grounded
                && magnitude
                    >= if self.feet[i] {
                        threshold * CONTACT_RELEASE_RATIO
                    } else {
                        threshold
                    };
            new_contacts[i] = active && !self.feet[i];
            self.feet[i] = active;
        }
        // Real grounded optical movement, not cruise or smoothed output.
        // Alternation filters repeated fluctuations during a single slide.
        if self
            .last_pulse
            .is_some_and(|t| now.saturating_duration_since(t) > FOOT_ALTERNATION_RESET)
        {
            self.last_foot = None;
        }
        let Some(foot) = (0..2).find(|&i| new_contacts[i] && self.last_foot != Some(i)) else {
            return;
        };
        if self.until.is_some() || self.stop_pending {
            return;
        }

        // A failed activation may nevertheless have reached the device.
        // Mark the stop obligation before writing and retain it on failure.
        self.stop_pending = true;

        match write_report(writer, &command(selected)) {
            Ok(()) => {
                self.active_level = selected;
                self.until = Some(now + PULSE);
                self.last_pulse = Some(now);
                self.last_foot = Some(foot);
            }
            Err(e) => {
                self.fail("activation", e);
                self.stop(writer, now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(time: Instant, left_counts: i16, right_counts: i16) -> Sample {
        Sample {
            time,
            q: [1., 0., 0., 0.],
            left: Some((0, left_counts)),
            right: Some((0, right_counts)),
            gl: true,
            gr: true,
            fresh_left: true,
            fresh_right: true,
        }
    }

    fn packets(bytes: &[u8]) -> Vec<[u8; 10]> {
        assert_eq!(bytes.len() % 33, 0);

        bytes
            .as_chunks::<33>()
            .0
            .iter()
            .map(|p| {
                assert_eq!(p[0], 0);
                assert_eq!(&p[11..], &[0; 22]);

                p[1..11].try_into().unwrap()
            })
            .collect()
    }

    #[test]
    fn captured_commands_match_receiver_protocol() {
        assert_eq!(command(1), [0x1f, 0x55, 0xaa, 0, 0, 0xa1, 0, 2, 0, 0xa6]);
        assert_eq!(command(5), [0x1f, 0x55, 0xaa, 0, 0, 0xa1, 0, 2, 3, 0x41]);
        assert_eq!(command(0), [0x1f, 0x55, 0xaa, 0, 0, 0xa1, 0, 2, 0, 0]);
    }

    #[test]
    fn invalid_vibration_levels_are_rejected() {
        assert_eq!(level(f32::NAN), 0);
        assert_eq!(level(6.), 0);
        assert_eq!(level(-1.), 0);
        assert_eq!(level(5.), 5);
    }

    #[test]
    fn alternating_real_steps_pulse_and_expire_without_more_frames() {
        let start = Instant::now();
        let mut reports = Vec::new();
        let mut haptics = WalkingHaptics::new("2F37", &mut reports, start);
        haptics.observe(&mut reports, &sample(start, 0, 0), 5, 60., false);
        haptics.observe(
            &mut reports,
            &sample(start + Duration::from_millis(110), 300, 0),
            5,
            60.,
            false,
        );
        haptics.observe(
            &mut reports,
            &sample(start + Duration::from_millis(200), 300, 0),
            5,
            60.,
            false,
        );

        assert_eq!(haptics.active_level(), 5);

        haptics.tick(&mut reports, start + Duration::from_millis(360));

        assert_eq!(haptics.active_level(), 0);

        haptics.observe(
            &mut reports,
            &sample(start + Duration::from_millis(400), 0, 400),
            2,
            60.,
            false,
        );
        haptics.tick(&mut reports, start + Duration::from_millis(650));

        assert_eq!(
            packets(&reports),
            [command(0), command(5), command(0), command(2), command(0)]
        );
    }

    #[test]
    fn off_muted_missing_and_invalid_samples_cannot_start_and_stop_active_motor() {
        enum Inhibition {
            Off,
            Muted,
            StaleShoe,
            InvalidQuaternion,
            MissingShoe,
        }

        for reason in [
            Inhibition::Off,
            Inhibition::Muted,
            Inhibition::StaleShoe,
            Inhibition::InvalidQuaternion,
            Inhibition::MissingShoe,
        ] {
            let start = Instant::now();
            let mut reports = Vec::new();
            let mut haptics = WalkingHaptics::new("2F37", &mut reports, start);
            haptics.observe(&mut reports, &sample(start, 0, 0), 5, 60., false);
            haptics.observe(
                &mut reports,
                &sample(start + Duration::from_millis(100), 300, 0),
                5,
                60.,
                false,
            );
            let mut s = sample(
                start + Duration::from_millis(100) + Duration::from_millis(10),
                0,
                300,
            );

            let (selected, muted) = match reason {
                Inhibition::Off => (0, false),
                Inhibition::Muted => (5, true),
                Inhibition::StaleShoe => {
                    s.fresh_right = false;
                    (5, false)
                }
                Inhibition::InvalidQuaternion => {
                    s.q = [0.; 4];
                    (5, false)
                }
                Inhibition::MissingShoe => {
                    s.right = None;
                    (5, false)
                }
            };

            haptics.observe(&mut reports, &s, selected, 60., muted);

            assert_eq!(haptics.active_level(), 0);
            assert_eq!(packets(&reports), [command(0), command(5), command(0)]);

            haptics.observe(&mut reports, &s, selected, 60., muted);

            assert_eq!(packets(&reports).len(), 3);
        }
    }

    #[test]
    fn unsupported_receiver_and_stationary_noise_never_activate() {
        let start = Instant::now();
        let mut reports = Vec::new();
        let mut haptics = WalkingHaptics::new("OTHER", &mut reports, start);
        haptics.observe(&mut reports, &sample(start, 300, 0), 5, 60., false);

        assert!(reports.is_empty());

        let mut haptics = WalkingHaptics::new("2F37", &mut reports, start);
        haptics.observe(&mut reports, &sample(start, 1, 0), 5, 60., false);

        assert_eq!(packets(&reports), [command(0)]);
    }

    #[test]
    fn preserves_enable_state_and_normal_shutdown() {
        let start = Instant::now();
        let mut reports = Vec::new();
        let mut haptics = WalkingHaptics::new("2F37", &mut reports, start);
        haptics.observe(&mut reports, &sample(start, 300, 0), 5, 60., false);

        assert_eq!(haptics.active_level(), 5);
        assert_eq!(packets(&reports), [command(0), command(5)]);

        haptics.shutdown(&mut reports, start + Duration::from_millis(10));

        assert_eq!(packets(&reports), [command(0), command(5), command(0)]);
    }

    #[test]
    fn disconnect_attempts_pending_motor_off_before_retry_deadline() {
        struct FailedWrite;
        impl Write for FailedWrite {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("test USB failure"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let start = Instant::now();
        let mut reports = Vec::new();
        let mut haptics = WalkingHaptics::new("2F37", &mut reports, start);
        haptics.observe(&mut reports, &sample(start, 300, 0), 5, 60., false);
        let stop_time = start + PULSE;
        haptics.tick(&mut FailedWrite, stop_time);
        assert!(haptics.stop_pending);

        let disconnect_time = stop_time + Duration::from_millis(1);
        haptics.suspend(&mut reports, disconnect_time);
        assert_eq!(packets(&reports), [command(0), command(5)]);
        assert!(haptics.stop_pending);

        haptics.disconnect(&mut reports, disconnect_time);
        assert_eq!(packets(&reports), [command(0), command(5), command(0)]);
        assert!(!haptics.stop_pending);
        assert_eq!(haptics.active_level(), 0);
        assert!(haptics.fault().is_some());
    }

    #[test]
    fn failed_stop_retries_and_latches_fault() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("test USB failure"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let start = Instant::now();
        let mut reports = Vec::new();
        let mut haptics = WalkingHaptics::new("2F37", &mut reports, start);
        haptics.observe(&mut reports, &sample(start, 0, 0), 5, 60., false);
        haptics.observe(
            &mut reports,
            &sample(start + Duration::from_millis(100), 300, 0),
            5,
            60.,
            false,
        );
        haptics.tick(&mut Broken, start + Duration::from_millis(100) + PULSE);

        assert!(haptics.stop_pending);
        assert!(haptics.fault().is_some());

        haptics.tick(
            &mut reports,
            start + Duration::from_millis(100) + PULSE + RETRY,
        );

        assert!(!haptics.stop_pending);
        assert_eq!(haptics.active_level(), 0);

        haptics.observe(
            &mut reports,
            &sample(start + Duration::from_secs(1), 0, 300),
            5,
            60.,
            false,
        );

        assert_eq!(packets(&reports), [command(0), command(5), command(0)]);
    }
}
