# KAT Walk for Linux

Linux desktop controller and VR integration for KAT Walk treadmills.
**Unofficial community project.** This software is not affiliated with,
endorsed by, sponsored by, or an official product of KAT VR. KAT Walk
product names identify hardware compatibility only.

## Unofficial project

This is an independently maintained community application providing Linux
compatibility with documented and observed KAT Walk hardware behavior.
KAT, KAT Walk and KAT VR are trademarks of their respective owners and are
used here only to identify compatible hardware.

## Features

- Real-time body and shoe tracking, individual sensor battery estimates and measured update rates.
- Gait-adaptive, classic and responsive movement, with per-game settings and personal shoe calibration.
- Optional adjustable 250–1000 Hz software output refresh. Every real sensor update is delivered immediately; repeated output does not create new sensor observations.
- SteamVR/OpenVR treadmill driver, OpenXR locomotion layer and in-headset OpenXR HUD.
- Optional virtual Xbox-compatible gamepad output.
- Local activity history, guest community catalogue with game artwork, and GitHub stable-release notifications.

Support is based on tested receiver reports. Games differ in their runtime and movement bindings.

### Hardware support

| USB ID | Support |
| --- | --- |
| `c4f4:2f37` | C2-family receiver, including captured motion/status fixtures |
| `c4f4:3f12` | Existing receiver protocol and walking-haptics path |
| `c4f4:3f37` | Existing C2-family software support; no live validation asserted |
| `c4f4:3f58` | Core 3: not supported yet; a labeled capture is needed |
| `c4f4:bf12`, `c4f4:bf13` | Optional position/seat and armband discovery |

See [hardware notes](docs/HARDWARE.md) for the evidence and limitations.

### Profile and community

Source builds keep walking history local. Optional sign-in provides read-only account statistics; community feeds are available to guests. Activity delivery is disabled. These features need no extra files or build flags.

For C2-family receivers, local steps are integer optical shoe-contact estimates. Active time comes from fresh optical movement observations, independent of UI cadence and movement settings. New records use the Gateway C2 base formulas of 0.7 metres and 0.072 kcal per estimated step, without heart-rate correction. Native output filtering and physical step parity still require reference validation. Historical records retain their original calculations. These figures are not submitted to KAT rankings or rewards.

The Community tab retrieves public game listings, help and notifications. Artwork uses validated vendor and Steam image URLs and an in-memory cache.

The Profile tab includes local milestones and six optional desktop avatars. Milestones use estimated lifetime steps and active time from the local journal. They grant no KAT points or rewards. The avatar choice is saved separately in `desktop-avatar.txt` next to the local settings. It never changes your account picture.

## Installation from source

Download the latest stable source archive from [Releases](https://github.com/Tectonicwave/Katwalk-vr/releases) or clone the repository into a permanent directory before registering the VR drivers.

```sh
git clone https://github.com/Tectonicwave/Katwalk-vr.git
cd Katwalk-vr
```

### Build prerequisites

Use a stable Rust toolchain **1.95 or newer** (the locked egui/eframe
dependencies require 1.95), a C++20 compiler, GNU Make, and Bash 5.1 or newer.
If Rust is not installed, follow the [rustup instructions](https://rustup.rs/),
then run `rustup update stable` and verify `rustc --version` and
`cargo --version`. An older distribution-provided Rust toolchain may not
be sufficient.

**Fedora (mutable desktop):**

```sh
sudo dnf install git gcc gcc-c++ make pkgconf-pkg-config bash \
  cairo-devel vulkan-headers libX11-devel libXcursor-devel libXi-devel \
  libXrandr-devel libXinerama-devel libxkbcommon-devel libxkbcommon-x11-devel \
  wayland-devel libglvnd-devel \
  fontconfig-devel curl coreutils util-linux python3 usbutils kmod
# Optional desktop features (choose zenity or kdialog for file dialogs):
sudo dnf install pipewire-utils zenity fontconfig
```

**Ubuntu / Debian (recent releases):**

```sh
sudo apt update
sudo apt install git build-essential pkg-config bash libcairo2-dev \
  libvulkan-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev \
  libxinerama-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libgl1-mesa-dev libegl1-mesa-dev \
  libfontconfig1-dev curl coreutils util-linux python3 usbutils kmod
# Optional desktop features:
sudo apt install pipewire-bin zenity fontconfig
```

KDE users can install `kdialog` instead of `zenity`. PipeWire's
`pw-play` is used for optional calibration audio; Fontconfig's
`fc-match` is used for system font discovery. Curl is needed for release
checks and optional account/community reads; GNU coreutils provides
`md5sum` for the existing sign-in protocol and `env --default-signal`
for the launcher. The launcher uses `flock` from util-linux.

**Bazzite / Fedora Atomic:** use a Fedora Distrobox matching the host
Fedora release (replace the release number if necessary), then run the
Fedora package command above and install Rust inside the container:

```sh
distrobox create --name katwalk-build --image registry.fedoraproject.org/fedora:45
distrobox enter katwalk-build
```

Build in a shared home directory, using libraries compatible with the
host. Exit the container for USB rule installation, VR registration and
normal launching. If a host library is missing, install the corresponding
host runtime package; a container's libraries are not automatically
available to a host executable. Alternatively, on rpm-ostree systems,
layer missing Fedora build packages with `rpm-ostree install` and reboot
into the new deployment. Do not run the mutable Fedora `dnf install`
command directly on an immutable host.

Vulkan headers are required to compile the production OpenXR layer,
even if its HUD is disabled at runtime. The desktop UI, native tools and
OpenVR driver can be built separately without those headers. Package
commands are setup guidance; exact availability depends on distro release.

### Build

From the project directory (the checkout must remain in place for SteamVR registration):

```sh
cargo build --locked --release --manifest-path native-ui/Cargo.toml
make -C cpp-native -j3
make -C openxr-driver
make -C openvr-driver
```

### Host device permissions

Install the USB access rule once, on the host:

```sh
sudo install -m644 udev/70-katvr.rules /etc/udev/rules.d/70-katvr.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw
sudo udevadm trigger --subsystem-match=usb
```

Reconnect the receiver if permissions have not updated. Run the app as your normal desktop user, not as root. Close other hardware controllers before launching.

The rules match the observed KAT USB vendor ID and grant local-session
access using logind's `uaccess` ACLs, with mode 0660. On systems without
logind, arrange a narrowly scoped device group/ACL through your
administrator. Do not grant world-writable access to all HID devices.

For optional virtual gamepad output, install the separate rule:

```sh
sudo install -m644 udev/71-katvr-uinput.rules /etc/udev/rules.d/71-katvr-uinput.rules
sudo udevadm control --reload-rules
sudo modprobe uinput
sudo udevadm trigger --subsystem-match=misc --sysname-match=uinput
```

### VR integration

Install the VR integrations with `./install-vr` while games and SteamVR are closed. The script does not change your selected headset runtime. It installs the OpenXR layer per user and registers OpenVR when SteamVR is discovered in one of the standard native Steam directories (`~/.local/share/Steam`, `~/.steam/steam`, `~/.steam/root`). Other Steam layouts may require manual registration.

## Run

```sh
./run
```

Wake the direction sensor and both shoes. Recenter while facing forward. Use Library to choose a game and adjust its Movement settings. Press Ctrl+F in Library to search. Q and E switch tuning tabs. R recenters when available. Escape dismisses a dialog or returns to Home when no field has focus. For a headset-relative game, use the body-tracked heading option to compensate for independent head movement.

High-rate output is under **Movement → Sensor response**. It is optional and inherits the selected profile or game scope. The Devices page shows measured report and write rates separately. Software refresh does not change the hardware radio/USB sensor frequency or the game's input polling rate.

The Devices page shows approximate runtime and charging duration for each battery-powered sensor. Runtime estimates start from the manufacturer's nominal rating and adapt when sustained discharge is observed. Charging status is not directly detected.

For a game explicitly supporting gamepad movement, install the optional
uinput rule above and run `./run --gamepad`. This mode is exclusive of VR movement injection.

Close the app normally or use Ctrl+C from the launcher. Do not force-kill it while it is shutting down the receiver.

### Receiver and sensor troubleshooting

| State | What to check |
| --- | --- |
| Receiver absent | Check USB connection and power; reconnect the receiver, then check `lsusb` for the observed vendor ID `c4f4`. |
| Receiver present, hidraw access denied | Install/reload the host udev rule, reconnect, and check the matching device's permissions/ACL for your logged-in user. Do not run the controller with sudo. |
| Receiver readable, sensors not identified | Wake the direction sensor and both shoes; check pairing, charge and receiver compatibility. Close other controllers. |
| Sensors identified, no fresh frames | Move/wake the affected sensor, check its battery and radio connection; inspect measured report rates on Devices. A remembered identity or software refresh rate is not proof of fresh physical data. |

See [hardware notes](docs/HARDWARE.md) for the supported observations and
limitations.

## Updates

Updates in the top bar checks the public GitHub stable release at startup and every six hours while the app is open. Check now runs a manual check. A newer release links directly to its GitHub download page. No update is installed automatically.

Before updating, close VR games, SteamVR and the controller app. Download and build the new stable version, then run `./install-vr` from its permanent directory. Local settings and activity data under `$XDG_CONFIG_HOME/katwalk` (normally `~/.config/katwalk`) are preserved. Keep a copy of your previous version until the updated one works.

## Development and release

```sh
./scripts/check-public-boundary.sh --self-test
./scripts/check-public-boundary.sh
cargo test --locked --release --manifest-path native-ui/Cargo.toml
make -C cpp-native test
make -C openxr-driver
make -C openvr-driver test
```

See [session extension API](docs/session-extension-api.md) for local session data, serialization, and delivery adapters. The boundary check looks for sensitive values and service destinations, not schema field names.

Development capture and simulation scripts under `scripts/dev/` are separate from the installed runtime. The simulations use synthetic data (NumPy is required); their results do not establish live locomotion accuracy. Local recordings, temporary research, crash dumps and compiled build directories are excluded from source control.

For a release, set the same stable version in `VERSION` and `native-ui/Cargo.toml`, regenerate the Cargo lockfile if needed, build and run the tests, and review the source tree before committing. Publish a GitHub Release with the matching `vMAJOR.MINOR.PATCH` tag. The checker ignores drafts and pre-releases. A commit or tag by itself is not a published release.

See the [documentation index](docs/README.md) for architecture, hardware, protocol, HUD and development references.

## Repository layout

| Directory | Role |
| --- | --- |
| `native-ui/` | Production Rust desktop controller, movement runtime, local session records and account views. |
| `cpp-native/` | Production HUD and gamepad adapters, standalone controller and diagnostic tools. |
| `openxr-driver/` | Production OpenXR layer, movement input, Vulkan HUD and local IPC. |
| `openvr-driver/` | Production SteamVR treadmill driver. |
| `replacement/` | Experimental candidates; not installed by the standard launcher. |
| `scripts/` | Release checks and validation; one-off recording and simulation tools are in `scripts/dev/`. |
| `docs/` | Hardware, architecture, API and validation references. |
| `udev/` | Production Linux USB and virtual gamepad access rules. |
| `licenses/` | Third-party notices distributed with the relevant components. |
| `.github/` | CI configuration. |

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
