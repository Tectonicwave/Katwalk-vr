//! Host ABI mirrored by cpp-native/include/katwalk_{protocol,session}.h.
use serde::{Deserialize, Serialize};
use std::mem::{align_of, offset_of, size_of};

pub(crate) const ABI_VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeviceIdentity {
    pub struct_size: u32,
    pub abi_version: u32,
    pub receiver_sn: [u8; 64],
    pub left_sensor_sn: [u8; 64],
    pub right_sensor_sn: [u8; 64],
    pub waist_sensor_sn: [u8; 64],
    pub firmware_version: [u8; 32],
    pub usb_vendor: u16,
    pub usb_product: u16,
    pub device_type: u32,
    pub vehicle_hub: u32,
    pub sensor_connection_mask: u32,
    pub known_fields: u32,
}

impl DeviceIdentity {
    // Call only after open_verified_hid checked the opened descriptor.
    pub(crate) fn from_receiver(pid: u16, serial: &str) -> Self {
        let mut result = Self {
            struct_size: size_of::<Self>() as u32,
            abi_version: ABI_VERSION,
            receiver_sn: [0; 64],
            left_sensor_sn: [0; 64],
            right_sensor_sn: [0; 64],
            waist_sensor_sn: [0; 64],
            firmware_version: [0; 32],
            usb_vendor: 0xc4f4,
            usb_product: pid,
            device_type: 0,
            vehicle_hub: 0,
            sensor_connection_mask: 0,
            known_fields: 0,
        };
        if !serial.is_empty() && serial.len() < result.receiver_sn.len() && !serial.contains('\0') {
            result.receiver_sn[..serial.len()].copy_from_slice(serial.as_bytes());
            result.known_fields |= 1;
        }
        result
    }

    pub(crate) fn receiver_serial(&self) -> Option<&str> {
        serial_text(&self.receiver_sn, self.known_fields & 1 != 0)
    }

    // Freeze only the stable, observed identity. The live connection mask
    // changes with each report and is not a persistent hardware descriptor.
    pub(crate) fn snapshot(&self) -> Result<HardwareIdentity, String> {
        if self.struct_size as usize != size_of::<Self>()
            || self.abi_version != ABI_VERSION
            || self.known_fields & !255 != 0
        {
            return Err("Invalid hardware identity ABI".into());
        }
        fn text(bytes: &[u8], known: bool) -> Result<Option<String>, String> {
            if !known {
                return Ok(None);
            }
            let value = serial_text(bytes, true).ok_or("Malformed known hardware descriptor")?;
            if value.chars().any(char::is_control) {
                return Err("Malformed known hardware descriptor".into());
            }
            Ok(Some(value.to_owned()))
        }
        let result = HardwareIdentity {
            abi_version: self.abi_version,
            usb_vendor: self.usb_vendor,
            usb_product: self.usb_product,
            receiver_sn: text(&self.receiver_sn, self.known_fields & 1 != 0)?,
            left_sensor_sn: text(&self.left_sensor_sn, self.known_fields & 8 != 0)?,
            right_sensor_sn: text(&self.right_sensor_sn, self.known_fields & 16 != 0)?,
            waist_sensor_sn: text(&self.waist_sensor_sn, self.known_fields & 32 != 0)?,
            firmware_version: text(&self.firmware_version, self.known_fields & 4 != 0)?,
            device_type: (self.known_fields & 64 != 0).then_some(self.device_type),
            vehicle_hub: (self.known_fields & 128 != 0).then_some(self.vehicle_hub),
        };
        result.validate()?;
        Ok(result)
    }

    pub(crate) fn connections(&mut self, mask: u32) {
        self.sensor_connection_mask = mask & 7;
        self.known_fields |= 2;
    }
}

fn serial_text(bytes: &[u8], known: bool) -> Option<&str> {
    if !known {
        return None;
    }
    let end = bytes.iter().position(|&b| b == 0)?;
    std::str::from_utf8(&bytes[..end])
        .ok()
        .filter(|s| !s.is_empty())
}

/// Immutable per-receiver snapshot, serialized with completed observations.
/// A missing field is explicitly null, never a guessed device property.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HardwareIdentity {
    pub(crate) abi_version: u32,
    pub(crate) usb_vendor: u16,
    pub(crate) usb_product: u16,
    pub(crate) receiver_sn: Option<String>,
    pub(crate) left_sensor_sn: Option<String>,
    pub(crate) right_sensor_sn: Option<String>,
    pub(crate) waist_sensor_sn: Option<String>,
    pub(crate) firmware_version: Option<String>,
    pub(crate) device_type: Option<u32>,
    pub(crate) vehicle_hub: Option<u32>,
}
impl HardwareIdentity {
    pub(crate) fn receiver_serial(&self) -> Option<&str> {
        self.receiver_sn.as_deref()
    }
    pub(crate) fn validate(&self) -> Result<(), String> {
        fn valid(value: &Option<String>, size: usize) -> bool {
            value
                .as_ref()
                .is_none_or(|s| !s.is_empty() && s.len() < size && !s.chars().any(char::is_control))
        }
        if self.abi_version != ABI_VERSION
            || self.usb_vendor != 0xc4f4
            || !matches!(self.usb_product, 0x2f37 | 0x3f37 | 0x3f12)
            || !valid(&self.receiver_sn, 64)
            || !valid(&self.left_sensor_sn, 64)
            || !valid(&self.right_sensor_sn, 64)
            || !valid(&self.waist_sensor_sn, 64)
            || !valid(&self.firmware_version, 32)
        {
            return Err("Invalid hardware identity snapshot".into());
        }
        Ok(())
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct TelemetryFrame {
    pub struct_size: u32,
    pub abi_version: u32,
    pub monotonic_ns: u64,
    pub left_step_delta: u32,
    pub right_step_delta: u32,
    pub gait_state: u32,
    pub heading_degrees: f32,
    pub ground_contact_flags: u32,
    pub known_fields: u32,
}

const _: () = {
    assert!(size_of::<DeviceIdentity>() == 316);
    assert!(align_of::<DeviceIdentity>() == 4);
    assert!(offset_of!(DeviceIdentity, usb_vendor) == 296);
    assert!(offset_of!(DeviceIdentity, known_fields) == 312);
    assert!(size_of::<TelemetryFrame>() == 40);
    assert!(align_of::<TelemetryFrame>() == 8);
    assert!(offset_of!(TelemetryFrame, monotonic_ns) == 8);
    assert!(offset_of!(TelemetryFrame, known_fields) == 36);
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_preserves_reported_fields_and_unknowns() {
        let mut id = DeviceIdentity::from_receiver(0x2f37, "fixture-only");
        id.left_sensor_sn[..4].copy_from_slice(b"left");
        id.right_sensor_sn[..5].copy_from_slice(b"right");
        id.waist_sensor_sn[..5].copy_from_slice(b"waist");
        id.firmware_version[..3].copy_from_slice(b"1.2");
        id.device_type = 4;
        id.vehicle_hub = 1;
        let unknown = id.snapshot().unwrap();
        assert!(unknown.left_sensor_sn.is_none());
        assert!(unknown.device_type.is_none());
        assert!(unknown.vehicle_hub.is_none());
        id.known_fields |= 4 | 8 | 16 | 32 | 64 | 128;
        let known = id.snapshot().unwrap();
        assert_eq!(known.left_sensor_sn.as_deref(), Some("left"));
        assert_eq!(known.right_sensor_sn.as_deref(), Some("right"));
        assert_eq!(known.waist_sensor_sn.as_deref(), Some("waist"));
        assert_eq!(known.firmware_version.as_deref(), Some("1.2"));
        assert_eq!(known.device_type, Some(4));
        assert_eq!(known.vehicle_hub, Some(1));
        let raw = serde_json::to_vec(&known).unwrap();
        assert_eq!(
            serde_json::from_slice::<HardwareIdentity>(&raw).unwrap(),
            known
        );
        id.connections(7);
        assert_eq!(id.snapshot().unwrap(), known);
        id.left_sensor_sn = [b'x'; 64];
        assert!(id.snapshot().is_err());
    }

    #[test]
    fn serial_requires_complete_nul_terminated_utf8() {
        let id = DeviceIdentity::from_receiver(0x2f37, "fixture-only");
        assert_eq!(id.receiver_serial(), Some("fixture-only"));
        assert_eq!(
            id.snapshot().unwrap().receiver_serial(),
            Some("fixture-only")
        );
        assert_eq!(id.receiver_sn[12], 0);
        for invalid in ["".to_owned(), "a".repeat(64), "a\0b".to_owned()] {
            let id = DeviceIdentity::from_receiver(0x2f37, &invalid);
            assert!(id.receiver_serial().is_none());
            assert_eq!(id.receiver_sn, [0; 64]);
        }
    }
}
