# Documentation

- [Hardware and device lifecycle](HARDWARE.md): supported receivers, device access, sensor states and diagnostics.
- [C2 / plusE protocol](PLUSE-PROTOCOL.md): observed HID frames, field offsets and command limits.
- [Native architecture](native-architecture.md): production components, process ownership, IPC and persistence.
- [OpenXR wrist HUD](openxr-hud.md): rendering, shared frame layout, placement and diagnosis.
- [Session extension API](session-extension-api.md): immutable local records, mapping, local-only delivery and recovery.
- [Gateway fitness parity](gateway-fitness-parity.md): evidence for C2 optical estimates and remaining reference checks.
- [Gateway UI parity](gateway-ui-parity.md): reference features, current limits and release acceptance.
- [Fitness validation](fitness-validation.md): read-only local recording and comparison with independent reference counts.

## Component guides

- [Native C++ components](../cpp-native/README.md): build targets, ownership and diagnostics.
- [OpenXR driver](../openxr-driver/README.md): layer installation, input and HUD.
- [OpenVR driver](../openvr-driver/README.md): SteamVR driver and registration.
- [Experimental components](../replacement/README.md): separate candidate implementations and their guides.
- [Development scripts](../scripts/dev/README.md): recording and simulation tools.
- [Security policy](../SECURITY.md): reporting, local storage and network access.
- [Contributing](../CONTRIBUTING.md): contribution requirements.
- [Changelog](../CHANGELOG.md): development and release changes.
- [Project README](../README.md): installation, requirements, features and licensing.

The root README also refers to licensing-scope and source-provenance documents
that are not present. Distribution review is still required.
