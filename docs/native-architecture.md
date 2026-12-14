# Native architecture

Start the application with [run](../run) in the repository root. It starts the Rust desktop controller (`native-ui/target/release/katwalk-ui`) and C++ HUD producer (`cpp-native/bin/katwalk-overlay`). With `--gamepad` it also starts `katwalk-gamepad`. The launcher checks the ownership lock before spawning, sets KATWALK_OUTPUT_MODE to vr or gamepad, and stops the other children when one exits. On Ctrl+C it signals the desktop app with SIGINT and the other children with SIGTERM, then waits for shutdown. It does not start the standalone C++ daemon.

## Components

| Component | Responsibility | Source |
| --- | --- | --- |
| Rust desktop | Sensor ownership, decoding, movement, calibration, device display, profile configuration and local fitness | [runtime.rs](../native-ui/src/runtime.rs), [sensors.rs](../native-ui/src/sensors.rs), [movement.rs](../native-ui/src/runtime/movement.rs), [calibration.rs](../native-ui/src/calibration.rs) |
| Output worker | Publish movement commands independently of UI rendering; optional timed refresh | [output.rs](../native-ui/src/runtime/output.rs) |
| C++ overlay | Read telemetry, render pixels with Cairo and process HUD interactions | [overlay_main.cpp](../cpp-native/src/overlay_main.cpp), [renderer.cpp](../cpp-native/src/renderer.cpp) |
| OpenXR implicit layer | Read movement, merge compatible actions, publish tracked poses, append Vulkan HUD | [layer.cpp](../openxr-driver/src/layer.cpp) |
| SteamVR/OpenVR driver | Consume treadmill movement and publish separate headset poses | [driver_katwalk.cpp](../openvr-driver/src/driver_katwalk.cpp) |
| Virtual gamepad | Consume explicitly routed movement and write Linux uinput events | [gamepad_main.cpp](../cpp-native/src/gamepad_main.cpp), [vr_output.cpp](../cpp-native/src/vr_output.cpp) |
| Standalone C++ controller | Alternative sensor owner, movement and telemetry producer | [daemon.cpp](../cpp-native/src/daemon.cpp) |
| Diagnostic tools | Device configuration, capture and explicit hardware diagnostics | [tools.cpp](../cpp-native/src/tools.cpp), [usb_tools.cpp](../cpp-native/src/usb_tools.cpp) |

The desktop runtime owns the receiver and the stable `ui.lock` under the configuration directory. The standalone controller and hardware-writing tools must not run concurrently with it. The C++ alternative has a separate locomotion implementation; its presence does not imply that desktop calibration and output features are identical.

## Local IPC

The canonical binary layouts live in [katwalk_shm.h](../openxr-driver/src/katwalk_shm.h). These are local files, not network services. Each ABI field is a 32-bit integer or float; preserve existing offsets. The Rust implementations encode/decode the corresponding little-endian fields. The HUD and movement readers use positioned reads rather than depending on mapped producer files staying valid.

| Record | Writer → reader | Layout / location |
| --- | --- | --- |
| input | Controller → OpenXR/OpenVR/gamepad | 16 bytes: float x, float y, uint32 buttons, uint32 seq; runtime paths below |
| state.json | Controller → overlay | Local JSON telemetry in /tmp/katwalk |
| hud | Overlay → OpenXR | 76-byte KatHud header and 622592 RGBA8 pixel bytes in /tmp/katwalk |
| poses | OpenXR → controller | 168-byte KatPoses in /tmp/katwalk |
| poses_openvr | OpenVR → controller | Separate KatPoses record in /tmp/katwalk |
| laser | OpenXR → overlay | 24-byte KatLaser event in /tmp/katwalk |
| recenter | OpenXR → controller | Reference-space change notification file in /tmp/katwalk |
| output-<backend>-<pid> | Output consumer → desktop | 20-byte record in /tmp/katwalk: pid, sequence, flags, float x, float y |

The Rust producer writes input under $XDG_RUNTIME_DIR/katwalk when available and /tmp/katwalk; VR readers can also search /run/user/<uid>/katwalk. Do not mistake the runtime directory for the persistent configuration directory. The input consumer ([walk_input.hpp](../openxr-driver/src/walk_input.hpp)) requires two matching full reads, finite axes and observed sequence advancement. It expires a nonadvancing source after 100 ms; retrying a failed open uses 250 ms. The gamepad route uses bit 31 of buttons; VR consumers reject that route, and the standalone gamepad accepts only that route.

The Rust output mailbox immediately receives fresh movement targets and may repeat the latest unexpired command at a configured 250–1000 Hz; repeated writes do not create fresh observations. Targets expire to neutral. Headset pose input has a separate two-second freshness ceiling; raw sensor freshness is governed by the runtime, not the HUD or game polling rate. The output status writer ([output_status.hpp](../openxr-driver/src/output_status.hpp)) reports ready=1 or error=2, periodically (250 ms) and on state transitions. The Rust reader checks size, PID, nonzero sequence, valid flags/axes, matching reads, process existence and a maximum one-second file age. This is consumer acknowledgement, not proof of movement inside the game.

## Persistent data and validation

Persistent settings normally reside in $XDG_CONFIG_HOME/katwalk or ~/.config/katwalk. The profile store is config.json (profiles, active profile and game_overrides); hardware selection is device.json; wrist placement is hud.conf. Profile edits use a separate stable lock file so a replaced JSON inode does not invalidate the transaction lock. Local activity/session handling is described in [session-extension-api.md](session-extension-api.md).

For release validation, keep synthetic decoding/ABI tests, physical receiver tests and actual game movement tests distinct. See the [native component guide](../cpp-native/README.md), [hardware notes](HARDWARE.md) and [HUD notes](openxr-hud.md). This document describes the implementation, not live hardware validation.
