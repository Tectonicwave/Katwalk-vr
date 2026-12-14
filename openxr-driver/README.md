# OpenXR integration

This component is the adapter between the local treadmill controller and a
game's OpenXR input actions. It also presents the controller's status panel
through Vulkan when the HUD is available.

## Choose an output route

Use this layer for an application that exposes compatible OpenXR movement
bindings. Native OpenVR titles can instead use the SteamVR adapter. The desktop
runtime owns the sensors; do not launch the standalone C++ controller beside
it. Gamepad output is a separate route rather than another input injection
source.

The layer can be loaded in native and Proton applications when the selected
loader discovers its manifest. A loaded layer alone does not establish that a
game accepts treadmill movement.

## Prepare the build

Use a C++20 compiler, GNU Make and Vulkan development headers. The repository
contains the OpenXR SDK headers; their attribution and licensing are in
[third-party notices](../THIRD_PARTY_LICENSES.md).

From the project root:

```sh
make -C openxr-driver
make -C openxr-driver test
make -C openxr-driver test-vulkan
```

The Vulkan policy tests require SDK headers but no headset or active GPU
session. If the Vulkan headers are in a non-default include directory, pass
`VULKAN=/path/to/include`. The shared library is built at
`openxr-driver/bin/libkatwalk_xr_layer.so`. Use `STATIC_STDLIB=1` only when
the corresponding development archives are installed.

Close games before registering a new build. Run `./openxr-driver/install.sh`
to install the per-user library and implicit-layer manifest, or
`./openxr-driver/uninstall.sh` to remove them. These commands do not select or
replace your OpenXR runtime.

## Diagnose input and display

Start the desktop controller and HUD together using the root launcher
(`./run`). Input is accepted only for recognised left-hand movement bindings
with fresh treadmill data. Unrelated actions remain under the game's control.

The input, display and interaction records use the local runtime directory.
Consumers validate frame length, freshness and sequence information; the HUD
uses a separate framebuffer and optional interaction events. See
[HUD architecture](../docs/README.md#openxr-wrist-hud) for the transport details.

Set `DISABLE_KATWALK_XR_LAYER=1` in a game's environment to disable the
integration. Set `KATWALK_NO_HUD=1` to keep input injection without the HUD
or its pose-publishing path. These settings are evaluated at application start.
Use the Device page to check output acknowledgement; a real game test is
still needed to establish avatar movement.

## Source status

The current production layer is a modified historical implementation, with
substantial native safety and input-handling changes. Its regression suite is
not proof of independent authorship. See
[provenance and replacement gates](../docs/source-provenance.md) before
distributing a replacement under different terms.
