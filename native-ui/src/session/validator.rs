use super::accumulator::CompletedSession;
use super::protocol::{ABI_VERSION, TelemetryFrame};
use crate::runtime::fitness_observer::VerifiedHidFrame;

pub(super) fn frame(
    frame: &VerifiedHidFrame,
    previous_end: Option<u64>,
    previous_ns: Option<u64>,
) -> Result<(), String> {
    let (start, end, count, active) = frame.interval();
    let t = frame.telemetry();
    let id = frame.identity();
    if start >= end
        || active > end - start
        || (count == 0 && active == 0)
        || previous_end.is_some_and(|old| start < old)
        || previous_ns.is_some_and(|old| t.monotonic_ns <= old)
        || id.usb_vendor != 0xc4f4
        || !matches!(id.usb_product, 0x2f37 | 0x3f37 | 0x3f12)
        || id.validate().is_err()
        || t.struct_size as usize != std::mem::size_of::<TelemetryFrame>()
        || t.abi_version != ABI_VERSION
        || t.gait_state > 2
        || t.ground_contact_flags & !3 != 0
        || t.known_fields & !3 != 0
        || (t.known_fields & 1 != 0 && !t.heading_degrees.is_finite())
    {
        return Err("Invalid, overlapping or retrograde verified observation".into());
    }
    Ok(())
}

pub(super) fn utc_timestamp(ms: u64) -> Result<String, String> {
    let seconds: libc::time_t = (ms / 1000).try_into().map_err(|_| "Timestamp overflow")?;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: gmtime_r writes only into the supplied uninitialized tm buffer.
    if unsafe { libc::gmtime_r(&seconds, tm.as_mut_ptr()) }.is_null() {
        return Err("Timestamp out of range".into());
    }
    // SAFETY: gmtime_r returned non-null, so it initialized the full tm value.
    let t = unsafe { tm.assume_init() };
    let year = t
        .tm_year
        .checked_add(1900)
        .ok_or("Timestamp year overflow")?;
    if !(1970..=9999).contains(&year) {
        return Err("Timestamp year out of range".into());
    }
    Ok(format!(
        "{year:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    ))
}

pub(super) fn minutes(start: u64, end: u64) -> Result<u64, String> {
    // Use exactly the seconds represented by the exported timestamps.
    let seconds = (end / 1000)
        .checked_sub(start / 1000)
        .ok_or("Retrograde timestamp")?;
    let (whole, rem) = (seconds / 60, seconds % 60);
    // Nearest minute, ties-to-even, as Convert.ToInt32.
    Ok(whole + u64::from(rem > 30 || (rem == 30 && whole % 2 != 0)))
}

pub(super) fn distance(count: u64) -> f64 {
    (count as f64 * 0.7 * 10_000.0).round() / 10_000.0
}

pub(super) fn completed(r: &CompletedSession) -> Result<(), String> {
    if let Some(id) = r.hardware() {
        id.validate()?;
        if id.usb_product != r.receiver_product || id.receiver_sn != r.receiver_serial {
            return Err("Completed session receiver identity mismatch".into());
        }
    }

    let classification = match (
        r.walking_steps,
        r.running_steps,
        r.walking_time_ms,
        r.running_time_ms,
    ) {
        (Some(w), Some(run), Some(wt), Some(rt)) => w
            .checked_add(run)
            .and_then(|n| n.checked_add(r.unclassified_steps))
            .zip(
                wt.checked_add(rt)
                    .and_then(|n| n.checked_add(r.unclassified_active_ms)),
            ),
        // Existing v1 wholly-unclassified records remain readable verbatim.
        (None, None, None, None) => Some((r.unclassified_steps, r.unclassified_active_ms)),
        _ => None,
    };
    if !matches!(r.receiver_product, 0x2f37 | 0x3f37 | 0x3f12)
        || r.provenance != "local_optical_candidates_not_device_attestation"
        || r.receiver_serial
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.len() >= 64 || s.chars().any(char::is_control))
        || r.steps() == 0
        || r.step_count > 1u64 << 53
        || r.total_milliseconds == 0
        || r.end_ms / 1000 <= r.start_ms / 1000
        || r.end_ms.checked_sub(r.start_ms) != Some(r.total_milliseconds)
        || !classification.is_some_and(|(steps, active)| {
            steps == r.step_count && active > 0 && active <= r.total_milliseconds
        })
        || r.distance_meters != distance(r.step_count)
        || r.time_zone != "+00:00"
        || r.game_start_time != utc_timestamp(r.start_ms)?
        || r.game_end_time != utc_timestamp(r.end_ms)?
        || r.minutes != minutes(r.start_ms, r.end_ms)?
    {
        return Err("Completed session invariant failed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn classified_fixture() -> CompletedSession {
        CompletedSession {
            receiver_product: 0x2f37,
            receiver_serial: None,
            hardware_identity: None,
            start_ms: 1000,
            end_ms: 61_000,
            game_start_time: utc_timestamp(1000).unwrap(),
            game_end_time: utc_timestamp(61_000).unwrap(),
            time_zone: "+00:00".into(),
            minutes: 1,
            step_count: 60,
            walking_steps: Some(50),
            running_steps: Some(10),
            unclassified_steps: 0,
            walking_time_ms: Some(40_000),
            running_time_ms: Some(10_000),
            unclassified_active_ms: 0,
            total_milliseconds: 60_000,
            distance_meters: distance(60),
            provenance: "local_optical_candidates_not_device_attestation".into(),
        }
    }

    #[test]
    fn legacy_identity_absent_and_new_identity_must_match() {
        let mut r = classified_fixture();
        let raw = serde_json::to_vec(&r).unwrap();
        let legacy: CompletedSession = serde_json::from_slice(&raw).unwrap();
        assert!(legacy.hardware_identity.is_none());
        assert!(completed(&legacy).is_ok());
        let id = super::super::protocol::DeviceIdentity::from_receiver(0x2f37, "fixture-only")
            .snapshot()
            .unwrap();
        r.hardware_identity = Some(id);
        assert!(completed(&r).is_err());
        r.receiver_serial = Some("fixture-only".into());
        assert!(completed(&r).is_ok());
        r.hardware_identity.as_mut().unwrap().usb_product = 0x3f12;
        assert!(completed(&r).is_err());
    }
    #[test]
    fn classified_invariants_fail_closed() {
        let good = classified_fixture();
        assert!(completed(&good).is_ok());
        let mut bad = classified_fixture();
        bad.running_steps = Some(11);
        assert!(completed(&bad).is_err());
        let mut bad = classified_fixture();
        bad.distance_meters += 0.01;
        assert!(completed(&bad).is_err());
        let mut bad = classified_fixture();
        bad.running_time_ms = Some(21_000);
        assert!(completed(&bad).is_err());
        let mut bad = classified_fixture();
        bad.minutes = 2;
        assert!(completed(&bad).is_err());
        let mut bad = classified_fixture();
        bad.time_zone = "+10:00".into();
        assert!(completed(&bad).is_err());
        let mut bad = classified_fixture();
        bad.unclassified_steps = 1;
        assert!(completed(&bad).is_err());
        let mut bad = classified_fixture();
        bad.game_end_time = bad.game_start_time.clone();
        assert!(completed(&bad).is_err());
    }

    #[test]
    fn mixed_and_legacy_buckets_are_lossless() {
        let mut r = classified_fixture();
        r.walking_steps = Some(40);
        r.unclassified_steps = 10;
        r.unclassified_active_ms = 5_000;
        assert!(completed(&r).is_ok());
        r.unclassified_active_ms = 11_000;
        assert!(completed(&r).is_err());
        r.walking_steps = None;
        assert!(completed(&r).is_err());
        r.walking_steps = None;
        r.running_steps = None;
        r.walking_time_ms = None;
        r.running_time_ms = None;
        r.unclassified_steps = 60;
        r.unclassified_active_ms = 50_000;
        assert!(completed(&r).is_ok());
    }

    #[test]
    fn deterministic_utc_and_rounding() {
        assert_eq!(utc_timestamp(0).unwrap(), "1970-01-01 00:00:00");
        assert_eq!(minutes(999, 30_999).unwrap(), 0);
        assert_eq!(minutes(999, 90_999).unwrap(), 2);
        assert_eq!(minutes(999, 150_999).unwrap(), 2);
        assert!(minutes(1000, 0).is_err());
    }
}
