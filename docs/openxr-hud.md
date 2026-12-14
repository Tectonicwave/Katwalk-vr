# OpenXR wrist HUD

The C++ overlay renders a status panel separately from the game. The OpenXR implicit layer consumes the pixels and appends a Vulkan composition quad to the game's submitted frame when the HUD is usable. The Rust desktop remains the normal sensor owner. The HUD is optional; compatible locomotion injection does not require a working Vulkan HUD.

## Data flow and frame handling

1. The controller publishes /tmp/katwalk/state.json.
2. [overlay_main.cpp](../cpp-native/src/overlay_main.cpp) reads telemetry, handles laser input, and draws the panel using [renderer.cpp](../cpp-native/src/renderer.cpp). Connected telemetry older than two seconds is marked disconnected/stale; malformed JSON is reported as invalid.
3. The overlay owns hud.lock and publishes /tmp/katwalk/hud. Its loop runs on a 16667 microsecond schedule; a frame is published when the display signature changes, or cursor changes after the cursor update interval (80 ms). This is not the headset's render frequency.
4. [HudFrameReader](../openxr-driver/src/hud_frame_reader.hpp) reads the regular file using pread. It validates a 512×304 RGBA8 framebuffer (622592 pixel bytes), the nonzero matching start/end sequence, and the unchanged header on either side of the pixel copy. It rejects a repeated sequence, handles short reads and retries failed opens after 250 ms, with periodic file identity checks.
5. [layer.cpp](../openxr-driver/src/layer.cpp) manages Vulkan resources, uploads pixels and submits the quad through xrEndFrame when eligible. It handles format selection, swapchain image enumeration and application-frame integration. Missing resources or unsupported conditions may leave the HUD unavailable; they do not demonstrate input incompatibility.
6. The layer publishes /tmp/katwalk/poses and /tmp/katwalk/laser. KatPoses contains validity flags and 3×4 transforms for HMD and both controllers in LOCAL space, headset yaw and recenter sequence. KatLaser is a single latest event record, not an event queue: seq, event (0 move, 1 down, 2 up), button (0 trigger, 1 grip), float x/y and on_panel. Coordinates are panel pixels.

The fixed KatHud header contains sequence start, width, height, visible, anchor, physical width, twelve transform floats and sequence end. The anchor constants are off=0, left=1, right=2 and view=3; the current layer uses its wrist-placement configuration for actual quad placement. The shared header is [katwalk_shm.h](../openxr-driver/src/katwalk_shm.h); do not change layout independently in producer and consumer. See [architecture](native-architecture.md) for other IPC records.

## Placement and controls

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

## Launch and diagnosis

- Use the root ./run launcher after installing the OpenXR layer per [its README](../openxr-driver/README.md). Layer installation does not select the headset runtime.
- DISABLE_KATWALK_XR_LAYER=1 disables the entire implicit layer through its manifest.
- KATWALK_NO_HUD disables HUD and its pose-publishing path when present at instance creation (including an empty value). Input injection remains possible. Setting the value to 0 does not re-enable the HUD.
- KATWALK_HUD_DUMP enables the layer's optional debug readback when present. It is a diagnostic option, not a performance setting.
- The overlay CLI accepts --demo, --runtime-dir DIR, --config-dir DIR, --self-test and --help/-h. Demo generates synthetic state; use isolated runtime and config directories for development. Changing the overlay runtime directory alone does not redirect the OpenXR layer's hardcoded /tmp/katwalk paths.

For a missing panel, check that the loader discovers the manifest and that the overlay is running, the telemetry and HUD files exist and the layer's wrist visibility condition is met. The layer attempts logging to /tmp/katwalk/xr-layer.log and alternate runtime paths. Check actual game input separately via the Devices page output acknowledgement; a loaded layer or visible HUD is not proof of avatar movement.

The relevant offline test sources are [hud_frame_test.cpp](../openxr-driver/tests/hud_frame_test.cpp), [frame_output_test.cpp](../openxr-driver/tests/frame_output_test.cpp), [swapchain_enumeration_test.cpp](../openxr-driver/tests/swapchain_enumeration_test.cpp) and [vulkan_hud_policy_test.cpp](../openxr-driver/tests/vulkan_hud_policy_test.cpp), plus the overlay's built-in self-test. These checks do not establish compatibility with a particular headset, runtime or game.
