# Native C++ components

The C++20 components provide the in-VR HUD, hardware diagnostics, optional
standalone sensor daemon and gamepad adapter. The Rust desktop app is the
primary controller, with per-game calibration and movement settings.

## Build

```sh
make -C cpp-native -j3
```

Requires a C++20 compiler, GNU Make, Linux kernel UAPI headers and the Cairo
shared library for the HUD renderer. JSON for Modern C++ is vendored at the
pinned 3.11.3 release; its MIT license is included.

The targets are:

| Target | Role |
| --- | --- |
| `bin/katwalk-overlay` | OpenXR HUD renderer and laser event/configuration handling |
| `bin/katwalkd-cpp` | Optional standalone sensor daemon |
| `bin/katwalk-tools` | Device configuration and diagnostic tools |
| `bin/katwalk-voicegen` | Native C++ Kokoro calibration asset generator |

The desktop app remains the primary sensor owner. Do not run the standalone
daemon simultaneously. The standalone daemon and hardware-writing tools must
respect the same exclusive device ownership lock as the desktop app.
Hardware-writing tools and the standalone daemon also require a complete USB
owner audit; they refuse to open a device if process visibility is restricted.
This is intentional fail-closed behavior, not proof of exclusive ownership.
The standalone daemon has its own classic, gait-adaptive and responsive models; desktop-specific calibration and output-rate controls belong to the Rust runtime. `--legacy-model` forces
the original legacy movement algorithm for that run. Normal `./run` retains the Rust sensor
runtime and its calibration, per-game profile selection and walking feedback. When
run standalone, it publishes the same local `/tmp/katwalk/state.json` telemetry
consumed by the C++ HUD; the normal desktop app publishes that state itself.

## Source layout

- `src/daemon.cpp`: sensor lifecycle, runtime coordination and state publication.
- `src/vr_output.cpp`: VR input files, HMD pose reading and virtual gamepad output.
- `src/motion_recorder.cpp`: timestamped sensor recording and file finalization.
- `src/sensor_decoder.cpp`: receiver report parsing and quaternion validation.
- `src/locomotion.cpp`: movement settings, heading and pace estimation.
- `src/tools.cpp` and `src/usb_tools.cpp`: command-line diagnostics and USB ownership checks.
- `src/renderer.cpp` and `src/overlay_main.cpp`: HUD drawing and overlay controls.

## Compatibility

- Configuration remains under `$XDG_CONFIG_HOME/katwalk` (or
  `~/.config/katwalk`), with the existing profile and per-game override schema.
- Shared memory still uses the canonical layouts in
  `openxr-driver/src/katwalk_shm.h`.
- Factory firmware, pairing and receiver settings are not migrated or modified.
- The voice generator is separate from the production runtime and is not part
  of `make all` or `./run`. It uses the already-installed eSpeak NG and ONNX
  Runtime libraries plus a locally supplied Kokoro v1.0 model and voice bank.
- `make -C cpp-native voicegen-test KOKORO_MODEL_DIR=/path/to/kokoro-model` checks all eleven prompts, eSpeak language
  selection, the `bf_emma` voice bank, trimming, PCM guards and ONNX inference.
- Build it with `make -C cpp-native voicegen`, then run
  `cpp-native/bin/katwalk-voicegen --model-dir "/path/to/kokoro-model" \
  --output-dir /path/to/a/new/directory`. It writes all eleven files only after
  validating them and refuses to overwrite any existing directory or PCM asset.
  Build and test targets do not modify bundled voice assets.

## Code style

Use four-space indentation and separate setup, checks and results with blank
lines. Keep each function focused on one task; name packet fields and timing
policies instead of scattering numeric offsets through the code. Prefer direct
branches and data-driven test cases over position-dependent conditionals.
Comments should explain hardware constraints, ownership or non-obvious decisions,
not repeat the statement below them.

## Offline validation

```sh
make -C cpp-native test       # optimized offline regression, including OpenXR input tests
make -C cpp-native test-asan  # ASan + UBSan + LeakSanitizer
make -C cpp-native test-tsan  # separate ThreadSanitizer build
make -C cpp-native analyze    # GCC -fanalyzer with warnings as errors
make -C cpp-native check      # all four lanes
```

All first-party C++ code follows [`../docs/native-cpp-safety.md`](../docs/native-cpp-safety.md)
and uses the shared `include/safety.hpp` ownership/bounds primitives. Each diagnostic
lane has separate `build-*` and `bin-*` directories, so sanitizer instrumentation never
replaces optimized production binaries. The voice generator remains opt-in; its
`voicegen-test` target exercises ONNX/eSpeak when the local model and runtime libraries
are available.

See [`../docs/native-cpp-safety-validation.md`](../docs/native-cpp-safety-validation.md)
for the latest verified results and host-package blockers. In particular, this host is
missing the ASan/UBSan/LSan and TSan runtimes, so those lanes are configured but not yet
verified here.

Configuration and ABI tests use an isolated temporary directory. Hardware and
VR validation are separate from this offline suite. Never execute a diagnostic
that moves the treadmill, disconnects USB interfaces or activates vibration
as part of an unattended build test.
