# Native runtime architecture

The Rust desktop app is the normal hardware owner. The optional standalone C++
daemon is mutually exclusive with it. The C++ HUD and VR adapters consume the
published local state; they do not open the receiver.

## Local frame transport

The HUD, pose and laser producers use positioned file writes rather than
writable file mappings. The HUD commits its ending sequence after the pixel
payload; pose and laser records use a single checked write. Readers reject
incomplete frames. File truncation can therefore be handled as an I/O error
instead of a mapped-memory fault.

The fixed-size OpenXR output writers require a user-owned directory and
regular, singly linked, user-owned files that are not writable by other
users. These checks do not make the transport secure against every possible
same-user race.

## Validation

- Rust tests: report decoding, device identity, shutdown, gait calibration,
  settings transactions, battery estimates and output timing.
- C++ tests: receiver commands, device ownership, configuration, recording,
  shared-frame safety and HUD rendering.
- OpenVR/OpenXR tests: movement binding, stale-input rejection, neutralisation
  and runtime lifecycle.

Run the offline test commands in the root README. These tests do not establish
universal game compatibility or replace live hardware validation.
