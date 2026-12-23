pub(crate) const HID_PAYLOAD_BYTES: usize = 32;
pub(crate) const HID_REPORT_BYTES: usize = HID_PAYLOAD_BYTES + 1; // Leading HID report ID.

const REPORT_MAGIC: [u8; 3] = [0x1f, 0x55, 0xaa];
const REPORT_KIND_OFFSET: usize = 5;
const CHANNEL_OFFSET: usize = 6;
const MIN_REPORT_BYTES: usize = 8;
const STATUS_REPORT: u8 = 0x32;
const MOTION_REPORT: u8 = 0x30;
const STATUS_REPORT_BYTES: usize = 12;
const STATUS_ROLE_OFFSET: usize = 7;
const STATUS_BATTERY_OFFSET: usize = 10;
const STATUS_CHARGE_OFFSET: usize = 8;
const STATUS_FIRMWARE_OFFSET: usize = 11;
const DIRECTION_REPORT_BYTES: usize = 15;
const QUATERNION_OFFSET: usize = 7;
const QUATERNION_SCALE: f64 = 16384.0; // Signed Q14 components.
const RECENTER_FLAGS_OFFSET: usize = 25;
const RECENTER_BUTTON_MASK: u8 = 0x80;
const SHOE_REPORT_BYTES: usize = 25;
const SHOE_POSITION_MODE_OFFSET: usize = 7;
const SHOE_POSITION_MODE: u8 = 1;
const SHOE_IDLE_OFFSET: usize = 9;
const SHOE_IDLE_MARKER: [u8; 2] = [0x4e, 0x20];
const SHOE_X_OFFSET: usize = 21;
const SHOE_Y_OFFSET: usize = 23;
// Optical packet fields independently verified in the C2-family driver.
const SHOE_QUALITY_OFFSET: usize = 26;
const LEGACY_RECEIVER_PID: u16 = 0x3f12;
pub const OPTICAL_MIN_QUALITY: u8 = 25;
pub const OPTICAL_IDLE_METADATA: i16 = 0x4e20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Direction,
    Left,
    Right,
}

impl Role {
    fn from_id(id: u8) -> Option<Self> {
        match id {
            1 => Some(Self::Direction),
            2 => Some(Self::Left),
            3 => Some(Self::Right),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Direction => 0,
            Self::Left => 1,
            Self::Right => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpticalReading {
    pub displacement: (i16, i16),
    pub metadata: i16,
    pub quality: u8,
}

impl OpticalReading {
    fn admitted(self) -> bool {
        self.quality >= OPTICAL_MIN_QUALITY && self.metadata != OPTICAL_IDLE_METADATA
    }
}

/// C2 receivers gate optical admission on quality and idle metadata. Other
/// receiver families keep their pre-existing admission behaviour.
pub fn optical_admitted(optical: Option<OpticalReading>, quality_supported: bool) -> bool {
    !quality_supported || optical.is_some_and(OpticalReading::admitted)
}

#[derive(Debug, PartialEq)]
pub enum Frame {
    Body {
        quat: [f64; 4],
        recenter: bool,
    },
    Foot {
        role: Role,
        pos: Option<(i16, i16)>,
        idle: bool,
        optical: Option<OpticalReading>,
    },
    Status {
        role: Role,
        battery: Option<u8>,
        firmware: u8,
        charging: bool,
        changed: bool,
    },
    Other,
}

pub struct Decoder {
    slots: [Option<Role>; 3],
    direction_button: Option<bool>,
}

#[cfg(test)]
impl Default for Decoder {
    fn default() -> Self {
        Self::for_receiver(LEGACY_RECEIVER_PID).unwrap()
    }
}

impl Decoder {
    pub(crate) fn supports_receiver(pid: u16) -> bool {
        matches!(pid, 0x2f37 | 0x3f37 | LEGACY_RECEIVER_PID)
    }

    pub fn for_receiver(pid: u16) -> Option<Self> {
        if !Self::supports_receiver(pid) {
            return None;
        }
        Some(Self {
            slots: [None; 3],
            direction_button: None,
        })
    }

    pub fn parse(&mut self, bytes: &[u8]) -> Option<Frame> {
        let header_offset = bytes
            .windows(REPORT_MAGIC.len())
            .position(|w| w == REPORT_MAGIC)?;
        let report = &bytes[header_offset..];

        if report.len() < MIN_REPORT_BYTES {
            return None;
        }

        let channel = report[CHANNEL_OFFSET] as usize;

        if channel >= self.slots.len() {
            return Some(Frame::Other);
        }
        match report[REPORT_KIND_OFFSET] {
            STATUS_REPORT if report.len() >= STATUS_REPORT_BYTES => {
                self.parse_status(channel, report)
            }
            MOTION_REPORT => self.parse_motion(channel, report),
            _ => Some(Frame::Other),
        }
    }

    fn parse_status(&mut self, channel: usize, report: &[u8]) -> Option<Frame> {
        let Some(role) = Role::from_id(report[STATUS_ROLE_OFFSET]) else {
            return Some(Frame::Other);
        };

        let changed = self.slots[channel] != Some(role);

        if changed && (role == Role::Direction || self.slots[channel] == Some(Role::Direction)) {
            self.direction_button = None;
        }
        // Never retain duplicate assignments to the same physical sensor.
        for (i, previous) in self.slots.iter_mut().enumerate() {
            if i != channel && *previous == Some(role) {
                *previous = None;
            }
        }

        self.slots[channel] = Some(role);

        Some(Frame::Status {
            role,
            battery: (report[STATUS_BATTERY_OFFSET] <= 100)
                .then_some(report[STATUS_BATTERY_OFFSET]),
            firmware: report[STATUS_FIRMWARE_OFFSET],
            charging: report[STATUS_CHARGE_OFFSET] & 1 != 0,
            changed,
        })
    }

    fn parse_motion(&mut self, channel: usize, report: &[u8]) -> Option<Frame> {
        match self.slots[channel] {
            Some(Role::Direction) if report.len() >= DIRECTION_REPORT_BYTES => {
                let quat = std::array::from_fn(|i| {
                    let offset = QUATERNION_OFFSET + i * 2;
                    i16::from_le_bytes([report[offset], report[offset + 1]]) as f64
                        / QUATERNION_SCALE
                });
                // C2 2F37 capture: byte 25 bit 7 is high for ~200ms per
                // physical calibration press. Only a valid direction report
                // can trigger it, once per observed low-to-high edge.
                let recenter = if valid_quaternion(quat) {
                    report.get(RECENTER_FLAGS_OFFSET).is_some_and(|flags| {
                        let down = flags & RECENTER_BUTTON_MASK != 0;
                        let previous = self.direction_button.replace(down);

                        down && previous == Some(false)
                    })
                } else {
                    false
                };

                Some(Frame::Body { quat, recenter })
            }
            Some(role @ (Role::Left | Role::Right)) if report.len() >= SHOE_REPORT_BYTES => {
                let pos = (report[SHOE_POSITION_MODE_OFFSET] == SHOE_POSITION_MODE).then(|| {
                    (
                        i16::from_le_bytes([report[SHOE_X_OFFSET], report[SHOE_X_OFFSET + 1]]),
                        i16::from_le_bytes([report[SHOE_Y_OFFSET], report[SHOE_Y_OFFSET + 1]]),
                    )
                });

                Some(Frame::Foot {
                    role,
                    pos,
                    idle: report[SHOE_IDLE_OFFSET..SHOE_IDLE_OFFSET + SHOE_IDLE_MARKER.len()]
                        == SHOE_IDLE_MARKER,
                    optical: report
                        .get(SHOE_QUALITY_OFFSET)
                        .map(|quality| OpticalReading {
                            displacement: (
                                i16::from_le_bytes([
                                    report[SHOE_X_OFFSET],
                                    report[SHOE_X_OFFSET + 1],
                                ]),
                                i16::from_le_bytes([
                                    report[SHOE_Y_OFFSET],
                                    report[SHOE_Y_OFFSET + 1],
                                ]),
                            ),
                            metadata: i16::from_le_bytes([
                                report[SHOE_IDLE_OFFSET],
                                report[SHOE_IDLE_OFFSET + 1],
                            ]),
                            quality: *quality,
                        }),
                })
            }
            _ => Some(Frame::Other),
        }
    }
}

pub fn valid_quaternion(q: [f64; 4]) -> bool {
    (0.81..=1.21).contains(&q.iter().map(|v| v * v).sum::<f64>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
            .collect()
    }
    // Exact samples captured from the user's 2F37 receiver on 2026-12-08.
    const LEFT_STATUS: &str = "1f55aa000032000200f71a05ffffffffffffff00000000000800000000000000";
    const RIGHT_STATUS: &str = "1f55aa000032010300006205ffffffffffffff00000000002400000000000000";
    const BODY_STATUS: &str = "1f55aa0000320201007e570426000000000000ffffff00000000000000000000";
    const LEFT: &str = "1f55aa0000300001004e20f71a05ffffffffffffff0000000000070000000000";
    const RIGHT: &str = "1f55aa0000300101000745006205ffffffffffffff0000000000240000000000";
    const BODY: &str = "1f55aa0000300204dcab1af7e64126000000000000ffffff0000000000000000";
    #[test]
    fn actual_physical_recenter_edge_is_once_per_press() {
        let mut decoder = Decoder::default();
        let status = hex("1f55aa00003200010066510426000000000000ffffff00000000000000000000");
        let released = hex("1f55aa00003000aadb481a91e79326000000000000ffffff0000000000000000");
        let pressed = hex("1f55aa00003000aadb4a1a90e79126000000000000ffffff0080000000000000");
        let edge = |f| matches!(f, Some(Frame::Body { recenter: true, .. }));
        decoder.parse(&status);

        assert!(!edge(decoder.parse(&pressed))); // attached mid-pulse; no known edge
        assert!(!edge(decoder.parse(&released)));

        let mut invalid = pressed.clone();
        invalid[7..15].fill(0);

        assert!(!edge(decoder.parse(&invalid)));
        assert!(edge(decoder.parse(&pressed)));

        for _ in 0..20 {
            assert!(!edge(decoder.parse(&pressed)));
        }

        decoder.parse(&status); // periodic status must not rearm a held button

        assert!(!edge(decoder.parse(&pressed)));
        assert!(!edge(decoder.parse(&released)));
        assert!(edge(decoder.parse(&pressed)));

        // A shoe's byte 25 must not be interpreted as a direction button.
        decoder.parse(&hex(
            "1f55aa000032010200501305ffffffffffffff00000000003800000000000000",
        ));
        let mut shoe = pressed.clone();
        shoe[6] = 1;
        shoe[7] = 1;

        assert!(!edge(decoder.parse(&shoe)));
    }

    #[test]
    fn real_reassigned_channels_decode_by_identity() {
        let mut decoder = Decoder::default();

        assert_eq!(decoder.parse(&hex(BODY)), Some(Frame::Other));

        for (s, role, battery, firmware) in [
            (LEFT_STATUS, Role::Left, 26, 5),
            (RIGHT_STATUS, Role::Right, 98, 5),
            (BODY_STATUS, Role::Direction, 87, 4),
        ] {
            assert_eq!(
                decoder.parse(&hex(s)),
                Some(Frame::Status {
                    role,
                    battery: Some(battery),
                    firmware,
                    charging: false,
                    changed: true
                })
            );
            assert_eq!(
                decoder.parse(&hex(s)),
                Some(Frame::Status {
                    role,
                    battery: Some(battery),
                    firmware,
                    charging: false,
                    changed: false
                })
            );
        }

        assert_eq!(
            decoder.parse(&hex(LEFT)),
            Some(Frame::Foot {
                role: Role::Left,
                pos: Some((0, 0)),
                idle: true,
                optical: Some(OpticalReading {
                    displacement: (0, 0),
                    metadata: 0x204e,
                    quality: 7
                }),
            })
        );
        assert_eq!(
            decoder.parse(&hex(RIGHT)),
            Some(Frame::Foot {
                role: Role::Right,
                pos: Some((0, 0)),
                idle: false,
                optical: Some(OpticalReading {
                    displacement: (0, 0),
                    metadata: 0x4507,
                    quality: 36
                }),
            })
        );

        let Some(Frame::Body { quat: q, .. }) = decoder.parse(&hex(BODY)) else {
            panic!("direction packet not decoded")
        };

        assert!(valid_quaternion(q));
    }

    #[test]
    fn ordinary_mapping_and_reassignment_are_not_hardcoded() {
        let mut decoder = Decoder::default();

        // Reassign a sensor from its ordinary slot and invalidate the old assignment.
        for (slot, id) in [(0, 1), (1, 2), (2, 3)] {
            let mut report = hex(BODY_STATUS);
            report[6] = slot;
            report[7] = id;
            decoder.parse(&report);
        }

        let mut report = hex(BODY);
        report[6] = 0;

        assert!(
            matches!(decoder.parse(&report),Some(Frame::Body { quat: q, .. }) if valid_quaternion(q))
        );

        decoder.parse(&hex(BODY_STATUS));

        assert_eq!(decoder.parse(&report), Some(Frame::Other));
        assert!(
            matches!(decoder.parse(&hex(BODY)),Some(Frame::Body { quat: q, .. }) if valid_quaternion(q))
        );

        decoder.parse(&hex(LEFT_STATUS));
        decoder.parse(&hex(RIGHT_STATUS));

        assert!(matches!(
            decoder.parse(&hex(LEFT)),
            Some(Frame::Foot {
                role: Role::Left,
                ..
            })
        ));
        assert!(matches!(
            decoder.parse(&hex(RIGHT)),
            Some(Frame::Foot {
                role: Role::Right,
                ..
            })
        ));
    }

    #[test]
    fn invalid_battery_and_invalid_shoe_mode_are_not_valid_measurements() {
        let mut decoder = Decoder::default();
        let mut report = hex(RIGHT_STATUS);
        report[10] = 255;

        assert!(matches!(
            decoder.parse(&report),
            Some(Frame::Status { battery: None, .. })
        ));

        let mut report = hex(RIGHT);
        report[7] = 0x34;

        assert!(matches!(
            decoder.parse(&report),
            Some(Frame::Foot { pos: None, .. })
        ));
    }

    #[test]
    fn invalid_quaternions_are_rejected() {
        assert!(!valid_quaternion([0.; 4]));
        assert!(!valid_quaternion([f64::NAN, 0., 0., 0.]));
    }
}

#[cfg(test)]
mod property_tests {
    use super::*;
    use proptest::prelude::*;

    fn assigned_decoder(channel: u8, role_id: u8) -> Decoder {
        let mut decoder = Decoder::default();
        let mut status = vec![0u8; STATUS_REPORT_BYTES];
        status[..REPORT_MAGIC.len()].copy_from_slice(&REPORT_MAGIC);
        status[REPORT_KIND_OFFSET] = STATUS_REPORT;
        status[CHANNEL_OFFSET] = channel;
        status[STATUS_ROLE_OFFSET] = role_id;
        status[STATUS_BATTERY_OFFSET] = 50;
        let _ = decoder.parse(&status);
        decoder
    }

    fn motion_bytes(prefix: &[u8], channel: u8, payload: &[u8]) -> Vec<u8> {
        let mut report = prefix.to_vec();
        report.extend_from_slice(&REPORT_MAGIC);
        report.extend_from_slice(&[0x00, 0x00]);
        report.push(MOTION_REPORT);
        report.push(channel);
        report.extend_from_slice(payload);
        report
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn quaternion_validity_matches_norm_bounds(
            q in prop::array::uniform4(prop_oneof![any::<f64>(), Just(f64::NAN), Just(f64::INFINITY)])
        ) {
            let sum: f64 = q.iter().map(|v| v * v).sum();
            prop_assert_eq!(valid_quaternion(q), (0.81..=1.21).contains(&sum));
            if !sum.is_finite() {
                prop_assert!(!valid_quaternion(q));
            }
        }

        #[test]
        fn arbitrary_reports_never_panic_and_stay_bounded(
            chunks in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..96), 0..8)
        ) {
            let mut decoder = Decoder::default();
            for chunk in chunks {
                let Some(frame) = decoder.parse(&chunk) else { continue };
                match frame {
                    Frame::Body { quat, .. } => {
                        prop_assert!(quat.iter().all(|v| v.is_finite() && v.abs() <= 2.0));
                    }
                    Frame::Foot { role, pos, optical, .. } => {
                        prop_assert!(matches!(role, Role::Left | Role::Right));
                        if let (Some((x, y)), Some(reading)) = (pos, optical) {
                            prop_assert_eq!(reading.displacement, (x, y));
                        }
                    }
                    Frame::Status { battery, firmware, .. } => {
                        prop_assert!(battery.is_none_or(|value| value <= 100));
                        let _ = firmware;
                    }
                    Frame::Other => {}
                }
            }
        }

        #[test]
        fn shoe_reports_follow_packet_layout(
            channel in 0u8..3,
            role_id in 2u8..4,
            prefix in prop::collection::vec(0u8..0x1f, 0..8),
            payload in prop::collection::vec(any::<u8>(), 0..32),
        ) {
            let mut decoder = assigned_decoder(channel, role_id);
            let report = motion_bytes(&prefix, channel, &payload);
            let packet = &report[prefix.len()..];
            let frame = decoder.parse(&report);
            // Packet layout from docs/PLUSE-PROTOCOL.md: 8-byte minimum report,
            // shoe position at 21/23, idle marker at 9-10, quality at 26.
            if packet.len() < 8 {
                prop_assert!(frame.is_none());
                return Ok(());
            }
            let frame = frame.unwrap();
            if packet.len() < 25 {
                prop_assert_eq!(frame, Frame::Other);
                return Ok(());
            }
            let Frame::Foot { role, pos, idle, optical } = frame else {
                prop_assert!(false, "expected foot frame");
                return Ok(());
            };
            let expected_role = if role_id == 2 { Role::Left } else { Role::Right };
            prop_assert_eq!(role, expected_role);
            let raw_displacement = (
                i16::from_le_bytes([packet[21], packet[22]]),
                i16::from_le_bytes([packet[23], packet[24]]),
            );
            let expected_pos = (packet[7] == 1).then_some(raw_displacement);
            prop_assert_eq!(pos, expected_pos);
            prop_assert_eq!(idle, packet[9..11] == [0x4e, 0x20]);
            let expected_optical = packet.get(26).map(|quality| OpticalReading {
                displacement: raw_displacement,
                metadata: i16::from_le_bytes([packet[9], packet[10]]),
                quality: *quality,
            });
            prop_assert_eq!(optical, expected_optical);
        }

        #[test]
        fn direction_reports_decode_quaternion_or_stay_other(
            channel in 0u8..3,
            prefix in prop::collection::vec(0u8..0x1f, 0..8),
            payload in prop::collection::vec(any::<u8>(), 0..32),
        ) {
            let mut decoder = assigned_decoder(channel, 1);
            let report = motion_bytes(&prefix, channel, &payload);
            let packet = &report[prefix.len()..];
            let frame = decoder.parse(&report);
            if packet.len() < 8 {
                prop_assert!(frame.is_none());
                return Ok(());
            }
            let frame = frame.unwrap();
            if packet.len() < 15 {
                prop_assert_eq!(frame, Frame::Other);
                return Ok(());
            }
            let Frame::Body { quat, .. } = frame else {
                prop_assert!(false, "expected body frame");
                return Ok(());
            };
            // Direction quaternion: four signed Q14 words starting at byte 7.
            let expected: [f64; 4] = std::array::from_fn(|i| {
                let offset = 7 + i * 2;
                i16::from_le_bytes([packet[offset], packet[offset + 1]]) as f64 / 16384.0
            });
            prop_assert_eq!(quat, expected);
        }
    }
}
