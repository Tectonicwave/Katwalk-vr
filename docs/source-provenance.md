# Source provenance and release gate

Status: **independent licensing not established**. The native application is
substantially rewritten, but changing language, formatting or names does not
establish independent authorship. This record is an engineering inventory, not
a legal clearance opinion.

## Baseline evidence

The original repository is `https://github.com/BBPSBB/katwalk-linux`.
All three original commits identify BBPSBB as the author:

- `e7998959daf89797cc6757537a88fe93f71f42ed`
- `bb216537f3cd910371a1e11639c5574990f19ac5`
- `600fd959276709e1fae1b69a2c6199208fd4fb10`

All three historical licence files and the working root LICENSE have the
same SHA-256:
`20b067f86de375aae6db0f283ab2e65de24d537733b89bd58432c101259d84cf`.
The actual text is AGPLv3, despite the erroneous GPLv3 description in the
historical third-party notices. Preserve this history and attribution.

| Area | Evidence / remaining gate |
| --- | --- |
| OpenXR implementation | The baseline layer contained 1,463 lines. The whitespace-insensitive diff deleted 769 original lines and added 1,812, leaving 694 original lines matched by the diff. This is an inherited implementation, not evidence of a clean-room rewrite. |
| OpenVR implementation | Earlier commits contain an OpenVR driver. Direct comparison of the 166-line historical driver with the current 341-line implementation shows 26 matching nonblank lines in an ordered, whitespace-trimmed comparison. The current transport, pose publisher, component error recovery and standby handling differ materially. Shared SDK declarations, factory signatures, device identifiers and required bindings are not, by themselves, replacement targets. No specific additional nonfunctional copied block was established in this comparison; retain the current implementation unless further evidence identifies one. This is not a rights clearance. |
| Shared frame layout | Retain the binary field order, sizes, flags and paths required for interoperability. Review any retained explanatory prose separately; do not change the ABI to manufacture source differences. |
| Launch and installation | `run`, OpenXR Makefile/install/uninstall scripts and USB rules retain historical material. The original uinput rule is byte-identical. Review these individually. |
| Native device discovery and profile store | `cpp-native/include/common.hpp` and `config.hpp` retain the historical discovery priority and profile schema/defaults. These functional similarities warrant provenance review; they do not alone determine copyright status. |
| Rust/C++ locomotion, decoding and HUD | The Python files were removed, but translation or adaptation remains possible. Prior parity tests intentionally compare legacy behavior. Examine implementation provenance, not just file names. |
| Documentation | The hardware support guide and native receiver protocol document have been newly authored from current native behavior and stored 2F37 input fixtures. The historical packet research is preserved in the baseline Git history. Output commands and accessory interpretation still require independent evidence or permission; a rewritten description does not resolve their provenance. |
| Third-party material | Keep OpenXR, OpenVR, JSON, Kokoro, eSpeak NG, ONNX Runtime and audio-trim notices. Review Rust dependency licences and any asset redistribution separately. |

The release checker and README target `Tectonicwave/Katwalk-vr`. The original
repository address is retained here as provenance, not as an update endpoint.
A different GitHub address does not establish a different rights basis.
No published release or new repository ownership is established by these URLs.

The [native licensing audit](native-licensing-audit.md) records the concrete
native source comparisons, resolved Linux Rust dependency licences and
remaining asset review gates.

## OpenXR replacement acceptance contract

An independent implementer should receive functional requirements and public SDK
documentation, not the inherited implementation. Use the public
[Khronos OpenXR loader specification](https://registry.khronos.org/OpenXR/specs/1.1/loader.html)
and [API registry](https://registry.khronos.org/OpenXR/) as technical references.
The source comparison audit is restricted to reviewers, not implementation
input. A separate chat with instructions not to read inherited source is a
process safeguard, not an enforceable access boundary or proof of legal
independence. The following behavior is
required by the current product:

- Negotiate the public OpenXR loader API correctly and forward unsupported calls
  without altering the application or runtime contract.
- Observe resolved action bindings; inject only fresh treadmill input into the
  intended left-hand movement actions. Preserve unrelated actions and allow the
  original controller to operate when no valid treadmill input exists.
- Publish valid pose information and optional HUD interaction state through a
  documented local transport. Consumers must reject partial, stale or malformed
  records and recover from producer restarts without crashing.
- Use a separate supported Vulkan composition layer for the HUD. Validate the
  runtime's format and image enumeration results, handle session and swapchain
  lifecycle errors, and leave the application frame intact on HUD failure.
- Respect explicit disable settings, mutually exclusive output routes and
  neutralization on shutdown. Avoid modifying the selected OpenXR runtime.

These are product-level requirements, not a claim that the existing source
satisfies every runtime or game. Validate the independent implementation against
public API contracts, mock runtimes, failure cases, the local transport contract
and live tests. Do not copy the old test source; independently author checks
from those requirements and document their origin.

## Replacement staging

New specification-driven candidates are developed under `replacement/` and
are not part of the production build or installation path. Each candidate must
record its implementation references, independent tests and missing
functionality. Reviewers may compare both versions; implementers should not
receive the old source or its expressive implementation details.

## Narrow replacement scope

Do not require replacement solely because a public API name, standard formula,
hardware protocol field, configuration key, binding identifier, file format
or numerical compatibility value matches the historical project. Preserve
these functional contracts, existing user profiles and working runtime behavior.

Prioritize the concrete custom-expression findings: inherited locomotion
control flow in both native implementations; original HUD visual composition;
OpenXR-specific wrist placement, visibility, drag and integration logic where
historical expression remains; inherited setup/launch script expression and
any remaining original prose. New modules and unrelated UI features are not
automatic rewrite targets. Compare actual implementation rather than relying
on matching-line counts.

A full replacement driver is optional where the existing driver has no
identified nonfunctional inherited expression. Independent candidates remain
useful for testing, but installing them solely to reduce source similarity
would risk avoidable compatibility regressions.

Do not substitute a partial loader or standalone rendering demo for the
working application. The release rights gate remains separate from this
engineering prioritization.

## Distribution acceptance

Before publishing under a different licence, record the origin and rights basis
of each distributed source file, documentation file, asset and dependency.
Unresolved inherited material must be independently replaced or separately
licensed by its rights holder. Review the intended non-commercial restrictions
for compatibility with every retained component (including the separate GPLv3
voice authoring tool). Third-party notices must remain where required.

Only after that review should an independent repository history be established
for the verified new distribution. Do not erase the existing working history or
use a new root commit as evidence of independent authorship. Preserve the old
working tree as a provenance record. A release is not cleared by passing
functional tests alone.
