# Source provenance

The production OpenXR and OpenVR components build from the source files in
`openxr-driver/` and `openvr-driver/`. They use the public Khronos and Valve
SDK headers, whose notices are included in
[THIRD_PARTY_LICENSES.md](../THIRD_PARTY_LICENSES.md).

The local Git history starts with an imported project snapshot. It records
subsequent modifications but does not independently establish the origin of
every file in that snapshot. The standalone candidates under
[replacement/](../replacement/README.md) document their implementation
approaches, public references and integration limits. They are not the
production drivers.

Before redistribution, establish the origin and applicable licence of each
component, retain required notices, and satisfy any corresponding source
distribution obligations. Passing build and regression tests is not evidence
of independent authorship or permission to relicense material.

See [licensing scope](licensing-scope.md) for the limits of the project licence.
