# Hardware and device lifecycle

The controller finds KAT VR USB HID devices in `/sys/class/hidraw` and opens the matching `/dev/hidraw` nodes. The vendor ID is c4f4. Product IDs and names identify interfaces, not guaranteed compatibility for every firmware or treadmill revision.

| ID | Meaning / evidence in source |
| --- | --- |
| c4f4:2f37 | C2-family receiver; exact captured status and motion samples in Rust decoder tests |
| c4f4:3f12 | Receiver fallback product ID; also a recognised walking-haptics receiver |
| c4f4:bf12 | Optional position/seat interface fallback |
| c4f4:bf13 | Armband discovery fallback; discovery alone does not establish supported telemetry |
| c4f4:3f37 | Included by the Rust fitness observer's support check; not evidence of tested hardware |
| c4f4:3f58 | Core 3: not supported yet; a labeled capture is needed |

Sources: [runtime.rs](../native-ui/src/runtime.rs), [sensors.rs](../native-ui/src/sensors.rs), [haptics.rs](../native-ui/src/haptics.rs), [katwalk_protocol.h](../cpp-native/include/katwalk_protocol.h). The host identity struct has explicit known-field bits. Unknown serial, connection, firmware and device-type fields must not be presented as measured values.

## Access and selection

Install the [udev rule](../udev/70-katvr.rules) following the [root README](../README.md) if device permissions are missing. It matches vendor c4f4 on hidraw and USB nodes, sets mode 0660 and grants logged-in users uaccess. The optional [uinput rule](../udev/71-katvr-uinput.rules) is for conventional gamepad output only. Run the application as the normal desktop user. For read-only discovery, lsusb and ls -l /dev/hidraw* can help establish whether USB enumeration and permissions are present.

The desktop scans HID_ID, HID_NAME and HID_UNIQ in sysfs. An unpinned role is resolved by a matching name (receiver, position, armband), then its fallback PID. A role entry in device.json can pin its serial; an empty serial means unpinned. A nonempty serial must resolve unambiguously; a malformed config or missing pinned device does not silently choose a different device. Open-time identity checks guard against stale/reused hidraw paths. The optional seat must not resolve to the receiver node.

The desktop takes the configuration directory's ui.lock and also checks for older daemon processes; incomplete process visibility prevents receiver access. The standalone daemon and hardware-writing tools additionally require the USB owner audit described in [cpp-native/README.md](../cpp-native/README.md). A lock alone cannot establish absence of unrelated external controllers. Close other hardware owners before starting.

## Runtime states

The Rust controller distinguishes USB access from valid motion:
- Looking for receiver / no receiver: verify USB visibility, access and configuration.
- Cannot verify legacy ownership or another controller running: close other controllers and restore a complete process view; do not bypass the check.
- INIT write failed: movement is neutralized, motion reset and the runtime retries.
- Identifying sensors: the receiver was opened and initialized; role assignments and valid motion reports still need to arrive.
- Streaming: valid live motion is being processed; check individual sensor freshness and output acknowledgement independently.
- Invalid orientation, waiting for signal or receiver disconnected: stale or unusable data must not be treated as fresh motion; runtime clears affected state and reconnects as applicable.
- Stopping receiver: the normal shutdown neutralizes movement, attempts motor-off for supported haptics, sends SLEEP followed by STOP after 100 ms, then waits five seconds. A successful report write is not a measured hardware power state; partial shutdown is reported.

For the existing C2-family receiver path, on connect the Rust runtime sends the INIT sequence with 50 ms spacing, waits 3.5 seconds, and rescans for the optional seat. It polls the receiver every second and writes an all-zero optional seat keepalive every 300 ms; seat failure releases that optional interface. The receiver's three channels are assigned dynamically by status reports. Wake the direction sensor and both shoes; a channel is not permanently left or right. See [protocol notes](PLUSE-PROTOCOL.md).

The C2 sensors connect over BLE at about 11.25 ms (about 88–89 Hz). A slower connection interval of 16.25 ms is about 61.5 Hz and 30 ms is about 33 Hz. If body and at least one active shoe report below 76 Hz continuously for 8 seconds while streaming, the runtime neutralizes motion, suspends haptics, aborts only an in-progress calibration and restarts the receiver stream (INIT then POLL) so the links reconnect at the normal interval. It does not repeat the restart until active channels return to at least 76 Hz for 5 seconds; `receiver_restarts` in the state snapshot counts these restarts. This is a receiver-link recovery, not interpolation or a longer freshness timeout. A fully silent stream (all channels at 0 Hz, e.g. sensors powered off) is **not** treated as degraded: `LowRateRecovery.observe` requires at least two active channels, so the runtime simply waits for signal rather than looping restarts. Immediate stale-sensor safety clearing (phase `Waiting`, neutralised output) still applies whenever the direction gap exceeds the freshness window.

Freshness adapts to measured sensor report intervals (four periods, bounded to 20–250 ms with a 50 ms default). The output refresh setting is not the actual sensor frequency. Battery percentage and runtime estimates are derived from sensor observations; no independently verified charging duration or physical harness-height measurement is established by these sources. The C2 2F37 optical-quality admission threshold is 25; it is not applied indiscriminately to other receiver formats.

## Diagnostics

The native tool exposes configure [--auto], harness-capture [--purpose harness|recenter] [--probe] [--output-dir PATH], sleep [hold_seconds], and vibration-test (see protocol notes). Harness capture opens hidraw read-only and sends no device commands; it is a diagnostic, not evidence of a supported harness-level decoder. The sleep and live vibration tools actively change device state and must be used deliberately with exclusive ownership. No hardware access or tests were performed in preparing this document.
