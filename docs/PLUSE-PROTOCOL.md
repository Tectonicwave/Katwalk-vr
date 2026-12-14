# C2 / plusE receiver protocol notes

This document describes supported KAT VR receiver reports, not the full vendor protocol. The main evidence is the captured 2F37 fixture data in [sensors.rs](../native-ui/src/sensors.rs), plus the named commands and guards in [vibration_protocol.hpp](../cpp-native/include/vibration_protocol.hpp). Unknown fields, firmware variants and command responses must remain unknown until independently verified.

## HID framing

Output uses a 33-byte Linux hidraw report: a zero report ID, then up to 32 payload bytes padded with zeros. A short HID write fails; sending just the remainder would be a malformed second report. Payload offsets below are relative to the sync bytes, not the report-ID byte.

The Rust decoder finds 1f 55 aa and then checks the available length for each decoded type. The C++ vibration diagnostic's is_stream_report is stricter: exactly 32 bytes, sync at offset 0, bytes 3–4 zero, type 30 or 32 and channel 0–2. Do not use these different admission rules interchangeably.

| Payload offset (decimal) | Meaning |
| --- | --- |
| 0–2 | Sync 1f 55 aa |
| 3–4 | Zero in captured receiver frames; required by diagnostic stream check |
| 5 | Kind: 30 hex motion, 32 hex status |
| 6 | Channel 0–2; dynamic assignment |
| 7 (status) | Role ID: 1 direction, 2 left, 3 right |
| 8 (status) | Low bit decoded as charging flag; independent physical charging verification is absent |
| 10 (status) | Battery byte accepted as a percentage only when <= 100 |
| 11 (status) | Firmware byte |
| 7–14 (direction motion) | Four signed little-endian Q14 quaternion components, divided by 16384 |
| 25 (direction motion) | Bit 7 physical recenter signal in captured 2F37 reports |
| 7 (shoe motion) | Position mode 1 admits position fields |
| 9–10 (shoe motion) | 4e 20 idle marker; also decoded as signed little-endian optical metadata |
| 21–24 (shoe motion) | Signed little-endian x and y (two bytes each) |
| 26 (shoe motion) | Optical quality when byte is present |

The Rust decoder requires at least 8 bytes after sync, 12 for status, 15 for direction and 25 for shoe motion. It learns role mapping from status and clears duplicate mappings. Motion on an unidentified channel is ignored. Quaternion validity is squared norm 0.81–1.21. Recenter requires a valid direction sample and an observed low-to-high edge; starting mid-press does not create an edge. The packet flag is not a measured harness height.

## Output commands

Each suffix below follows payload prefix 1f 55 aa 00 00. Unspecified tail bytes are zero. The current implementations use the following values:

| Operation | Hex suffix |
| --- | --- |
| Initialize, in order | 31, then 05, then 21, then 31 (four separate reports) |
| Poll | 30 |
| Stop stream | 31 |
| Sleep (Rust runtime) | a0 |
| Sleep (C++ vibration diagnostic) | a0 00 02 00 00 |
| Vibration level 1 | a1 00 02 00 a6 |
| Vibration level 5 | a1 00 02 03 41 |
| Vibration motor off | a1 00 02 00 00 |

The Rust [walking haptics](../native-ui/src/haptics.rs) uses A1 followed by 00 02 and a big-endian intensity of 0, 166, 333, 500, 666 or 833 for levels 0–5. Source comments identify levels 1, 3 and 5 as captured and levels 2/4 as interpolated; these values are not verified physical force measurements. Runtime support is restricted to 2F37 and 3F12. The pulse duration is 250 ms; fresh samples and contact history gate activation. Invalid settings disable activation; a write fault suppresses further pulses and an outstanding off command is retried while the descriptor remains usable.

The standalone diagnostic `katwalk-tools vibration-test` defaults to dry-run and accepts `--level 1|5`, `--duration-ms 100-500`, `--enable-state preserve`, and `--live`. Live execution requires exclusive receiver ownership and typing TEST. The old --enable toggle is rejected: there is no authoritative readback or absolute enable/disable command established for that toggle. Preserve mode sends no toggle. The pulse helper attempts motor-off after activation or wait failure and reports failure if the off write also fails. Sending an off report is not a guarantee that the physical motor stopped.

## Evidence boundaries

Source tests include real report fixtures (see the dated fixture comments in sensors.rs), synthetic edge cases and offline command-encoding checks. The C++ [sensor decoder](../cpp-native/src/sensor_decoder.cpp) is an alternative implementation; its exact admission policies should be checked before changing either runtime. This reference describes source fixtures and implementation, not an independent review of raw USBPcap traces, physical force measurements or vendor firmware specifications. Do not invent interpretations for unused bytes.
