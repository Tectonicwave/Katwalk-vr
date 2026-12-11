# Native licensing audit

This is a source comparison and dependency inventory against the historical
baseline recorded in [source provenance](source-provenance.md), not a legal
opinion or certification of independent authorship.

## First-party comparison findings

| Native implementation | Historical counterpart | Finding |
| --- | --- | --- |
| `cpp-native/src/locomotion.cpp`, `native-ui/src/runtime/movement.rs` | `katwalk/core/fusion.py` | Both native implementations reproduce the quaternion heading calculation, including the two `0.4995 * norm` singularity branches and the same `atan2` terms. The mathematics itself may be functional; the matching implementation requires a provenance review. |
| `cpp-native/src/locomotion.cpp` | `katwalk/core/locomotion.py` | The cruise latch uses the same decision tree (disabled, backward cancellation, forward engage timer). The active-foot selection, alternating-step cadence constants, direction trust factor and profile defaults also match the historical model. New temporal/gait features do not establish independence of this legacy path. |
| `native-ui/src/runtime/movement.rs` | `katwalk/core/locomotion.py` | The Rust estimator adds substantial new gait and steering logic, but retains similar cruise and cadence state transitions. Review separately from the newly developed calibration logic. |
| `cpp-native/src/renderer.cpp`, `cpp-native/src/hud_layout.hpp` | `katwalk/overlay.py` | The native HUD deliberately preserves the old palette, three views, tab geometry, control rectangles and tint calculation. This is concrete retained design expression, not merely wire compatibility. An original HUD design and implementation is needed for an independence claim. |
| `cpp-native/src/tools.cpp`, `cpp-native/include/common.hpp` | `katwalk/configure.py`, `katwalk/io/devices.py` | The setup wizard retains the old role-selection interaction, several literal prompts and saved device schema. The C++ implementation adds strict error/identity checks but is not established as independently authored. |
| `cpp-native/include/config.hpp`, `native-ui/src/store.rs` | `katwalk/config.py`, `katwalk/core/locomotion.py` | The native profile format and default values preserve compatibility. Schema compatibility alone does not settle source expression or authorship; review the migration and settings paths. |
| `cpp-native/src/sensor_decoder.cpp`, `native-ui/src/sensors.rs` | `katwalk/core/parser.py` | Shared wire offsets and values describe hardware behavior. New 2F37 fixtures support dynamic role assignment and recenter detection; older accessory interpretation and command behavior still have historical research dependencies. |
| Local frame transport and recorder | `katwalk/io/driverlink.py`, historical daemon | Current positioned-write safety and error recovery differ from historical writable mappings. The fixed wire schema and recording compatibility are intentionally retained. Review their expression and provenance rather than treating these functional formats as proof of copying. |

The comparisons identify concrete remaining review/replacement targets. They
do not decide whether every individual mathematical expression, data field,
constant or interface is copyrightable. Neither absence of exact text matches
nor a passing test suite establishes a new rights basis.

## Earlier OpenVR history

Do not compare only to HEAD: the first two original commits contain OpenVR
source, configuration, installation scripts and SDK headers. The current
manifest (116 bytes) and SDK header (199942 bytes) match their historical
counterparts exactly. The driver and binding resources also retain historical
counterparts. API-required names and structures must be distinguished from
inherited implementation expression. The current OpenVR source was rechecked directly against the
earlier 166-line implementation (current: 341 lines). The 26 ordered
matching nonblank lines are not an originality metric. The older driver uses
a persistent mapped input, eight axis/button components and minimal lifecycle
handling. The current version uses separate input validation and pose/status
publication, four joystick components, explicit error handling and standby
neutralization. Shared API-required declarations, registration, identity
quaternions and compatibility identifiers do not justify wholesale
replacement. No specific remaining nonfunctional copied block was established
by this recheck. The overall rights question remains unresolved.

The Rust review additionally identified historical command and timing
dependencies in receiver initialization, polling and shutdown, and matching
classic movement control flow including cadence, cruise and directional gain.
The newer gait features and UI do not remove that dependency. Preserve the
existing calibration and profiles while obtaining an independently designed
replacement; physical protocol facts should be backed by independently
recorded observations where practical.

## Rust dependency inventory

The existing `Cargo.lock` resolves 310 registry packages across platforms.
An offline Cargo metadata resolution with the locked Linux target succeeded:

```sh
cargo metadata --offline --locked --format-version 1 \
  --filter-platform x86_64-unknown-linux-gnu \
  --manifest-path native-ui/Cargo.toml
```

The Linux graph contains 199 package nodes including the application itself
(198 registry packages). Every registry package in that graph declares a
licence expression. Most offer permissive licensing alternatives. Particular
attention is required for these entries:

| Package | Manifest licence expression | Action |
| --- | --- | --- |
| `epaint_default_fonts` 0.38.0 | `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0` | Preserve applicable embedded-font notices and terms for binary redistribution. |
| `self_cell` 1.3.0 | `Apache-2.0 OR GPL-2.0-only` | The Apache alternative is available; retain its applicable notices. |
| Unicode data dependencies | Includes `Unicode-3.0` or an additional Unicode licence term | Preserve the applicable data notices. |

This inventory uses package-declared SPDX expressions, not a full SPDX
software bill of materials or verification of every upstream licence file.
111 packages in the all-platform lockfile were not available in the local
source cache; they are outside the successfully resolved Linux graph and
require review before distributing for other platforms.

## Preserved Linux dependency notices

The [Linux Rust notice inventory](../licenses/rust-linux/README.md) maps
all 198 resolved registry packages to licence documents. The collection
contains 159 unique notice texts, deduplicated by SHA-256, including font
licences. Package-root documents missing from the local crate archives
were obtained from the exact repository revisions recorded in Cargo
metadata; their source URLs and hashes are recorded in the inventory.

This collection preserves available texts rather than choosing a licence
alternative or certifying that every obligation has been satisfied.
Release-specific review of embedded notices, system libraries, other
platforms and generated PCM assets remains required.

## Native libraries and generated assets

- Preserve the SDK and vendor notices in `THIRD_PARTY_LICENSES.md` and
  `cpp-native/vendor/NOTICE.md`.
- The optional `katwalk-voicegen` authoring tool links GPLv3 eSpeak NG and
  must not be distributed under a conflicting non-commercial restriction.
  It is not linked into the normal desktop or daemon runtime.
- The desktop embeds eleven PCM voice files. The authoring recipe identifies
  Kokoro v1.0 and the `bf_emma` voice, but this review has not independently
  verified the exact model/voice-bank redistribution terms or generation
  provenance of those eleven files. Their distribution remains a review gate.
- The Cairo-linked overlay and other system-library binary distribution
  obligations require a separate release-specific review.

## Conclusion

The existing AGPL-3.0 distribution remains the applicable baseline pending
replacement or permission. Prior native refactors did not establish clean-room
independence. A new repository root is not a remedy for inherited code. Preserve
the existing history, and use the independent implementation acceptance
contract in `source-provenance.md` before clearing a different distribution.
