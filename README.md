# KAT Walk for Linux

Native Linux desktop controller and VR integration for KAT Walk treadmills.
**Unofficial community project.** This software is not affiliated with,
endorsed by, sponsored by, or an official product of KAT VR. KAT Walk
product names identify hardware compatibility only.

## Features

- Real-time body and shoe tracking, individual sensor battery estimates and measured update rates.
- Gait-adaptive, classic and responsive movement, with per-game settings and personal shoe calibration.
- Optional adjustable 250–1000 Hz software output refresh. Every real sensor update is delivered immediately; repeated output does not create new sensor observations.
- SteamVR/OpenVR treadmill driver, OpenXR locomotion layer and in-headset OpenXR HUD.
- Optional virtual Xbox-compatible gamepad output.
- Local activity history and GitHub stable-release notifications.

Hardware support is based on tested receiver reports. Game compatibility depends on the runtime and movement bindings; not every title supports the same control scheme.

## Installation from source

Download the latest stable source archive from the [Releases page](https://github.com/Tectonicwave/Katwalk-vr/releases), or clone the repository. Extract or clone it into a permanent directory before registering the VR drivers.

Build dependencies: a current stable Rust toolchain, a C++20 compiler, GNU Make, pkg-config, Cairo, Vulkan headers, and the Linux Wayland/X11/OpenGL development libraries. Install curl for release checking. On an immutable Linux distribution, a development container may be appropriate; build for your host's library versions.

From the project directory:

```sh
cargo build --locked --release --manifest-path native-ui/Cargo.toml
make -C cpp-native -j3
make -C openxr-driver
make -C openvr-driver
```

Install the USB access rule once:

```sh
sudo install -m644 udev/70-katvr.rules /etc/udev/rules.d/70-katvr.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw
```

Reconnect the receiver if permissions have not updated. Run the app as your normal desktop user, not as root. Close other hardware controllers before launching.

Install the VR integrations with `./install-vr` while games and SteamVR are closed. The script does not change your selected headset runtime.

## Run

```sh
./run
```

Wake the direction sensor and both shoes. Recenter while facing forward. Select your game and adjust Movement settings. For a headset-relative game, use the body-tracked heading option to compensate for independent head movement.

High-rate output is under **Movement settings → Sensor response**. It is optional and inherits the selected profile or game scope. The Device page shows measured report and write rates separately. Software refresh does not change the hardware radio/USB sensor frequency or the game's input polling rate.

The Device page shows approximate runtime and charging duration for each battery-powered sensor. Runtime estimates start from the manufacturer's nominal rating and adapt when sustained discharge is observed. Charging status is not directly detected.

For a game explicitly supporting gamepad movement, install the optional `udev/71-katvr-uinput.rules` rule and reload udev rules and run `./run --gamepad`. This mode is exclusive of VR movement injection.

Close the app normally or use Ctrl+C from the launcher. Do not force-kill it while it is shutting down the receiver.

## Updates

The **Updates** button in the sidebar checks the public GitHub stable release at startup and every six hours while the app is open. **Check now** performs a manual check. A newer release links directly to its GitHub download page. No update is installed automatically.

Before updating, close VR games, SteamVR and the controller app. Download and build the new stable version, then run `./install-vr` from its permanent directory. Local settings and activity data under `$XDG_CONFIG_HOME/katwalk` (normally `~/.config/katwalk`) are preserved. Keep a copy of your previous version until the updated one works.

## Development and release

```sh
cargo test --locked --release --manifest-path native-ui/Cargo.toml
make -C cpp-native test
make -C openxr-driver
make -C openvr-driver test
```

Development capture and simulation scripts under `scripts/` are separate from the installed runtime. The simulations use synthetic data (NumPy is required); their results do not establish live locomotion accuracy. Local recordings, temporary research, crash dumps and compiled build directories are excluded from source control.

For a release, set the same stable version in `VERSION` and `native-ui/Cargo.toml`, regenerate the Cargo lockfile if needed, build and run the tests, and review the source tree before committing. Publish a GitHub Release with the matching `vMAJOR.MINOR.PATCH` tag. The checker ignores drafts and pre-releases. A commit or tag by itself is not a published release.

See [architecture](docs/native-architecture.md), [hardware notes](docs/HARDWARE.md), [protocol notes](docs/PLUSE-PROTOCOL.md), [OpenXR HUD](docs/openxr-hud.md) and [native components](cpp-native/README.md).

## Licence and contributions

Original project material covered by the [Noncommercial Community
Licence](LICENSE) is free for noncommercial use, modification and sharing.
Selling the covered software, charging for access or commercially
exploiting it requires separate written permission.

Community contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).

The current development tree also contains separately licensed and inherited
material. See [licensing scope](docs/licensing-scope.md),
[third-party notices](THIRD_PARTY_LICENSES.md) and
[source provenance](docs/source-provenance.md). The new community licence
does not relicense inherited AGPL material, and the full production tree
is not cleared for distribution under the new terms.

This is a source-available project, not an OSI-approved open-source
distribution under the noncommercial terms.
