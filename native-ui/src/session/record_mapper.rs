//! Pure local record schema and arithmetic checks. No I/O, configuration, or service access.
use super::{accumulator::CompletedSession, validator};

/// Result of inspecting an existing observation, not proof of physical accuracy.
pub struct ObservationCheck {
    pub missing_hardware: usize,
    pub start_ms: u64,
    pub end_ms: u64,
}

pub fn check_observation(raw: &[u8]) -> Result<ObservationCheck, String> {
    let r = CompletedSession::decode(raw)?;
    if r.steps() > i32::MAX as u64 {
        return Err("Step count out of wire range".into());
    }
    if r.unclassified_steps != 0 || r.unclassified_active_ms != 0 {
        return Err("Walking/running classification is incomplete".into());
    }
    if r.receiver_serial.as_deref().is_none_or(str::is_empty) {
        return Err("Verified receiver serial is unavailable".into());
    }
    let missing_hardware = r.hardware().map_or(7, |id| {
        [
            id.receiver_sn.is_none(),
            id.left_sensor_sn.is_none(),
            id.right_sensor_sn.is_none(),
            id.waist_sensor_sn.is_none(),
            id.firmware_version.is_none(),
            id.device_type.is_none(),
            id.vehicle_hub.is_none(),
        ]
        .into_iter()
        .filter(|missing| *missing)
        .count()
    });
    let (start_ms, end_ms) = r.window();
    Ok(ObservationCheck {
        missing_hardware,
        start_ms,
        end_ms,
    })
}

// Captured contract, used for offline comparison only. No values are
// defaulted and no account identity is attached to a local observation.
const STRINGS: &[&str] = &[
    "timeZone",
    "deviceName",
    "gameId",
    "gameName",
    "leftSensorSn",
    "rightSensorSn",
    "waistSensorSn",
    "receiverSn",
    "userId",
    "deviceId",
    "gameStartTime",
    "gameEndTime",
    "walkingSpeed",
    "walkingSensitivity",
    "sideshiftSensitivity",
    "backSensitivity",
    "speedMapping",
    "roadRoughnessSimulation",
    "linearMapping",
    "mappingController",
    "directionSource",
    "locomotionControl",
    "vibrationStrength",
    "inSteamVersion",
    "gatewayVersion",
];
const INT32: &[&str] = &[
    "deviceType",
    "gamePlatform",
    "communicationTime",
    "minutes",
    "walkingSteps",
    "runningSteps",
    "stepCount",
    "deviceStatu",
    "forward",
    "sideshift",
    "cruise",
    "back",
    "isPureChair",
    "isSittingAndWalking",
    "isVehicle",
    "isCompactCar",
    "isHeavyVehicle",
    "isAircraft",
    "isMount",
    "jumps",
    "squats",
    "sneaks",
    "kneelings",
    "vibrationSwitch",
    "vehicleHub",
    "triggerBySteps",
    "runSource",
];
const INT64: &[&str] = &[
    "walkingTime",
    "runningTime",
    "sittingTime",
    "pureChairTime",
    "sittingAndWalkingTime",
    "compactCarUseTime",
    "heavyVehicleUseTime",
    "aircraftTime",
    "mountTime",
    "totalForwardTime",
    "totalSideShiftTime",
    "totalCruiseTime",
    "totalBackTime",
    "microOperationTime",
];
const NUMBER: &[&str] = &["distance", "totalMilliseconds"];
const NULLABLE: &[&str] = &["HMD", "deviceStatuDetail", "sitWalkingSpeedMapping"];

pub fn wire_field_counts() -> (usize, usize) {
    (
        STRINGS.len() + INT32.len() + INT64.len() + NUMBER.len(),
        NULLABLE.len(),
    )
}

// Schema validation is independent of transport and physical provenance.
fn validate_reference(mut value: serde_json::Value) -> Result<serde_json::Value, String> {
    let fields = value.as_object_mut().ok_or("Expected record object")?;
    for key in NULLABLE {
        if fields.get(*key).is_some_and(serde_json::Value::is_null) {
            fields.remove(*key);
        }
    }
    for key in fields.keys() {
        let k = key.as_str();
        if ![STRINGS, INT32, INT64, NUMBER, NULLABLE]
            .iter()
            .any(|group| group.contains(&k))
        {
            return Err(format!("Unknown field: {key}"));
        }
    }
    for key in STRINGS {
        if !fields.get(*key).is_some_and(serde_json::Value::is_string) {
            return Err(format!("Missing or invalid string: {key}"));
        }
    }
    for key in NULLABLE {
        if fields.get(*key).is_some_and(|v| !v.is_string()) {
            return Err(format!("Invalid nullable string: {key}"));
        }
    }
    for key in INT32 {
        if !fields
            .get(*key)
            .and_then(serde_json::Value::as_i64)
            .is_some_and(|n| i32::try_from(n).is_ok())
        {
            return Err(format!("Missing or invalid i32: {key}"));
        }
    }
    for key in INT64 {
        if fields
            .get(*key)
            .and_then(serde_json::Value::as_i64)
            .is_none()
        {
            return Err(format!("Missing or invalid i64: {key}"));
        }
    }
    for key in NUMBER {
        if !fields
            .get(*key)
            .and_then(serde_json::Value::as_f64)
            .is_some_and(f64::is_finite)
        {
            return Err(format!("Missing or invalid number: {key}"));
        }
    }
    Ok(value)
}

/// Caller-supplied identity strings. These are data, not authorization.
pub struct RecordIdentity<'a> {
    pub user_id: &'a str,
    pub device_id: &'a str,
    pub receiver_serial: &'a str,
    pub left_serial: &'a str,
    pub right_serial: &'a str,
    pub waist_serial: &'a str,
}

/// Encode a complete, independently supplied reference record. All other
/// fields must already be supplied by the caller; no missing counters or
/// device settings are manufactured from local optical estimates.
/// Does not create a queue entry or grant permission to deliver.
pub fn map_record(
    mut complete: serde_json::Value,
    identity: RecordIdentity<'_>,
) -> Result<Vec<u8>, String> {
    let fields = complete.as_object_mut().ok_or("Expected record object")?;
    for (key, value) in [
        ("userId", identity.user_id),
        ("deviceId", identity.device_id),
        ("receiverSn", identity.receiver_serial),
        ("leftSensorSn", identity.left_serial),
        ("rightSensorSn", identity.right_serial),
        ("waistSensorSn", identity.waist_serial),
    ] {
        if value.chars().any(char::is_control)
            || value.len() > 256
            || (matches!(key, "userId" | "deviceId" | "receiverSn") && value.is_empty())
        {
            return Err("Invalid identity input".into());
        }
        if let Some(previous) = fields.get(key)
            && previous.as_str() != Some(value)
        {
            return Err("Conflicting identity input".into());
        }
        fields.insert(key.into(), serde_json::Value::String(value.into()));
    }
    let value = validate_reference(complete)?;
    let n = |k: &str| value[k].as_i64().ok_or("Invalid integer");
    let steps = n("stepCount")?;
    if steps <= 0
        || n("walkingSteps")? < 0
        || n("runningSteps")? < 0
        || n("walkingSteps")?.checked_add(n("runningSteps")?) != Some(steps)
        || value["distance"].as_f64() != Some(validator::distance(steps as u64))
    {
        return Err("Step or distance invariant failed".into());
    }
    let (w, r) = (n("walkingTime")?, n("runningTime")?);
    let total = value["totalMilliseconds"]
        .as_f64()
        .ok_or("Invalid total duration")?;
    if w < 0 || r < 0 || total <= 0.0 || !w.checked_add(r).is_some_and(|n| n as f64 <= total) {
        return Err("Duration invariant failed".into());
    }
    // Local reference timestamps are UTC. Refuse other offsets rather than
    // silently changing the caller's time zone or chronology.
    if value["timeZone"].as_str() != Some("+00:00") {
        return Err("Reference mapper requires UTC timestamps".into());
    }
    fn timestamp(text: &str) -> Result<u64, String> {
        if text.len() != 19 || !text.is_ascii() {
            return Err("Invalid timestamp".into());
        }
        let parse = |a: usize, b: usize| {
            text[a..b]
                .parse::<i32>()
                .map_err(|_| "Invalid timestamp".to_owned())
        };
        // SAFETY: libc::tm is a plain C struct for which an all-zero value is valid.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        tm.tm_year = parse(0, 4)?.checked_sub(1900).ok_or("Invalid year")?;
        tm.tm_mon = parse(5, 7)?.checked_sub(1).ok_or("Invalid month")?;
        tm.tm_mday = parse(8, 10)?;
        tm.tm_hour = parse(11, 13)?;
        tm.tm_min = parse(14, 16)?;
        tm.tm_sec = parse(17, 19)?;
        // SAFETY: timegm operates on the fully initialized local tm struct.
        let seconds = unsafe { libc::timegm(&mut tm) };
        let ms = u64::try_from(seconds)
            .ok()
            .and_then(|n| n.checked_mul(1000))
            .ok_or("Invalid timestamp")?;
        if validator::utc_timestamp(ms)? != text {
            return Err("Invalid timestamp".into());
        }
        Ok(ms)
    }
    let start = timestamp(
        value["gameStartTime"]
            .as_str()
            .ok_or("Missing start time")?,
    )?;
    let end = timestamp(value["gameEndTime"].as_str().ok_or("Missing end time")?)?;
    if end <= start || u64::try_from(n("minutes")?).ok() != Some(validator::minutes(start, end)?) {
        return Err("Timestamp or minutes invariant failed".into());
    }
    serde_json::to_vec(&value).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn fixture() -> Value {
        json!({
            "receiver_product":12087,"receiver_serial":"fixture-only",
            "start_ms":1000,"end_ms":61000,"game_start_time":"1970-01-01 00:00:01",
            "game_end_time":"1970-01-01 00:01:01","time_zone":"+00:00","minutes":1,
            "step_count":60,"walking_steps":50,"running_steps":10,
            "unclassified_steps":0,"walking_time_ms":40000,"running_time_ms":10000,
            "unclassified_active_ms":0,"total_milliseconds":60000,"distance_meters":42.0,
            "provenance":"local_optical_candidates_not_device_attestation"
        })
    }
    fn check(v: Value) -> Result<usize, String> {
        check_observation(&serde_json::to_vec(&v).unwrap()).map(|r| r.missing_hardware)
    }
    fn reference_fixture() -> Value {
        // Schema-only synthetic fixture; never reads real account/device IDs.
        let mut v = serde_json::Map::new();
        for k in STRINGS {
            v.insert((*k).into(), json!("fixture"));
        }
        for k in INT32.iter().chain(INT64) {
            v.insert((*k).into(), json!(0));
        }
        for k in NUMBER {
            v.insert((*k).into(), json!(0.0));
        }
        for k in NULLABLE {
            v.insert((*k).into(), Value::Null);
        }
        Value::Object(v)
    }
    #[test]
    fn mapper_uses_explicit_identity_and_validates_complete_reference() {
        let mut v = reference_fixture();
        for k in [
            "userId",
            "deviceId",
            "receiverSn",
            "leftSensorSn",
            "rightSensorSn",
            "waistSensorSn",
        ] {
            v.as_object_mut().unwrap().remove(k);
        }
        for (k, x) in [
            ("gameStartTime", json!("2000-01-01 00:00:00")),
            ("gameEndTime", json!("2000-01-01 00:01:00")),
            ("timeZone", json!("+00:00")),
            ("minutes", json!(1)),
            ("walkingSteps", json!(50)),
            ("runningSteps", json!(10)),
            ("stepCount", json!(60)),
            ("walkingTime", json!(40000)),
            ("runningTime", json!(10000)),
            ("totalMilliseconds", json!(60000.0)),
            ("distance", json!(42.0)),
        ] {
            v[k] = x;
        }
        let id = || RecordIdentity {
            user_id: "fixture-user",
            device_id: "fixture-device",
            receiver_serial: "fixture-receiver",
            left_serial: "fixture-left",
            right_serial: "fixture-right",
            waist_serial: "fixture-waist",
        };
        let mapped: Value = serde_json::from_slice(&map_record(v.clone(), id()).unwrap()).unwrap();
        assert_eq!(mapped.as_object().unwrap().len(), 68);
        assert_eq!(mapped["userId"], "fixture-user");
        assert_eq!(mapped["receiverSn"], "fixture-receiver");
        for (k, x) in [
            ("stepCount", json!(61)),
            ("distance", json!(42.1)),
            ("runningTime", json!(30000)),
            ("minutes", json!(2)),
            ("gameEndTime", json!("2000-02-30 00:00:00")),
            ("timeZone", json!("+10:00")),
            ("userId", json!("fixture-other")),
        ] {
            let mut bad = v.clone();
            bad[k] = x;
            assert!(map_record(bad, id()).is_err(), "{k}");
        }
    }

    #[test]
    fn captured_schema_has_exact_types_and_null_omission() {
        assert_eq!(wire_field_counts(), (68, 3));
        let original = reference_fixture();
        assert_eq!(original.as_object().unwrap().len(), 71);
        let result = validate_reference(original.clone()).unwrap();
        assert_eq!(result.as_object().unwrap().len(), 68);
        for k in NULLABLE {
            assert!(result.get(*k).is_none());
        }
        for (k, v) in result.as_object().unwrap() {
            assert_eq!(&original[k], v);
        }
        let bytes = serde_json::to_vec(&result).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), result);
        let mut populated = original;
        populated["HMD"] = json!("fixture-hmd");
        assert_eq!(validate_reference(populated).unwrap()["HMD"], "fixture-hmd");
    }
    #[test]
    fn captured_schema_rejects_missing_unknown_and_wrong_types() {
        let mut v = reference_fixture();
        v.as_object_mut().unwrap().remove("receiverSn");
        assert!(validate_reference(v).is_err());
        for (k, value) in [
            ("userId", json!(42)),
            ("stepCount", json!(true)),
            ("walkingSteps", json!(2147483648_i64)),
            ("minutes", json!(1.0)),
            ("runningTime", json!("1")),
            ("distance", Value::Null),
            ("extra", json!(0)),
            ("HMD", json!(42)),
        ] {
            let mut v = reference_fixture();
            v[k] = value;
            assert!(validate_reference(v).is_err(), "{k}");
        }
    }
    #[test]
    fn session_bound_hardware_snapshot_is_checked_without_filling_unknowns() {
        let mut r = fixture();
        assert_eq!(check(r.clone()).unwrap(), 7);
        r["hardware_identity"] = json!({
            "abi_version":1,"usb_vendor":50420,"usb_product":12087,
            "receiver_sn":"fixture-only","left_sensor_sn":null,
            "right_sensor_sn":null,"waist_sensor_sn":null,"firmware_version":null,
            "device_type":null,"vehicle_hub":null
        });
        assert_eq!(check(r.clone()).unwrap(), 6);
        r["hardware_identity"]["receiver_sn"] = json!("different");
        assert!(check(r.clone()).is_err());
        r["hardware_identity"]["receiver_sn"] = json!("fixture-only");
        r["hardware_identity"]["firmware_version"] = json!("x".repeat(32));
        assert!(check(r).is_err());
    }
    #[test]
    fn classified_observation_passes_local_arithmetic_only() {
        assert!(check(fixture()).is_ok());
    }
    #[test]
    fn incorrect_values_fail() {
        for (key, value) in [
            ("step_count", json!(61)),
            ("walking_steps", json!(51)),
            ("running_time_ms", json!(21000)),
            ("distance_meters", json!(42.1)),
            ("minutes", json!(2)),
            ("time_zone", json!("+10:00")),
            ("game_end_time", json!("1970-01-01 00:01:02")),
            ("receiver_serial", Value::Null),
            ("running_steps", Value::Null),
        ] {
            let mut r = fixture();
            r[key] = value;
            assert!(check(r).is_err(), "{key}");
        }
    }
    #[test]
    fn unknown_gait_never_becomes_walking() {
        let mut r = fixture();
        r["walking_steps"] = json!(49);
        r["unclassified_steps"] = json!(1);
        assert_eq!(
            check(r).unwrap_err(),
            "Walking/running classification is incomplete"
        );
        let mut r = fixture();
        r["walking_steps"] = Value::Null;
        r["running_steps"] = Value::Null;
        r["walking_time_ms"] = Value::Null;
        r["running_time_ms"] = Value::Null;
        r["unclassified_steps"] = json!(60);
        r["unclassified_active_ms"] = json!(50000);
        assert_eq!(
            check(r).unwrap_err(),
            "Walking/running classification is incomplete"
        );
    }
}
