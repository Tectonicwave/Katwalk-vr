# KAT Walk for Linux

A Linux desktop controller for KAT Walk treadmills, with SteamVR and OpenXR integration. Configure movement, check sensor status and keep track of local walking activity.

**[Download the latest AppImage release](https://github.com/Tectonicwave/Katwalk-vr/releases/latest)** · [All releases](https://github.com/Tectonicwave/Katwalk-vr/releases)

On the release page, download the x86-64 AppImage under Assets. Make it executable and open it. Device permissions and separate VR driver setup are described below.

## Unofficial project

This is an independently maintained community application for compatibility with documented and observed KAT Walk hardware behaviour. It is not affiliated with, endorsed by, sponsored by, or an official product of KAT VR. KAT, KAT Walk and KAT VR are trademarks of their respective owners and are used only to identify compatible hardware.

## Screenshots

![Home dashboard showing sensor readiness and daily activity](docs/images/dashboard.png)

| Game library | Movement settings |
| --- | --- |
| ![Installed Steam games with cover art](docs/images/library.png) | ![Walking pace and movement profile controls](docs/images/settings.png) |

![Public KAT game catalogue showing supported game categories and artwork](docs/images/community.png)

## What it does

- Reads body and shoe sensors, battery estimates and report rates.
- Provides movement profiles, per-game settings and shoe calibration.
- Supports SteamVR/OpenVR, OpenXR and an OpenXR wrist HUD.
- Selects VR, virtual gamepad, or safe neutral routing automatically per running game, with explicit launcher overrides.
- Keeps local walk history and estimates steps, distance and calories.
- Provides optional read-only account statistics, guest community listings and GitHub release checks.

## Supported hardware

KAT Walk C2 and C2+ receiver families only. Core 3 is not supported yet. Hardware and game compatibility vary; see the [hardware notes](docs/HARDWARE.md) for supported USB IDs and limitations.

## Requirements

Rust 1.95 or newer, a C++20 compiler, GNU Make, Bash 5.1 or newer, Cairo and the Linux desktop development libraries listed below. Vulkan headers are required for the OpenXR layer, even when the HUD is disabled. Install Rust using [rustup](https://rustup.rs/) if your distribution's version is too old.

## Build and run

Download the source from [Releases](https://github.com/Tectonicwave/Katwalk-vr/releases) or clone it into a permanent directory before registering the drivers.

```sh
git clone https://github.com/Tectonicwave/Katwalk-vr.git
cd Katwalk-vr
```

### Fedora

```sh
sudo dnf install git gcc gcc-c++ make pkgconf-pkg-config bash \
  cairo-devel vulkan-headers libX11-devel libXcursor-devel libXi-devel \
  libXrandr-devel libXinerama-devel libxkbcommon-devel libxkbcommon-x11-devel \
  wayland-devel libglvnd-devel fontconfig-devel curl coreutils util-linux \
  python3 usbutils kmod
```

On Bazzite or Fedora Atomic, build inside a Fedora Distrobox matching the host release. For Fedora 45:

```sh
distrobox create --name katwalk-build --image registry.fedoraproject.org/fedora:45
distrobox enter katwalk-build
```

Install the Fedora packages and Rust inside the container. Build in the shared home directory and exit the container for device permissions, VR registration and launching. Host runtime libraries must also be available. Alternatively, layer missing packages with `rpm-ostree install` and reboot.

### Ubuntu / Debian

```sh
sudo apt update
sudo apt install git build-essential pkg-config bash libcairo2-dev \
  libvulkan-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev \
  libxinerama-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libgl1-mesa-dev libegl1-mesa-dev libfontconfig1-dev curl coreutils \
  util-linux python3 usbutils kmod
```

Optional calibration audio uses `pw-play` (Fedora: `pipewire-utils`; Ubuntu/Debian: `pipewire-bin`). Install `zenity` or `kdialog` for file dialogs and `fontconfig` for system font discovery.

### Build

From the project directory:

```sh
cargo build --locked --release --manifest-path native-ui/Cargo.toml
make -C cpp-native -j3
make -C openxr-driver
make -C openvr-driver
```

The desktop controller, native C++ tools and OpenVR driver can be built without Vulkan headers by omitting `make -C openxr-driver`. The `./install-vr` convenience installer still requires the OpenXR layer; for OpenVR-only registration, use `./openvr-driver/install.sh` from the host after building that driver.

Set up device permissions below before launching. Close SteamVR and VR games before running:

```sh
./install-vr
./run
```

The installer registers the OpenXR layer and detects SteamVR in standard native Steam directories. Other layouts may require manual registration. It does not change the selected headset runtime.

Install the virtual gamepad uinput rule below before using automatic mode: the launcher keeps the gamepad adapter ready and routes movement to it for catalogued gamepad games. Wake the direction sensor and both shoes, then recenter while facing forward. Use Movement to adjust pace and direction for your games. `./run` (or `./run --auto`) chooses VR when the game loads an OpenXR/OpenVR input API, the virtual gamepad for a catalogued gamepad title, and neutral VR output for an unverified game until its input API is observed. Force either path with `./run --vr` or `./run --gamepad`. The modes are mutually exclusive; VR and gamepad consumers reject frames marked for the other route.

At startup and during operation, the desktop controller rescans installed Steam games for SteamVR `actions.json` manifests and `.vrmanifest` references, generates per-game treadmill bindings, and updates generator-owned entries in the source driver profile. It prefers a clear left-hand 2D movement action, can use a strong scalar action fallback, understands movement labels in multiple languages, and removes stale automatic entries when a profile no longer qualifies. Existing profile entries, user bindings and non-owned files are preserved. Local community profiles can be added as versioned JSON under `~/.config/katwalk/compatibility/` (see the [compatibility notes](docs/README.md#automatic-bindings-and-compatibility)). OpenXR movement interception is path-based and generic. Generated, inferred or fallback bindings are not proof of in-game compatibility; check the Game Library status and verify movement in each title after restarting SteamVR.

The Updates panel checks GitHub for stable releases at startup and periodically. On a writable, user-owned AppImage, choose **Download and restart** to download and verify the new image before replacing the existing file. Stop walking, finish calibration and close VR games before updating. Source builds link to the release page. Updates are never installed without your approval.

Guided auto-calibration now fits the user's optical shoe motion and, where supported by the captured gait, cadence-assisted pace and personalised sprint recognition. Learned settings are accepted only after replay validation; if the capture is ambiguous, the app may reject calibration and leave settings unchanged. These are joystick-control estimates, not independently measured physical speed. Manual tuning remains available. Changing the sprint threshold or other settings that affect its learned inputs returns sprint detection to the manual threshold model.

## Device permissions and troubleshooting

Install the USB access rule on the host:

```sh
sudo install -m644 udev/70-katvr.rules /etc/udev/rules.d/70-katvr.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw
sudo udevadm trigger --subsystem-match=usb
```

For virtual gamepad output (used by automatic mode for catalogued gamepad games):

```sh
sudo install -m644 udev/71-katvr-uinput.rules /etc/udev/rules.d/71-katvr-uinput.rules
sudo udevadm control --reload-rules
sudo modprobe uinput
sudo udevadm trigger --subsystem-match=misc --sysname-match=uinput
```

Reconnect the receiver if permissions do not update. Close other treadmill controllers. Run as your normal desktop user, not root. The rules grant local-session access through logind; on systems without logind, arrange a narrowly scoped device ACL. Do not make all HID devices world-writable.

If movement is unavailable, distinguish these conditions in the Devices page:

- **Receiver absent:** check the USB connection and `lsusb` for vendor ID `c4f4`.
- **Receiver visible but access denied:** check the host udev rules and permissions on the matching hidraw device.
- **Receiver open but sensors unidentified:** wake the direction sensor and both shoes, and allow their identification reports to arrive.
- **Sensors identified but no fresh motion reports:** check individual sensor freshness, wake the affected sensor and resolve any disconnection before moving. An identified sensor alone does not establish valid motion.

See the [hardware notes](docs/HARDWARE.md#runtime-states) for more diagnostic states.

Close the app normally or with Ctrl+C from the launcher so the receiver can shut down safely.

## Project layout

| Directory | Contents |
| --- | --- |
| `native-ui/` | Rust desktop controller, movement runtime and local history. |
| `cpp-native/` | Native overlay, gamepad, standalone controller and diagnostics. |
| `openxr-driver/` | OpenXR movement layer and wrist HUD. |
| `openvr-driver/` | SteamVR treadmill driver. |
| `replacement/` | Separate experimental implementations. |
| `scripts/` | Validation tools and development scripts. |
| `docs/` | Documentation and screenshots. |
| `udev/` | USB and gamepad access rules. |
| `licenses/` | Third-party notices. |
| `.github/` | CI configuration. |

## Documentation

See the [documentation index](docs/README.md) for hardware, architecture, protocol, development and testing notes.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for contribution requirements.

## Licence

Original project material covered by the [Noncommercial Community
Licence](LICENSE) is free for noncommercial use, modification and sharing.
Selling the covered software, charging for access or commercially
exploiting it requires separate written permission.

The current development tree also contains separately licensed and inherited
material. See [licensing scope](docs/licensing-scope.md),
[third-party notices](THIRD_PARTY_LICENSES.md) and
[source provenance](docs/source-provenance.md). The new community licence
does not relicense inherited AGPL material, and the full production tree
is not cleared for distribution under the new terms.

This is a source-available project, not an OSI-approved open-source
distribution under the noncommercial terms.
