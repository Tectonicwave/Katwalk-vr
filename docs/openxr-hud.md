# OpenXR HUD architecture

The native desktop runtime writes movement and display snapshots under
`/tmp/katwalk`. The C++ HUD producer writes a file-backed header and RGBA pixels;
the OpenXR layer validates that snapshot, creates a Vulkan composition quad,
and writes laser events. The locomotion reader also searches XDG and per-user
runtime directories. OpenVR publishes head poses separately in `poses_openvr`.

The canonical layouts are in [katwalk_shm.h](../openxr-driver/src/katwalk_shm.h).
Input readers reject stale, invalid or conflicting sequences. The HUD frame reader uses positioned reads and validates sequence boundaries before using image data. The VR driver and gamepad adapter use
the same movement transport, with exclusive routing.

See [OpenXR setup](../openxr-driver/README.md) for installation and troubleshooting.
