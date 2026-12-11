# StrideBridge OpenVR candidate

Standalone Linux server driver staged for independent integration. It was authored from the supplied behavioral contract and public Valve driver interfaces; no inherited project driver, tests, configuration, documentation or history were consulted. This is a source-provenance statement, not a clean-room certification.

## Build and offline verification

```sh
make -j2 test
```

Requires a C++20 compiler, GNU make, nm and Valve's public OpenVR driver header. The default SDK include directory points at the supplied header in the project; override with `make SDK=/path/to/openvr/headers`. No SDK source or binaries are copied into this candidate. The staged driver bundle is `build/stridebridge/`. No installation is performed by the build.

Tests use real temporary files below the candidate's build directory, synthetic poses and mock OpenVR interfaces; no VR runtime or device is accessed. Tests cover factory dispatch, missing interface and failed registration, device role and component creation, activation failure, neutralization after an input update error, standby/resume, cleanup, sequence startup/expiry/recovery, source switching, malformed records, hostile file types and paths, pose serialization and invalid tracking, atomic publication and refused output symlink.

## Behavior

The provider registers one controller-class treadmill with the serial `stridebridge-locomotion-1`, type `stridebridge_treadmill` and driver identifier `stridebridge`. The device reports an untracked connected pose with identity quaternions and creates absolute two-sided normalized joystick x/y plus a touch component. Touch means either normalized axis is nonzero.

The input reader checks `$XDG_RUNTIME_DIR/katwalk/input`, `/run/user/<effective uid>/katwalk/input`, then `/tmp/katwalk/input`, in that order. The first present input is authoritative. Unsafe or malformed primary input neutralizes instead of using a lower-priority source. Directories and files are opened without following links, with owner and mode checks; the input must be a single-link regular file of exactly 16 bytes. Record fields are little-endian float x, float y, flags u32 and sequence u32. Nonfinite and out-of-range axes, gamepad bit 31, and conflicting content with unchanged sequence are rejected. Other flags have no assigned meaning in the supplied contract. The first observation establishes a baseline; only a sequence change permits motion. The last changed record expires at 100 ms on a monotonic clock. Errors, standby and source switches require a new observed advance. Runtime input update failures trigger a best-effort neutral update across all components; a runtime that rejects neutral writes cannot be forced to accept them by this driver.

The provider obtains raw HMD tracking through IVRServerDriverHost::GetRawTrackedDevicePoses. It publishes `/tmp/katwalk/poses_openvr` as an exact 168-byte little-endian record. A successful complete write and atomic rename advances the sequence (skipping zero). Head validity at offset 4, head matrix at offset 8, yaw at offset 160. Left validity/matrix at 56/60, right at 108/112, recenter sequence at 164 remain zero. Yaw is clockwise positive from -Z forward, derived from the horizontal projection of the HMD forward axis; unavailable, nonfinite or vertical forward tracking produces an invalid record. Standby and cleanup publish invalid records. The consumer must open the current path per observation and expire unchanged sequences if the driver stops or publication fails. Atomic replacement is intentional and prime confirmed reopen-per-sample compatibility. A publication failure is reported on transition through the optional runtime log and does not interrupt the runtime's frame processing.

## Public sources consulted

- Valve OpenVR SDK header, supplied path `openvr-driver/openvr/headers/openvr_driver.h` (provider, device, input, property and host interfaces; pose structure and enum declarations).
- https://github.com/ValveSoftware/openvr/blob/master/docs/Driver_API_Documentation.md (driver manifest, role, device properties, input profile).
- https://github.com/ValveSoftware/openvr/wiki/Input-Profiles (component paths and input profile schema).

Local transport layouts and path order were supplied by prime. The SDK remains a third-party dependency with its own license; preserve its required notices if distributing. No licensing or history changes are made here.

## Integration limits

The profile intentionally has new identifiers, no inherited icons, legacy bindings, application-specific default bindings or remapping resources. Existing SteamVR bindings may need to be recreated or migrated to the new controller type and paths. The controller profile and manifest have not been loaded by SteamVR. No actual headset, locomotion, game, runtime standby or shutdown test has been performed. Raw HMD poses may use driver-specific tracking origins; live alignment must be verified. Hand poses and recenter publication remain unavailable. A producer writing records in place without a seqlock or atomic replace has no formally guaranteed snapshot consistency; metadata changes during read are rejected, but the supplied input ABI has only one sequence field. The integration should verify producer coherence and consumer stale-record handling. No clean-room certification or claim about the rest of the repository is implied.
