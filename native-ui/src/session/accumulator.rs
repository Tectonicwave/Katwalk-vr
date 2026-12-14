//! Accumulate only opaque frames minted by the local optical observer.
//! Unknown gait stays unknown. These are not vendor-attested activity records.
use super::{
    classifier::{Calibration, Classifier, Gait},
    protocol::HardwareIdentity,
    validator,
};
use crate::runtime::fitness_observer::VerifiedHidFrame;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub(super) const WALK_GAP_MS: u64 = 60_000;

/// A finalized local observation, not an external-service receipt.
/// Unknown identity and gait remain unknown. Read through decode/window/steps
/// and hardware; mutable counters are deliberately not an extension API.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CompletedSession {
    pub(super) receiver_product: u16,
    pub(super) receiver_serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) hardware_identity: Option<HardwareIdentity>,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
    pub(super) game_start_time: String,
    pub(super) game_end_time: String,
    pub(super) time_zone: String,
    pub(super) minutes: u64,
    pub(super) step_count: u64,
    pub(super) walking_steps: Option<u64>,
    pub(super) running_steps: Option<u64>,
    pub(super) unclassified_steps: u64,
    pub(super) walking_time_ms: Option<u64>,
    pub(super) running_time_ms: Option<u64>,
    pub(super) unclassified_active_ms: u64,
    pub(super) total_milliseconds: u64,
    pub(super) distance_meters: f64,
    pub(super) provenance: String,
}

impl CompletedSession {
    /// Decode and validate a completed local observation, including historical records.
    pub fn decode(raw: &[u8]) -> Result<Self, String> {
        let record =
            serde_json::from_slice(raw).map_err(|e| format!("Invalid observation: {e}"))?;
        validator::completed(&record)?;
        Ok(record)
    }
    pub fn window(&self) -> (u64, u64) {
        (self.start_ms, self.end_ms)
    }
    pub fn steps(&self) -> u64 {
        self.step_count
    }
    pub fn hardware(&self) -> Option<&HardwareIdentity> {
        self.hardware_identity.as_ref()
    }
}

#[derive(Default)]
pub(super) struct SessionAccumulator {
    receiver: Option<HardwareIdentity>,
    start_ms: Option<u64>,
    end_ms: u64,
    last_monotonic_ns: Option<u64>,
    walking_steps: u64,
    running_steps: u64,
    walking_time_ms: u64,
    running_time_ms: u64,
    unclassified_steps: u64,
    unclassified_active_ms: u64,
    classifier: Classifier,
    cadence: VecDeque<(u64, u64)>,
    cadence_count: u64,
    invalid_cadence: bool,
}

impl SessionAccumulator {
    pub(super) fn new(calibration: Option<Calibration>) -> Self {
        Self {
            classifier: Classifier::new(calibration),
            ..Default::default()
        }
    }

    pub(super) fn gap_before(&self, frame: &VerifiedHidFrame) -> bool {
        self.start_ms.is_some() && frame.interval().0.saturating_sub(self.end_ms) >= WALK_GAP_MS
    }

    pub(super) fn ingest_verified_frame(&mut self, frame: &VerifiedHidFrame) -> Result<(), String> {
        validator::frame(
            frame,
            self.start_ms.map(|_| self.end_ms),
            self.last_monotonic_ns,
        )?;
        let (start, end, count, active) = frame.interval();
        let telemetry = frame.telemetry();
        let id = frame.identity();
        match &self.receiver {
            Some(old) if old != id => {
                return Err("Hardware identity changed within a session".into());
            }
            None => self.receiver = Some(id.clone()),
            _ => {}
        }
        self.start_ms.get_or_insert(start);
        self.end_ms = end;
        self.last_monotonic_ns = Some(telemetry.monotonic_ns);
        let checked = |value: u64, increment: u64| {
            value
                .checked_add(increment)
                .ok_or_else(|| "Session counter overflow".to_owned())
        };
        match self.classifier.observe(frame) {
            Gait::Walking => {
                self.walking_steps = checked(self.walking_steps, count)?;
                self.walking_time_ms = checked(self.walking_time_ms, active)?;
            }
            Gait::Running => {
                self.running_steps = checked(self.running_steps, count)?;
                self.running_time_ms = checked(self.running_time_ms, active)?;
            }
            Gait::Unknown => {
                self.unclassified_steps = checked(self.unclassified_steps, count)?;
                self.unclassified_active_ms = checked(self.unclassified_active_ms, active)?;
            }
        }
        // Two-second sustained window, evaluated at actual event timestamps.
        // No timer manufactures steps, and no threshold clips a counter.
        while self
            .cadence
            .front()
            .is_some_and(|&(t, _)| start - t >= 2000)
        {
            let (_, old) = self.cadence.pop_front().unwrap();
            self.cadence_count -= old;
        }
        if count > 0 {
            self.cadence.push_back((start, count));
            self.cadence_count = checked(self.cadence_count, count)?;
            if self.cadence_count > 11 {
                self.invalid_cadence = true;
            }
        }
        Ok(())
    }

    pub(super) fn finish(self) -> Result<Option<CompletedSession>, String> {
        let Some(start_ms) = self.start_ms else {
            return Ok(None);
        };
        let step_count = self
            .walking_steps
            .checked_add(self.running_steps)
            .and_then(|n| n.checked_add(self.unclassified_steps))
            .ok_or("Session step overflow")?;
        if step_count == 0
            || self.end_ms / 1000 <= start_ms / 1000
            || (self.walking_time_ms == 0
                && self.running_time_ms == 0
                && self.unclassified_active_ms == 0)
        {
            return Ok(None);
        }
        if self.invalid_cadence {
            return Err("Session rejected: sustained cadence exceeds 5.5 steps/sec".into());
        }
        let total_milliseconds = self
            .end_ms
            .checked_sub(start_ms)
            .ok_or("Retrograde session")?;
        let identity = self.receiver.ok_or("Missing receiver identity")?;
        let record = CompletedSession {
            receiver_product: identity.usb_product,
            receiver_serial: identity.receiver_sn.clone(),
            hardware_identity: Some(identity),
            start_ms,
            end_ms: self.end_ms,
            game_start_time: validator::utc_timestamp(start_ms)?,
            game_end_time: validator::utc_timestamp(self.end_ms)?,
            time_zone: "+00:00".into(),
            minutes: validator::minutes(start_ms, self.end_ms)?,
            step_count,
            walking_steps: Some(self.walking_steps),
            running_steps: Some(self.running_steps),
            unclassified_steps: self.unclassified_steps,
            walking_time_ms: Some(self.walking_time_ms),
            running_time_ms: Some(self.running_time_ms),
            unclassified_active_ms: self.unclassified_active_ms,
            total_milliseconds,
            distance_meters: validator::distance(step_count),
            provenance: "local_optical_candidates_not_device_attestation".into(),
        };
        // All three gait buckets must add up without losing counts.
        validator::completed(&record)?;
        Ok(Some(record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixture_observation_keeps_gait_unknown() {
        let start = 1_796_990_000_000;
        let mut a = SessionAccumulator::default();
        a.ingest_verified_frame(&VerifiedHidFrame::fixture(start, start + 100, 1, 100))
            .unwrap();
        a.ingest_verified_frame(&VerifiedHidFrame::fixture(
            start + 1200,
            start + 1400,
            1,
            200,
        ))
        .unwrap();
        let r = a.finish().unwrap().unwrap();
        let identity = r.hardware_identity.as_ref().unwrap();
        assert_eq!(identity.receiver_serial(), Some("test-only"));
        assert!(identity.left_sensor_sn.is_none());
        assert!(identity.firmware_version.is_none());
        assert_eq!(r.step_count, 2);
        assert_eq!(r.unclassified_steps, 2);
        assert_eq!(r.walking_steps, Some(0));
        assert_eq!(r.running_steps, Some(0));
        assert_eq!(r.unclassified_active_ms, 300);
        assert_eq!(r.total_milliseconds, 1400);
        assert_eq!(r.distance_meters, 1.4);
    }
    #[test]
    fn reject_identity_change_within_session() {
        let mut a = SessionAccumulator::default();
        a.ingest_verified_frame(&VerifiedHidFrame::fixture(1000, 1100, 1, 100))
            .unwrap();
        let other = super::super::protocol::DeviceIdentity::from_receiver(0x2f37, "different")
            .snapshot()
            .unwrap();
        let frame = VerifiedHidFrame::fixture(2000, 2100, 1, 100).with_fixture_identity(other);
        assert!(a.ingest_verified_frame(&frame).is_err());
    }
    #[test]
    fn overlap_and_sustained_cadence_rejected() {
        let mut a = SessionAccumulator::default();
        a.ingest_verified_frame(&VerifiedHidFrame::fixture(1000, 1010, 1, 10))
            .unwrap();
        assert!(
            a.ingest_verified_frame(&VerifiedHidFrame::fixture(1005, 1015, 1, 10))
                .is_err()
        );
        let mut a = SessionAccumulator::default();
        for i in 0..12 {
            let t = 1000 + i * 150;
            a.ingest_verified_frame(&VerifiedHidFrame::fixture(t, t + 10, 1, 10))
                .unwrap();
        }
        assert!(a.finish().is_err());
    }
    #[test]
    fn incomplete_subsecond_and_inactive_sessions_not_finalized() {
        for (start, end, count, active) in [(1000, 1010, 1, 10), (1000, 2000, 1, 0)] {
            let mut a = SessionAccumulator::default();
            a.ingest_verified_frame(&VerifiedHidFrame::fixture(start, end, count, active))
                .unwrap();
            assert!(a.finish().unwrap().is_none());
        }
    }

    #[test]
    fn no_step_session_not_finalized() {
        let mut a = SessionAccumulator::default();
        a.ingest_verified_frame(&VerifiedHidFrame::fixture(1000, 1010, 0, 10))
            .unwrap();
        assert!(a.finish().unwrap().is_none());
    }
}
