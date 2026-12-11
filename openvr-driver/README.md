# Native SteamVR / OpenVR output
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
SteamVR after saving/exiting games. The legacy binding maps joystick position
and touch to the legacy left axis; a modern SteamVR Input title may require
binding the treadmill joystick to its movement action once. SteamVR input
merging depends on the game and its bindings. No private SteamVR binary hooks
or controller replacement are used.

OpenXR games use the API layer, including OpenVR applications translated to
OpenXR by compatible bridges. Use `./run --gamepad` for games that accept
ordinary controller input; do not run a second sensor daemon.

Diagnostics: the Device page reports fresh acknowledgements from the runtime
or virtual controller, not a guarantee of in-game avatar motion. The mock
runtime validates property/component creation, registration role, input
updates, stale/invalid input rejection, route exclusivity, standby and cleanup.
Live game acceptance remains required.
