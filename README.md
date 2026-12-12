# KAT Walk for Linux

Native Linux desktop controller and VR integration for KAT Walk treadmills.

**Unofficial community project.** This software is not affiliated with, endorsed by, sponsored by, or an official product of KAT VR. Product names are used solely to identify hardware compatibility.

## Features

- Real-time body and shoe tracking, individual sensor battery estimates and measured update rates.
- Gait-adaptive, classic and responsive movement modes.
- Per-game settings and personal shoe calibration.
- Adjustable 250–1000 Hz software output refresh.
- SteamVR/OpenVR treadmill integration.
- OpenXR locomotion integration and in-headset HUD.
- Optional virtual Xbox-compatible gamepad output.
- Local activity history.
- Automatic stable-release notifications.

Hardware and game compatibility depend on the receiver, VR runtime and movement bindings.

## Installation from source

Download the latest stable source archive from the [Releases page](https://github.com/Tectonicwave/Katwalk-vr/releases), or clone the repository.

Extract or clone the project into a permanent directory before registering the VR drivers.

### Requirements

- Current stable Rust toolchain
- C++20 compiler
- GNU Make
- pkg-config
- Cairo
- Vulkan headers
- Linux Wayland/X11/OpenGL development libraries
- curl

On immutable Linux distributions, a development container may be appropriate.

### Build

From the project directory:

```sh
cargo build --locked --release --manifest-path native-ui/Cargo.toml
make -C cpp-native -j3
make -C openxr-driver
make -C openvr-driver
```

### USB permissions

Install the USB access rule once:

```sh
sudo install -m644 udev/70-katvr.rules /etc/udev/rules.d/70-katvr.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw
```

Reconnect the receiver if permissions have not updated.

Run the application as your normal desktop user, not as root. Close other treadmill controllers before launching.

### VR integration

Close VR games and SteamVR, then run:

```sh
./install-vr
```

The installation script does not change your selected headset runtime.

## Running the application

```sh
./run
```

Wake the direction sensor and both shoes. Recenter while facing forward, select your game and adjust the movement settings.

For headset-relative games, use the body-tracked heading option to compensate for independent head movement.

### Sensor response

High-rate output is available under **Movement settings → Sensor response**.

The Device page displays measured sensor report rates and software output rates separately. Increasing the software refresh rate does not increase the hardware sensor frequency or the game's input polling rate.

### Battery monitoring

The Device page displays estimated battery runtime and charging duration for each battery-powered sensor. Runtime estimates adapt as sustained discharge is observed.

Charging status is not directly detected.

### Gamepad mode

For games supporting gamepad movement, install the optional uinput rule:

```sh
sudo install -m644 udev/71-katvr-uinput.rules /etc/udev/rules.d/71-katvr-uinput.rules
sudo udevadm control --reload-rules
sudo udevadm trigger
```

Launch with:

```sh
./run --gamepad
```

Gamepad mode is exclusive of VR movement injection.

### Shutdown

Close the application normally or press Ctrl+C in the launcher. Allow the application to complete receiver shutdown before terminating it.

## Updates

The **Updates** button checks GitHub for stable releases at startup and every six hours while the application is running.

Use **Check now** to check manually. Available updates link directly to the release download page. Updates are not installed automatically.

Before updating, close VR games, SteamVR and the controller application. Download and build the new version, then run `./install-vr` from its permanent directory.

Local settings and activity history are stored under `$XDG_CONFIG_HOME/katwalk`, normally `~/.config/katwalk`.

## Development

Run the available build and test commands:

```sh
cargo test --locked --release --manifest-path native-ui/Cargo.toml
make -C cpp-native test
make -C openxr-driver
make -C openvr-driver test
```

Capture and simulation utilities are available under `scripts/`. Simulation utilities require NumPy and are separate from the application runtime.

Additional technical information:

- [Native components](cpp-native/README.md)
- [OpenVR integration](openvr-driver/README.md)
- [OpenXR integration](openxr-driver/README.md)

Community contributions, bug reports and compatibility improvements are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

Original project material covered by the [Noncommercial Community Licence](LICENSE) is free for noncommercial use, modification and sharing.

Selling, commercially distributing or monetising covered software requires separate written permission from the relevant copyright holders.

Separately licensed components remain governed by their applicable licences. The community licence does not override existing licensing obligations, and distribution of the complete application under these terms remains subject to licensing clearance.

See [Third-party licences](THIRD_PARTY_LICENSES.md) for dependency notices.

This is a source-available project, not an OSI-approved open-source distribution under the noncommercial terms.

## Disclaimer

KAT Walk for Linux is independently developed as an unofficial community project. It is not affiliated with or endorsed by KAT VR.

The software is provided without warranty, subject to applicable law.
