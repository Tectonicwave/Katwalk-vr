# Standalone OpenXR loader candidate

This Linux shared library is a staged loader, movement, head-pose and optional
Vulkan VIEW HUD candidate. It is not a drop-in replacement. The candidate's
provisional negotiation name is
`XR_APILAYER_KATWALK_loader_candidate`.

## Build and verify

Run `make test` from this directory. It compiles locally using the existing SDK
headers and loads the candidate into a mock process using dlopen. No OpenXR loader,
runtime, VR device, network or installation is needed. `make` builds the library
alone. The build directory is ignored. The default build does not require Vulkan
headers. Build and test the optional HUD with `make VULKAN_HUD=1 test` in an
environment with unmodified Vulkan SDK headers, using the separate
`build/vulkan` output directory. The integration tests load a fake Vulkan
dispatch library; they never load the actual Vulkan driver.

The test-only shared library is compiled with `KATWALK_TEST_IO` and accepts
the fixture directory and fake Vulkan library from the test executable. The
production-shaped candidate does not accept those overrides. No pose or HUD
test reads or writes the application's actual IPC files.

## Behavior and boundaries

- Negotiate interface version 1 and the mutually supported API version (bounded
  by the SDK's current version). Require the expected structure tags, versions,
  exact sizes and candidate name.
- Forward creation with a shallow copy of the loader-provided structure and its
  chain pointer advanced one link. Preserve all other fields, including the
  loader's instance output storage. Store the downstream lookup per returned handle.
- Resolve our lookup and destroy functions locally for live handles. Intercept
  supported session creation/destruction, sync, scalar/vector action state,
  wait/begin/end frame and event polling functions; forward other names with
  the same handle and preserve downstream errors. This layer
  advertises no extensions or pre-instance functions; lookup requires a live handle.
- Forward destroy through the corresponding handle's downstream lookup. Retain
  the dispatch entry on a failed destroy so the caller can retry; remove it on success.
- Reject null arguments and malformed negotiation/chain metadata. As with ordinary
  C APIs, non-null pointers must address readable/writable storage as applicable.
  The implementation cannot validate arbitrary memory addresses. A downstream
  implementation returning success with a null or duplicate instance violates the
  expected contract and is reported as a runtime error; duplicate live handles
  cannot safely be destroyed to recover.

No deployment, real loader interoperability or full OpenXR conformance has been
tested. The mock deliberately exercises multiple handles to check isolation even
though the loader design currently describes a single outstanding instance.

## Movement

The supplied interoperability contract specifies exactly 16 bytes: little-endian
IEEE-754 float32 X and Y followed by uint32 flags and sequence. Search
`$XDG_RUNTIME_DIR/katwalk/input`, `/run/user/<uid>/katwalk/input`, then
`/tmp/katwalk/input`. Skip missing paths; a present but invalid higher-priority
source blocks fallback. Require a regular file owned by the current UID, reject
final symlinks, require exact length and two matching reads. Reject gamepad bit
31, nonfinite values and axes outside [-1,1]. Double reads reduce torn reads but
cannot guarantee atomic publication without a producer-side synchronization contract.

Each session establishes a baseline and requires a forward sequence advance
within 100 ms before accepting movement. Unsigned wrap is supported; backward
jumps, source changes, bad data and observation gaps over 100 ms require a new
advance. A repeated unchanged packet is usable only for 100 ms after the most
recent observed advance. The record has no producer timestamp; freshness is
measured with a monotonic clock from observed sequence advances, not file mtime.
Snapshot on successful xrSyncActions; failed or unfocused sync clears movement.
For safety, action queries after the 100 ms expiry also pass through even without
a new sync (a deliberate exception to the API's normal sync consistency rule).

An active action must resolve to exactly one bound source with an exact
`/user/hand/left/input/{joystick,thumbstick,trackpad}` path (vector), or its
`/x` or `/y` suffix (scalar). A non-null subaction must be exactly
`/user/hand/left`. Unknown, multiple, opaque or nonmatching bindings, inactive
actions, and failed runtime queries pass through. In particular, a mixed
left/right binding is conservatively rejected even for a left subaction.
Compare axis magnitudes independently; ties retain the controller value.
No other action types are intercepted. The runtime's isActive, lastChangeTime,
changedSinceLastSync and extension-chain data are preserved; synthetic change
metadata is not implemented, so applications relying on that metadata may not
observe synthetic changes correctly. This is not full OpenXR action conformance.

The specification describes enumerated source paths as opaque and intended for
xrGetInputSourceLocalizedName. The requested xrPathToString approach can therefore
fail on conforming runtimes; a successful recognizable path is required before
injection. No compatibility with any particular runtime has been demonstrated.
The offline tests use a temporary input directory under build, deterministic
reader timestamps, and a mock runtime loaded through the actual shared library.

## Head pose

On a successful xrWaitFrame, lazily create identity LOCAL and VIEW reference
spaces for the session. Locate VIEW relative to LOCAL at predictedDisplayTime;
require valid orientation and position bits, finite translation and a finite
near-unit quaternion. Convert to a row-major 3x4 affine matrix. The session
owns the spaces; runtime session/instance destruction also destroys its
children. A partially created LOCAL space is explicitly destroyed if VIEW
creation fails.

Publish to `/tmp/katwalk/poses` using the prime-confirmed 168-byte LE contract:
sequence (0), head valid (4), head matrix (8), left valid (56), left matrix
(60), right valid (108), right matrix (112), yaw degrees (160), recenter
sequence (164). Validity is 0/1. Hand validity and matrices are always zero
because grip tracking is not implemented. Yaw is clockwise-positive looking
right from forward -Z in +Y-up LOCAL coordinates; vertically aligned forward
vectors have undefined yaw and are reported as zero. Recenter increments on
LOCAL reference-space change events when the predicted frame time reaches the
event's changeTime.

Require a same-UID, non-group/world-writable IPC directory and same-UID
regular output file with one link; do not follow final symlinks. Use a
nonblocking advisory writer lock and a checked full positioned write of the
record; preserve existing sequence/recenter counters on first publication and
skip sequence zero at wrap. This is a single-writer protocol, not an atomic
reader/writer synchronization guarantee. Multiple layer processes, abrupt
process death, partial filesystem failure, and consumers that do not validate
sequence progress can leave stale or torn data. Optional publication failures
do not affect game results. The first successful session to publish owns the
record until teardown/stop. Invalidate on failed frame/pose, stopping/loss
events or successful session/instance destruction; no background thread or
watchdog is used. No physical headset validation has been performed.

## Optional Vulkan VIEW HUD

The prime-confirmed HUD contract is `/tmp/katwalk/hud`, 76-byte LE header and
622592 bytes of straight RGBA8 pixels (512x304, top row first). The header
contains start sequence at 0, width at 4, height at 8, visible at 12, anchor
at 16, width in metres at 20, row-major anchor-relative 3x4 matrix at 24,
end sequence at 72. Require the exact size, same-UID regular file, nonzero
matching sequence markers and unchanged header after reading pixels. Reject
invisible records, invalid dimensions, nonfinite/invalid rigid transforms
and all anchors other than VIEW (3). The producer must set start before
writing and end after completing the snapshot. No freshness timestamp is
specified for HUD, so a stable visible record may be reused.

For Vulkan bindings (KHR Vulkan and Vulkan2 share the same SDK structure
type), use the existing standard Vulkan loader only if already loaded.
The candidate creates a private SRGB RGBA8, single-sampled, transfer
destination/color-attachment swapchain only when a valid visible HUD is
needed; color space was not specified, so SRGB is the chosen interpretation.
Unsupported formats or host-coherent staging memory disable the optional HUD.
Handle both swapchain enumeration calls and reject unexpected counts.
Acquire at most one image, wait with zero timeout, and retain the acquired
image across timeouts until it can be waited/released. Do not release an
unwaited image. A hidden record drains a pending acquisition without copying
on an otherwise eligible frame. On upload failure after a successful wait,
attempt release and omit the quad. Do not append until both upload and release
succeed. Submit the staging copy on the application's OpenXR Vulkan queue
within xrEndFrame's required queue synchronization, transition from
COLOR_ATTACHMENT_OPTIMAL to TRANSFER_DST_OPTIMAL and back, and use a fence to
prevent reuse of the staging allocation or command buffer before GPU
completion. Skip a frame when the fence is not ready. Teardown waits for
owned pending GPU work before destroying Vulkan resources and the swapchain;
if retirement cannot be proven, avoid explicit destruction of those resources
and defer to the owning runtime/device teardown. This rare error path is not
hardware-validated.

The overlay is a VIEW-relative, both-eye quad with source-alpha blending and
unpremultiplied alpha. Derive height from the 512:304 aspect ratio. Track
wait/begin frame tickets separately for pipelined frames, require shouldRender,
a matching displayTime, at least one original game layer and a spare layer
within the runtime's maxLayerCount. Copy and append to the layer pointer array;
the application's structures and layer order are untouched. Optional failures
forward the original xrEndFrame arguments exactly once. If the runtime rejects
an augmented frame, propagate that error without retrying xrEndFrame; the
runtime's acceptance cannot be guaranteed without actual interoperability
testing. The HUD performs CPU file reads and may incur driver/runtime work;
nonblocking image waits and fence polling do not guarantee zero added latency.

Not implemented: left/right grip pose tracking, wrist/controller HUD anchors,
laser pointer/events, HUD interaction, non-Vulkan HUD, custom Vulkan loader
namespaces, manifest or deployment integration, full OpenXR conformance.
Offline tests cover binary records, reference-space and pose lifecycle,
recenter and invalidation, HUD swapchain error transitions, mock Vulkan upload
bytes/layout/fence handling, and exactly-once unchanged game forwarding when
the overlay is skipped. The GPU commands have not run on real Vulkan hardware.

## Source record

Implementation and mock authored for this candidate from the public Khronos
[OpenXR Loader - Design and Operation](https://registry.khronos.org/OpenXR/specs/1.1/loader.html)
(release 1.1.65, consulted 2026-12-12, sections 4.1 and 4.3–4.6) and the following
local SDK headers, used without edits. The existing project implementation, prior
revisions, tests and implementation notes were not consulted in this assignment.

Movement sources: supplied 16-byte input and binding interoperability requirements,
Khronos [OpenXR 1.1.65 specification, input and haptics](https://registry.khronos.org/OpenXR/specs/1.1-khr/html/xrspec.html),
and Khronos reference pages for
[xrEnumerateBoundSourcesForAction](https://registry.khronos.org/OpenXR/specs/1.1/man/html/xrEnumerateBoundSourcesForAction.html),
[xrPathToString](https://registry.khronos.org/OpenXR/specs/1.1/man/html/xrPathToString.html),
[xrSyncActions](https://registry.khronos.org/OpenXR/specs/1.1/man/html/xrSyncActions.html),
[XrActionStateVector2f](https://registry.khronos.org/OpenXR/specs/1.1/man/html/XrActionStateVector2f.html)
and [XrActionStateGetInfo](https://registry.khronos.org/OpenXR/specs/1.1/man/html/XrActionStateGetInfo.html),
consulted 2026-12-12 through public reference search results. No inherited
implementation, app/driver tests or Git history was consulted for movement.

Pose/HUD sources: sanitized interoperability layouts from prime, Khronos
[xrLocateSpace](https://registry.khronos.org/OpenXR/specs/1.1/man/html/xrLocateSpace.html),
[LOCAL reference space](https://registry.khronos.org/OpenXR/specs/1.1/man/html/XR_REFERENCE_SPACE_TYPE_LOCAL.html),
[xrWaitFrame](https://registry.khronos.org/OpenXR/specs/1.1/man/html/xrWaitFrame.html),
[xrBeginFrame](https://registry.khronos.org/OpenXR/specs/1.1/man/html/xrBeginFrame.html),
[xrEndFrame](https://registry.khronos.org/OpenXR/specs/1.1/man/html/xrEndFrame.html),
[xrWaitSwapchainImage](https://registry.khronos.org/OpenXR/specs/1.1/man/html/xrWaitSwapchainImage.html),
[Vulkan swapchain image state](https://registry.khronos.org/OpenXR/specs/1.1/man/html/XR_KHR_vulkan_enable-swapchain-image-state.html),
[Vulkan concurrency](https://registry.khronos.org/OpenXR/specs/1.1/man/html/XR_KHR_vulkan_enable-concurrency.html),
and the [Vulkan specification](https://registry.khronos.org/vulkan/specs/latest/html/vkspec.html).
Consulted public reference pages/search results on 2026-12-12. The Vulkan build
used the existing public development headers in the katwalk-safety container
(Vulkan 1.4.341); no inherited implementation, tests or history were consulted.
The Vulkan headers were not copied or modified:
`vulkan.h` SHA-256
`72b952cc6de70ee12d118d3095e80346b42ff01cfc6f2bbb37ec01800eab1da6`,
`vulkan_core.h` SHA-256
`03964df1e28a162285726ec7cf9098e5e0271cb1df21933e7bfef9f6fa08937f`.

Headers under `../../openxr-driver/openxr/headers/` (SDK API 1.1.60):

| Header | SHA-256 |
| --- | --- |
| openxr.h | 7256670705fe2e5edfb4dfb9a093012a23f997013e871db88b7f5ccf74fc82c9 |
| openxr_loader_negotiation.h | 5f9314af738b7cdfd49b7b3b7f19302ae2534d1bf8244162a6f39306c67f26be |
| openxr_platform_defines.h | 21bc8235b2785bdc94d0704ccf5f84926440692588f19f24ff22f60fc387cefd |
| openxr_platform.h | f17e6d752e0065ede9f2a4c8932155acff96462306a2468a67a6ad77484641d8 |

The SDK headers retain their Khronos copyright and Apache-2.0 OR MIT notices.
This source record is not an independent provenance certification or a relicensing
decision. The repository's current licensing remains in place.
