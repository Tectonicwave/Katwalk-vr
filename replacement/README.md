# Specification-driven replacement candidates

These modules are staged separately from the production application. They are
not an independently cleared release and are not installed by the normal
launcher or build scripts.

| Candidate | Verified status | Remaining work |
| --- | --- | --- |
| [OpenXR loader and input](openxr-loader/README.md) | Loader negotiation, per-instance forwarding and lifecycle; movement packet validation, binding classification and merge mock tests passed. | Full live-runtime compatibility, pose publishing, Vulkan HUD and interaction, integration and release review. |
| [Motion estimator](motion/README.md) | 16 independent offline tests passed. | Raw shoe calibration, contact detection, pace modes, cruise, runtime integration and measured hardware acceptance. |
| HUD | Independent design assignment started; no validated renderer at this checkpoint. | Rendering, interaction, transport and runtime acceptance. |

The source-isolated implementers were instructed to consult behavior
requirements and public API references, not the inherited project implementation.
Their reports and module READMEs document their source basis. This workflow
does not certify legal independence.

The current production tree remains in place. The local original Git metadata
and root AGPL file were removed; inherited licensing obligations remain.
See the [current licensing scope](../docs/licensing-scope.md). See [source provenance](../docs/source-provenance.md),
[native licensing audit](../docs/native-licensing-audit.md), and
[dependency notices](../licenses/rust-linux/README.md).

Create a separate distribution history only after identifying the exact
release tree, reviewing the origin and licensing of every included component,
and validating the replacements. Do not copy the mixed-provenance production
tree into a new root commit and treat that as independence.
