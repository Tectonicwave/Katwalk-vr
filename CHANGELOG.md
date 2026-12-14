# Changelog

## Unreleased (0.3.0 development tree)

VERSION and the desktop package identify version 0.3.0. This is a development
entry, not a published release or proof of hardware validation or distribution
clearance.

### Desktop and movement

- Native Linux desktop controller with live body and shoe tracking, per-sensor
  battery estimates and measured sensor update rates.
- Gait-adaptive, classic and responsive movement, per-game configuration and
  individual shoe calibration.
- Optional 250–1000 Hz software output refresh, with real sensor observations
  distinguished from repeated output.
- SteamVR/OpenVR driver, OpenXR movement layer and in-headset HUD, and optional
  Xbox-compatible virtual gamepad output.

### Profile, activity and community

- Local C2-family optical shoe-contact step estimates and active movement time,
  independent of UI refresh and movement tuning. New records use the C2 base
  distance and energy estimates of 0.7 m and 0.072 kcal per estimated step;
  historical records retain their original calculations.
- Local journal with interval recovery, local-only delivery and profile
  milestones. Physical fitness accuracy still requires reference validation.
- Optional sign-in and read-only account statistics; guest game catalogue,
  help, notifications and validated remote artwork with an in-memory cache.
- Local avatar choice and notification read state.
- GitHub stable-release notifications with manual refresh and no automatic
  installation.

### Development

- Session extension interface for bounded delivery adapters and local record
  mapping.
- Public source boundary checks with synthetic fixtures for sensitive
  credentials and private activity transport.
- CI definitions for locked Rust release checking, strict Clippy, automated
  tests, native C++ and VR builds.

See [security policy](SECURITY.md) for data handling and reporting, and
[README](README.md) for installation and current compatibility limitations.
