# Native receiver protocol

This document describes the native decoder's accepted input and the command
format implemented by the controller. It is not a complete specification of all
KAT Walk models or a guide to sending commands manually.

## Evidence and scope

The current Rust decoder contains report fixtures identified in its source as
captures from a 2F37 receiver on 2026-12-08. The example values below were
decoded directly from those fixtures during the provenance review. The original
capture file was not located in the current repository, so the capture's source
and date are recorded as reported by the fixture comments, not independently
authenticated here.

Historical protocol research supplied with the inherited project covers other
receiver variants, accessory reports and output commands. That research remains
available in the original Git history and is identified in
[source provenance](source-provenance.md). Rewriting this document does not
establish independent discovery of every protocol field.

## Receiver input contract

Offsets below are zero-based from the first synchronization byte, not from an
optional HID report identifier. The receiver fixtures contain 32 bytes.

| Offset | Native decoder interpretation |
| --- | --- |
| 0–2 | Synchronization bytes `1f 55 aa` |
| 5 | Report kind: `0x32` identifies a sensor; `0x30` supplies motion |
| 6 | Receiver channel, currently 0–2 |
| 7 | Sensor role in a status report; payload in a motion report |
| 10–11 | Status battery percentage and firmware value |

The Rust and C++ decoders locate the synchronization marker and check the
minimum required length for each report type. The separate vibration tool uses
a stricter full-frame stream check before allowing a live test.

### Channel identity

Status reports assign roles to channels: 1 = direction, 2 = left shoe,
3 = right shoe. Motion is not used before its channel has been identified.
Reassignment replaces the old role mapping and prevents duplicate sensor
assignments. The channel number must not be interpreted as a permanent role.

The six fixtures in `native-ui/src/sensors.rs` establish these examples:

| Fixture | Channel | Identified role | Battery field | Firmware field |
| --- | --- | --- | --- | --- |
| `LEFT_STATUS` | 0 | 2 | 26 | 5 |
| `RIGHT_STATUS` | 1 | 3 | 98 | 5 |
| `BODY_STATUS` | 2 | 1 | 87 | 4 |

These values are report contents, not current battery measurements. A value
above 100 is not accepted as a valid percentage.

### Motion and calibration

Once a direction channel is identified, four signed little-endian 16-bit
values at offsets 7–14 are divided by 16384. The native validity check accepts
quaternions with squared norm in the interval 0.81–1.21. The `BODY` fixture
decodes to approximately `(-0.56226, 0.41669, -0.39117, 0.59772)` with squared
norm 1.000043.

The physical recenter fixtures contain `0x00` and `0x80` at offset 25. The
decoder treats bit 7 as the button state on valid direction reports. It requires
an observed low-to-high transition rather than treating an already-held button
as a new press. Changes to direction-channel identity clear that edge state.

On a shoe channel the native decoder accepts position data only when offset 7
equals 1. Signed little-endian coordinates begin at offsets 21 and 23. Both
stored shoe fixtures decode to `(0, 0)`; the left fixture has the idle marker
`4e 20` at offsets 9–10, and the right fixture does not. These examples do not
by themselves establish a physical distance scale, motion sign convention or
all possible shoe modes. Use the native calibration workflow for movement
estimation rather than assuming sensor counts are metres per second.

## Host output contract

The desktop runtime and native tools encode a HID output report as a leading
zero report ID followed by a zero-padded 32-byte payload. The desktop runtime
checks that each write completes the whole report; short or failed writes are
errors. Shutdown attempts both sleep and stop reports and reports incomplete
shutdown if either write fails.

Current initialization, polling, sleep, stop and vibration command definitions
are maintained in `native-ui/src/runtime.rs`, `native-ui/src/haptics.rs` and
`cpp-native/include/vibration_protocol.hpp`. The C++ vibration tool permits
only its documented pulse levels and requires explicit confirmation, device
identity and ownership checks for live use. It does not send the uncertain
enable-toggle command. These output definitions have historical research
dependencies; the six input fixtures above do not independently verify them.

## Accessory reports and outstanding validation

The native C++ decoder also handles receiver information, seat and armband
reports. Their field interpretations and the approximate seat battery formula
require separate provenance review. No accessory capture was verified in this
review. Unknown frame types and malformed reports must not produce movement.

Further independent evidence is needed for command timing and shutdown,
accessory fields, different receiver revisions, motion scaling and unresolved
report fields. Retain existing safety behavior and do not infer compatibility
from a common USB vendor ID alone.

## Validation locations

- `native-ui/src/sensors.rs`: stored receiver samples, channel assignment and
  recenter regression tests.
- `native-ui/src/runtime/receiver_io_safety_tests.rs`: output report and error
  propagation tests.
- `cpp-native/src/sensor_decoder.cpp`: native C++ decoder.
- `cpp-native/src/tools.cpp`: offline command, stream and shutdown checks.

The capture fixtures were decoded for this document; no receiver was opened
and no new hardware observations were made during the review.
