# Replacement candidate installer

This Python 3 tool was written for the replacement candidates from the public
Valve and Khronos installation contracts. No inherited installation scripts,
source or tests were consulted. It makes no changes to the source tree, license
files, runtime selection or other installed drivers/layers.

Requirements: Linux x86-64, Python 3, GNU nm (binutils). Sandbox tests additionally
use a C compiler to build nonfunctional shared-library fixtures. Never use sudo.
The tool requires explicit build inputs and an absolute registration executable;
it does not discover Steam installations or silently edit their registry files.

## Commands for later integration

These are documented commands, not commands executed against the user's real
runtime. Run from the replacement directory once both artifacts are reviewed.

```sh
python3 install/candidate_install.py install-openvr \
    --bundle openvr/build/stridebridge \
    --vrpathreg /absolute/path/to/SteamVR/bin/linux64/vrpathreg

python3 install/candidate_install.py uninstall-openvr \
    --vrpathreg /absolute/path/to/SteamVR/bin/linux64/vrpathreg
```

The tool validates the three explicitly named OpenVR bundle files and the
HmdDriverFactory export. It copies those files into
`$XDG_DATA_HOME/stridebridge-candidate/openvr/stridebridge` (or under
`$HOME/.local/share` if XDG_DATA_HOME is absent), then invokes
`vrpathreg adddriver <absolute-installed-bundle>`. Removal uses the same
installed path and `removedriver`. It does not copy arbitrary files from the
bundle or remove unrelated files.

```sh
python3 install/candidate_install.py install-openxr \
    --manifest /absolute/path/to/candidate-implicit-layer.json \
    --library /absolute/path/to/candidate-api-layer.so \
    --layer-name XR_APILAYER_VENDOR_candidate

python3 install/candidate_install.py uninstall-openxr
```

The OpenXR inputs above are placeholders until the actual candidate implicit
layer manifest, library and identity are confirmed. A loader or runtime library
is not an implicit API layer. The manifest must be version 1.0.0, identify the
explicitly provided API layer name, include its disable environment variable
and contain the other required fields. The library must export the negotiation
entry point specified by the manifest (or the standard default). Validation
uses nm without loading the library.

The OpenXR manifest goes to
`$XDG_DATA_HOME/openxr/1/api_layers/implicit.d/stridebridge_candidate.json`.
Its library goes to the adjacent
`$XDG_DATA_HOME/openxr/1/api_layers/stridebridge-candidate/libopenxr_candidate.so`.
The installed manifest points to that library via a relative path; the
original manifest is unchanged and its enable/disable conditions are preserved.
The library is published before the discoverable manifest. On uninstall the
manifest is removed first. The installation assumes a self-contained layer
library whose dependencies are already available through normal loader search.

## Safety and recovery

- All targets are fixed and confined to the user's data directory; an absolute
  XDG_DATA_HOME is required if set. The home-directory fallback is automatic.
- Destination directories must have trusted ownership and no unsafe write bits;
  symlink directories and symlink/nonregular/multiply linked files are refused.
  The path of the explicitly supplied source's parent may be resolved.
- A per-user lock serializes this installer's operations. Each file is written
  to a same-directory temporary file, flushed and published without overwriting
  an existing entry. The code assumes no adversarial concurrent modifications
  by processes running as the same user.
- Ownership receipts list only fixed targets and SHA-256 digests. Existing
  targets cause installation to fail, even if their bytes match. Removal
  validates every present target against its receipt before touching any file
  or registration; missing files are tolerated for interrupted-install recovery.
  Changed files block removal. A missing or invalid receipt causes refusal.
  No recursive deletion is used; directories and unrelated content are left.
- Registration is recorded as attempted before the external call. A failed or
  interrupted adddriver may have modified the registry; the receipt and files
  remain available for explicit uninstall. A failed removedriver retains the
  files and marker. This tool uses only adddriver/removedriver and cannot
  independently establish whether an arbitrary earlier registration of the same
  dedicated path existed, or whether the external utility committed on failure.
- A crash may leave an unpublished temporary file or an interrupted transaction;
  explicit uninstall uses the receipt to remove completed candidate files.
  Manual inspection is required if exact-file checks refuse cleanup.
- The tool does not resolve system dependencies, migrate bindings, install
  third-party notices, or certify the candidates as independently licensable.
  Preserve required notices when packaging or distributing the candidates.

## Sandbox verification

From this directory:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest -v test_candidate_install
```

Tests create temporary homes and data directories, build small shared-library
fixtures, and use an executable fake vrpathreg that records exact arguments
and simulates failures. No real SteamVR/OpenXR runtime, registry, hardware,
or user install paths are used. Actual OpenVR candidate bundle copying and
removal were also exercised using the same fake registration command.

Public references:

- Valve OpenVR driver documentation (registration commands):
  https://github.com/ValveSoftware/openvr/blob/master/docs/Driver_API_Documentation.md
- Khronos OpenXR Loader Design and Operation, sections 4.2.2–4.2.3
  (Linux implicit manifest paths and format):
  https://registry.khronos.org/OpenXR/specs/1.1/loader.html
