# Documentation

Start with the [project README](../README.md) for installation and supported hardware.

- [Hardware and device lifecycle](HARDWARE.md)
- [C2 / plusE receiver protocol](PLUSE-PROTOCOL.md)
- [Session extension API](session-extension-api.md)
- [Native C++ build and diagnostics](../cpp-native/README.md)
- [OpenXR integration](../openxr-driver/README.md)
- [Experimental components](../replacement/README.md)
- [Contributing](../CONTRIBUTING.md)
- [Licensing scope](licensing-scope.md) and [source provenance](source-provenance.md)

## Native architecture

Start the application with [run](../run) in the repository root. It starts the Rust desktop controller (`native-ui/target/release/katwalk-ui`), C++ HUD producer (`cpp-native/bin/katwalk-overlay`) and virtual gamepad adapter `katwalk-gamepad`. The launcher checks the ownership lock before spawning, sets `KATWALK_OUTPUT_MODE` to `auto` by default (or the explicit `vr`/`gamepad` override), and stops the other children when one exits. On Ctrl+C it signals the desktop app with SIGINT and the other children with SIGTERM, then waits for shutdown. It does not start the standalone C++ daemon.

In automatic mode the Rust backend observes the identified game process. A game that maps OpenXR or OpenVR input selects VR. An identified title selects the virtual gamepad only when it is present in the gamepad compatibility catalogue (for example Overwatch 2 and Spyro Reignited Trilogy). A known VR title or an unverified unknown game keeps movement neutral on the VR route until it maps a VR input API; this prevents injected movement into arbitrary applications. Explicit `--vr` and `--gamepad` launcher overrides still force either route. With no game running, output stays on the neutral VR route. Switching routes publishes a neutral frame on the new route before motion resumes. The Game Library shows the active backend, selection reason and automatic binding status.

### Components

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

### Local IPC

The canonical binary layouts live in [katwalk_shm.h](../openxr-driver/src/katwalk_shm.h). These are local files, not network services. Each ABI field is a 32-bit integer or float; preserve existing offsets. The Rust implementations encode/decode the corresponding little-endian fields. The HUD and movement readers use positioned reads rather than depending on mapped producer files staying valid.

| Record | Writer → reader | Layout / location |
| --- | --- | --- |
| input | Controller → OpenXR/OpenVR/gamepad | 16 bytes: float x, float y, uint32 buttons, uint32 seq; runtime paths below |
| state.json | Controller → overlay | Local JSON telemetry in /tmp/katwalk |
| hud | Overlay → OpenXR | 76-byte KatHud header and 622592 RGBA8 pixel bytes in /tmp/katwalk |
| poses | OpenXR → controller | 168-byte KatPoses in /tmp/katwalk |
| poses_openvr | OpenVR → controller | Separate KatPoses record in /tmp/katwalk |
| laser | OpenXR → overlay | 24-byte KatLaser event in /tmp/katwalk |
| output-<backend>-<pid> | Output consumer → desktop | 20-byte record in /tmp/katwalk: pid, sequence, flags, float x, float y |

The Rust producer writes input under $XDG_RUNTIME_DIR/katwalk when available and /tmp/katwalk; VR readers can also search /run/user/<uid>/katwalk. Do not mistake the runtime directory for the persistent configuration directory. The input consumer ([walk_input.hpp](../openxr-driver/src/walk_input.hpp)) requires two matching full reads, finite axes and observed sequence advancement. It expires a nonadvancing source after 100 ms; retrying a failed open uses 250 ms. The gamepad route uses bit 31 of buttons; VR consumers reject that route, and the standalone gamepad accepts only that route.

The Rust output mailbox immediately receives fresh movement targets and may repeat the latest unexpired command at a configured 250–1000 Hz; repeated writes do not create fresh observations. Targets expire to neutral. Headset pose input has a separate two-second freshness ceiling; raw sensor freshness is governed by the runtime, not the HUD or game polling rate. The output status writer ([output_status.hpp](../openxr-driver/src/output_status.hpp)) reports ready=1 or error=2, periodically (250 ms) and on state transitions. The Rust reader checks size, PID, nonzero sequence, valid flags/axes, matching reads, process existence and a maximum one-second file age. This is consumer acknowledgement, not proof of movement inside the game.

### Persistent data and validation

Persistent settings normally reside in $XDG_CONFIG_HOME/katwalk or ~/.config/katwalk. The profile store is config.json (profiles, active profile and game_overrides); hardware selection is device.json; wrist placement is hud.conf. Profile edits use a separate stable lock file so a replaced JSON inode does not invalidate the transaction lock. Local activity/session handling is described in [session-extension-api.md](session-extension-api.md).

For release validation, keep synthetic decoding/ABI tests, physical receiver tests and actual game movement tests distinct. See the [native component guide](../cpp-native/README.md), [hardware notes](HARDWARE.md) and [HUD notes](#openxr-wrist-hud). This document describes the implementation, not live hardware validation.

## OpenXR wrist HUD

The C++ overlay renders a status panel separately from the game. The OpenXR implicit layer consumes the pixels and appends a Vulkan composition quad to the game's submitted frame when the HUD is usable. The Rust desktop remains the normal sensor owner. The HUD is optional; compatible locomotion injection does not require a working Vulkan HUD.

### Data flow and frame handling

1. The controller publishes /tmp/katwalk/state.json.
2. [overlay_main.cpp](../cpp-native/src/overlay_main.cpp) reads telemetry, handles laser input, and draws the panel using [renderer.cpp](../cpp-native/src/renderer.cpp). Connected telemetry older than two seconds is marked disconnected/stale; malformed JSON is reported as invalid.
3. The overlay owns hud.lock and publishes /tmp/katwalk/hud. Its loop runs on a 16667 microsecond schedule; a frame is published when the display signature changes, or cursor changes after the cursor update interval (80 ms). This is not the headset's render frequency.
4. [HudFrameReader](../openxr-driver/src/hud_frame_reader.hpp) reads the regular file using pread. It validates a 512×304 RGBA8 framebuffer (622592 pixel bytes), the nonzero matching start/end sequence, and the unchanged header on either side of the pixel copy. It rejects a repeated sequence, handles short reads and retries failed opens after 250 ms, with periodic file identity checks.
5. [layer.cpp](../openxr-driver/src/layer.cpp) manages Vulkan resources, uploads pixels and submits the quad through xrEndFrame when eligible. It handles format selection, swapchain image enumeration and application-frame integration. Missing resources or unsupported conditions may leave the HUD unavailable; they do not demonstrate input incompatibility.
6. The layer publishes /tmp/katwalk/poses and /tmp/katwalk/laser. KatPoses contains validity flags and 3×4 transforms for HMD and both controllers in LOCAL space, headset yaw and recenter sequence. KatLaser is a single latest event record, not an event queue: seq, event (0 move, 1 down, 2 up), button (0 trigger, 1 grip), float x/y and on_panel. Coordinates are panel pixels.

The fixed KatHud header contains sequence start, width, height, visible, anchor, physical width, twelve transform floats and sequence end. The anchor constants are off=0, left=1, right=2 and view=3; the current layer uses its wrist-placement configuration for actual quad placement. The shared header is [katwalk_shm.h](../openxr-driver/src/katwalk_shm.h); do not change layout independently in producer and consumer. See [architecture](#native-architecture) for other IPC records.

### Placement and controls

The layer reads hud.conf under $XDG_CONFIG_HOME/katwalk (normally ~/.config/katwalk) and checks for modification-time changes every 90 eligible frame preparations. The overlay creates the file if absent. Default configuration:

```ini
hand = 0
offset = 0.0, 0.02, 0.10
rot = -90, 0, 0
width = 0.13
face_show = 0.50
face_hide = 0.30
max_dist = 0.65
hold = 6
always = 0
locked = 0
```

Hand 0 is left, 1 is right; the other hand points at the panel. Offset and width are in metres; rot is XYZ degrees in grip space. Facing thresholds provide show/hide hysteresis, with distance gating and a six-frame default hold. always bypasses the visibility gate for placement tuning; locked prevents dragging. Grip on the panel starts a drag when unlocked; the layer persists placement via offset and rot. Trigger down on the panel selects tabs or Setup controls. Setup can change speed multiplier (0.05 steps, range 0.2–3), deadzone (10 steps, range 0–300), distance (0.05 m steps, range 0.2–1.5 m), and drag lock. Speed and deadzone edits use the profile store, including the active game's override where applicable.

### Launch and diagnosis

- Use the root ./run launcher after installing the OpenXR layer per [its README](../openxr-driver/README.md). Layer installation does not select the headset runtime.
- DISABLE_KATWALK_XR_LAYER=1 disables the entire implicit layer through its manifest.
- KATWALK_NO_HUD disables HUD and its pose-publishing path when present at instance creation (including an empty value). Input injection remains possible. Setting the value to 0 does not re-enable the HUD.
- KATWALK_HUD_DUMP enables the layer's optional debug readback when present. It is a diagnostic option, not a performance setting.
- The overlay CLI accepts --demo, --runtime-dir DIR, --config-dir DIR, --self-test and --help/-h. Demo generates synthetic state; use isolated runtime and config directories for development. Changing the overlay runtime directory alone does not redirect the OpenXR layer's hardcoded /tmp/katwalk paths.

For a missing panel, check that the loader discovers the manifest and that the overlay is running, the telemetry and HUD files exist and the layer's wrist visibility condition is met. The layer attempts logging to /tmp/katwalk/xr-layer.log and alternate runtime paths. Check actual game input separately via the Devices page output acknowledgement; a loaded layer or visible HUD is not proof of avatar movement.

The relevant offline test sources are [hud_frame_test.cpp](../openxr-driver/tests/hud_frame_test.cpp), [frame_output_test.cpp](../openxr-driver/tests/frame_output_test.cpp), [swapchain_enumeration_test.cpp](../openxr-driver/tests/swapchain_enumeration_test.cpp) and [vulkan_hud_policy_test.cpp](../openxr-driver/tests/vulkan_hud_policy_test.cpp), plus the overlay's built-in self-test. These checks do not establish compatibility with a particular headset, runtime or game.

## Local fitness validation (diagnostic only)

Run only when the app publishes the full fitness telemetry contract. The
recorder reads local state JSON; it never accesses a receiver, account, network,
or production history. It writes a **new** local JSONL file containing only
fitness fields and timing evidence. No live recording was performed during
development.

1. Wake both shoes and establish a stationary baseline. Start the recorder:

   ```sh
   python3 scripts/validate-fitness.py record --output /tmp/fitness-trial.jsonl
   ```

   Wait for the printed baseline. Both shoes must be ready and the candidate
   source supported. Default polling is 50 Hz, state age and polling gap
   limits are 250 ms (diagnostic coverage policies, not validated sensor
   thresholds). Do not move until the baseline. The output must not exist.

2. Perform one controlled trial. Independently count actual physical
   footfalls (preferably both feet separately) with another observer or
   synchronized video. Alternatively, manually read official Gateway totals
   before/after the *same* trial and subtract them; do not mix local and server
   counts or count other activity. Keep reference evidence independently.
   Stand still at the end until publication catches up, then Ctrl+C. Do not
   restart the app or change the device assignment during the trial.

3. Enter the real count delta, not an estimate inferred from cadence or a
   made-up example. Shell variables below must contain your actual observed
   counts:

   ```sh
   python3 scripts/validate-fitness.py compare /tmp/fitness-trial.jsonl \
       --reference-source manual --reference-total "$ACTUAL_TOTAL" \
       --reference-left "$ACTUAL_LEFT" --reference-right "$ACTUAL_RIGHT"
   ```

   Omit both per-foot flags if only total was measured. Use
   `--reference-source gateway` for an actual Gateway delta. A Gateway delta
   checks agreement with Gateway only, not physical ground contact.

The comparator reports cumulative left/right candidate and active-time
endpoint deltas, signed/absolute reference differences, sample and freshness
coverage, reset/generation issues. Missing/changed generation, counter
regression, missing or invalid state, unready or unsupported samples, stale
timestamps, publication/polling gaps, or incomplete captures are inconclusive
(exit 2). A complete comparison exits 0 with `comparison_only`, **not PASS**.
The recorded flags are sampled software telemetry, not physical proof; a
state snapshot cannot prove uninterrupted readiness between publications.
Even equality with a manual total is not validation of individual events or
general accuracy. No accepted tolerance or gait classification is invented.
Use stationary, slow walk, faster walk, running, single-foot/shuffle, pause,
and reconnection trials separately; invalid trials are not acceptance evidence.

Offline synthetic tests (not actual fitness evidence):
```sh
PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-validate-fitness.py
```

## Native SteamVR / OpenVR output
This driver exposes a separate controller with Valve's treadmill role, not a fake
left hand or HMD. It consumes the same 16-byte input frame as the OpenXR layer,
rejects malformed/stale/unproven sequences, and returns to neutral on standby,
shutdown and component update errors. A separate pose file provides native
SteamVR HMD yaw without racing the OpenXR pose writer.

Build and offline test (from the repository root):
```sh
make -C openvr-driver test
```

To register only this driver, run `./openvr-driver/install.sh`. To remove it, run
`./openvr-driver/uninstall.sh` from the same permanent project directory.
The root `./install-vr` installs both integrations and also requires the OpenXR
layer to have been built.
Registration does not load the driver into a running SteamVR instance. Restart
SteamVR after saving/exiting games.

### Automatic bindings and compatibility

At desktop startup, while Steam library manifests change, and when a game
starts, [automatic bindings](../native-ui/src/backend/bindings.rs) scan installed
Steam game directories for SteamVR `actions.json` manifests and `.vrmanifest`
action-manifest references. The process detector prioritizes a game's own
executable, accepts Steam environment identity corroborated by its install path
or Proton memory mappings, and rejects wrapper/helper processes. Equally strong
candidates from multiple games intentionally select no game so routing stays
neutral rather than guessing. Configured non-Steam games use the executable or,
for known script/Wine loaders, the executable argument rather than arbitrary
command-line text.

The deterministic analyser prefers an unambiguous `vector2` movement action.
When no vector2 exists, it accepts a complementary positive-X/positive-Y
`vector1` pair such as Unreal's `MoveRight axis` and `MoveForward axis`: both
actions must use the same action set and movement verb, and actions named
left/backward/back are never paired. The pair is written as two joystick
sources with SteamVR's runtime-supported `position_x` and `position_y` inputs.
Only when neither a vector2 action nor a safe scalar pair exists does it fall
back to one strongly named scalar action. It evaluates action set/name tokens
and localization labels across languages, rejects hidden action sets,
rotation/UI/teleport/raw input/steering actions, near-tied confidence candidates
and multiple manifests, and treats a left or primary stick as a locomotion
candidate while a right stick alone stays unbound. Action names with spaces
(such as Unreal's `MoveForward axis`) are accepted. Manifest
`minimum_required_version` is copied into the generated
`action_manifest_version`. It writes an isolated
binding such as `input/auto_steam_app_<appid>.json` and atomically updates a
missing generator-owned `default_bindings` entry in
`katwalk_treadmill_profile.json`. Existing default URLs, unrelated profile
fields and user `steamvr.vrsettings` are never replaced. An existing treadmill
binding is preserved and a leftover generated entry is removed. A binding for
another controller type is preserved unchanged and the automatic treadmill
binding is added beside it; SteamVR selects bindings per controller type and
uses the input with the greatest absolute value when two controllers drive one
action. Values are not added together. Unchanged content is
not rewritten. When an installed game no longer qualifies, or a previously
installed game disappears from the discovered libraries, only exact
`auto_steam_app_<appid>.json` registrations and owned regular files are removed.
Symlinks or non-owned files are left untouched and reported. Per-game write
errors do not discard other game updates. The resource directory comes from
`KATWALK_OPENVR_INPUT_DIR`, the source tree, or the external driver registered
in `openvrpaths.vrpath` (which also covers packaged builds that do not contain
the driver sources). Set `KATWALK_OPENVR_INPUT_DIR` to test against an isolated
resource directory.

Steam library discovery parses both legacy and modern `libraryfolders.vdf` and
checks the usual Steam roots, including `~/.steam/root`, Flatpak and
`$XDG_DATA_HOME/Steam`, so games in secondary libraries are found. Each game
status starts with a compatibility tier such as `Automatically compatible`,
`Profile compatible`, `Detected, unresolved`, `Unverified legacy fallback`
or `Gamepad compatible`. The Game Library shows each game's compact tier in
its row and the full tier on hover, and the Movement output card shows the
active game's full tier and status detail.

SteamVR reads driver bindings when it starts; this tool does not restart it or
alter its input cache. Registration can therefore be verified offline, while
actual binding loading and movement still require a SteamVR restart and an
in-game check.

The built-in [compatibility catalogue](../native-ui/src/backend/compatibility.rs)
provides gamepad support and known VR action mappings. VRChat uses
`/actions/Global/in/Move` and Skyrim VR uses legacy left-axis movement. The
Half-Life: Alyx entry targets `/actions/move/in/teleportturn` from Valve's
frame-controller binding evidence; it has not been live-verified here. DOOM VFR
uses the legacy mapping. Unknown games with an action manifest but no safe
movement action receive no generated binding. Unknown games without a manifest
receive an unverified legacy fallback and must be tested in game.

To add compatibility data without code, place schema-versioned JSON in
`~/.config/katwalk/compatibility/` or the packaged
`input/compatibility/` resource directory. Later-loaded user files override
earlier entries by appid. `KATWALK_COMPATIBILITY_DIR` selects one directory for
development. Unknown fields, unsupported schema versions and invalid paths are
rejected and logged; files must be non-writable owned regular files (or
root-owned packaged files).

```json
{
  "schema_version": 1,
  "profiles": [
    {
      "appid": "12345",
      "name": "Community VR Game",
      "gamepad": "unsupported",
      "binding": {
        "type": "explicit",
        "action_set": "/actions/gameplay",
        "action": "/actions/gameplay/in/Move"
      },
      "note": "Community-verified manifest action.",
      "profile_revision": "2026-01",
      "tested_build": "build 42"
    }
  ]
}
```

`gamepad` is `supported`, `unsupported` or `unknown`. `binding.type` is
`manifest`, `legacy`, `none` or `explicit` with `action_set` and `action`.
`profile_revision` and `tested_build` are optional metadata. Community profiles
are analyzed and validated, but remain unverified claims until the title is
tested with the chosen runtime and build. No generated or community binding is
a guarantee of compatibility; registration, SteamVR loading and actual in-game
movement are separate checks.

The compatibility layer does not identify game-specific action semantics through
OpenXR (the API does not expose action names to the layer). Its heuristic accepts
exact bound left-hand `thumbstick`, `trackpad` and `joystick` vector sources, or
single-axis/scalar sources when the action is scalar, and rejects right-hand,
conflicting or ambiguous paths. This preserves normal right-hand rotation and
other controllers. If the same action is already driven through another
integration, movement uses the longer vector rather than adding magnitudes, so
duplicate delivery does not double movement or reverse on an equal-length tie.
The remaining limitation is a title that intentionally binds locomotion to a
different hand or an indistinguishable left-hand source; such a title needs
game-specific testing and is not guaranteed by path detection.

OpenXR games use the API layer, including OpenVR applications translated to
OpenXR by compatible bridges. The layer resolves bound interaction-profile
paths rather than action names and accepts left-hand `thumbstick`, `trackpad`
and `joystick` vector or scalar sources. Right-hand or ambiguous/conflicting
sources are rejected, preserving the other hand's bindings. `./run --gamepad`
or `./run --vr` forces a path. Do not run a second sensor daemon.

Diagnostics: the Device page reports fresh acknowledgements from the runtime
or virtual controller, not a guarantee of in-game avatar motion. The mock
runtime validates property/component creation, registration role, input
updates, stale/invalid input rejection, route exclusivity, standby and cleanup.
Live game acceptance remains required.

## Development scripts

These tools are for diagnosis and development, not part of the installed runtime.

- [`record-vr-movement.py`](../scripts/dev/record-vr-movement.py): records local movement telemetry; the default output is the repository's ignored `captures/live-game/` directory.
- [`simulate-gait-direction.py`](../scripts/dev/simulate-gait-direction.py): synthetic gait and direction simulation (requires NumPy).
- [`simulate-strap-heading.py`](../scripts/dev/simulate-strap-heading.py): synthetic strap heading simulation (requires NumPy).

Run each script with `--help` for options. Simulated results are not evidence
of physical tracking accuracy. Review real recordings for private data before sharing.
