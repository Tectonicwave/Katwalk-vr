# Standalone HUD renderer

An original candidate dashboard using Cairo through its installed Python binding.
The renderer has no production app import or explicit filesystem access,
window or VR session. Cairo's font backend accesses installed fonts. No fonts or
other assets are bundled.

API: import hud from this directory. Construct an immutable State and call
render(state, font_family="Noto Sans") to obtain 622592 bytes: 512 by 304 pixels,
four bytes per pixel in straight RGBA order, top row first, no padding, alpha
255 throughout. The caller supplies an installed font family; Cairo's toy font
API resolves it through the system font backend. Determinism is scoped to the
same input, font and rasterizer environment, not cross-machine pixel identity.

Input is display-ready telemetry, not raw hardware data. Heading is degrees
clockwise from the caller's calibrated reference (up on dial); speed is m/s,
cadence is steps/minute, battery and deadzone are percent, reporting rate is Hz,
speed gain is dimensionless, distance setting is metres. The display never
derives physical values or guesses thresholds. Missing, negative or nonfinite
measurements show --; battery/deadzone outside 0–100 also show --. A disconnected
state hides motion telemetry and forces the three sensors offline. Calibration
shows a heading if available, hides speed/cadence, and disables adjustment
buttons. Offline/stale sensors suppress battery and rate. The caller determines
freshness, mode and unit conversions.

buttons(state) defines the shared layout and enabled states; hit_test(state,x,y)
returns a proposed Action or None. Coordinates are top-left origin pixels;
rectangles are half-open. The three minus/plus controls request changes to speed
gain, deadzone and distance. Lock disables adjustment actions while leaving
unlock available in Ready mode; disconnected/calibrating disable all adjustments
and lock changes. Navigation remains available. The selected tab is supplied by
the caller. Motion shows the original heading and motion overview; Devices
shows a full-width sensor table with battery bars; Settings explains the
controls and current lock/readiness status. All three retain the same controls
and navigation geometry. Only the selected page's upper content changes.
No control changes any settings directly. There are no assumed increments,
bounds, persistence, navigation routing, calibration action, or hardware writes.
The eventual controller must validate action authorization, values and device
state again at execution. Navigation actions require the caller to update Page.

## File transport

`transport.py` implements the independently supplied little-endian wire
contract, without importing production code. The frame is exactly 622668 bytes:

| Offset | Type | Meaning |
| --- | --- | --- |
| 0 | u32 | Starting sequence |
| 4 | u32 | Width, 512 |
| 8 | u32 | Height, 304 |
| 12 | u32 | Visible, 0 or 1 |
| 16 | u32 | Anchor, 0 off, 1 left grip, 2 right grip, 3 view |
| 20 | f32 | Positive finite panel width in metres |
| 24 | 12 f32 | Row-major 3x4 rigid transform |
| 72 | u32 | Ending sequence |
| 76 | 622592 bytes | Top-down straight RGBA8, no row padding |

`publish_frame(directory, name, placement, pixels)` returns the new sequence.
Visibility and anchor are independent fields; the consumer must decide how Off
affects visibility. Placement requires a finite translation and a proper
orthonormal rotation, with a numerical tolerance of 1e-4 on row dot products
and determinant, also checked after encoding to float32. No physical placement
defaults besides identity transform are assumed.

The publisher uses positional writes: starting sequence first, metadata and
pixels next, ending sequence last. A nonzero u32 sequence advances from the
existing start (or end if start is zero), skips zero at wrap and skips an
existing end marker to avoid falsely completing an interrupted publication.
`read_frame(directory, name)` returns a validated Frame or None for a missing
or incomplete frame. It reads the start before the snapshot, checks both
markers, then rechecks end and start after the payload. A cooperating writer
and reader use nonblocking exclusive/shared flock on the same inode. A busy
lock raises BlockingIOError; callers may retry on their next tick. Malformed
complete metadata and unexpected file sizes raise ValueError. Interrupted
publications with mismatched markers remain unreadable until a new publication.
No mmap, checksum, fsync/power-loss durability or multi-file transaction is
provided. The sequence protocol assumes the producer obeys write ordering;
flock gives stronger consistency only among cooperating processes.

Paths are supplied by the caller, with no live-path defaults. The directory
must already exist, have mode 0700 and be owned by the effective user. Every
absolute path component is opened relative to a directory descriptor without
following symlinks; dot, dot-dot and empty components are rejected. File names
are single components. Existing files must be single-link regular files owned
by the user with mode 0600; symlinks, hardlinks, FIFOs and broad permissions are
rejected. New files are created exclusively with mode 0600. File operations
use the verified descriptors, not mmap or truncation on open. This assumes a
trusted caller and private directory; it is not isolation from other programs
running under the same effective user.

## Interaction transport

The input record is exactly 24 bytes, packed as LE u32 sequence, u32 event
(0 move, 1 down, 2 up), u32 button (0 trigger, 1 grip), f32 x, f32 y, u32
on_panel (0 or 1). Coordinates use the existing top-left pixel convention.
Invalid enums, zero sequences, nonfinite coordinates and invalid booleans are
rejected. Out-of-bounds finite coordinates cannot hit a button.

`publish_interaction(directory, name, record)` is an optional single-producer
adapter: it validates advancing sequence, writes a complete private temporary
file in the verified directory and atomically renames it into place.
`read_interaction` reads and validates a stable record (None for missing/empty);
if the file is replaced during descriptor checks, BlockingIOError signals retry.
Other producers must also use atomic complete-record publication; the 24-byte
format has no second marker and a reader cannot prove consistency of arbitrary
concurrent in-place writes. Neither adapter provides a queue or acknowledgement.

`InteractionGate.consume(state, record)` proposes an Action once for a fresh
DOWN on an enabled button. It tracks trigger and grip independently, ignores
MOVE and duplicates/older serials, releases on fresh UP anywhere, and latches
even an off-panel or disabled DOWN until UP. Sequence freshness is modulo u32
with a half-range comparison and zero excluded. Use
`InteractionGate(baseline=existing_record)` when attaching to a previously
published record to avoid replaying it. For an existing stream, the caller
must establish known released buttons/session state before enabling controls:
one record cannot reconstruct both buttons' prior states. A missed UP can
leave a button latched until the next observed UP; the eventual live transport
must ensure edge delivery or explicitly resynchronize on session changes.
No adapter or gate directly modifies settings, selects tabs or accesses hardware.

Dependencies: Python 3.10+ (union annotations), installed Pycairo and its Cairo
runtime/font backend. Tested with Python 3.15.2, Pycairo 1.28.0, Cairo 1.18.6.
Cairo development headers and cached Rust font/raster
crates were absent; the installed Pycairo module was selected to use Cairo's
public drawing API without an installation. Noto Sans is an example system font,
not a bundled asset. The caller may choose another installed font.

Sources consulted:
- User-supplied behavior requirements only for project-specific behavior.
- Follow-up wire layout supplied in the task; transport uses Python standard
  library struct, os, stat, fcntl, contextlib, secrets and math interfaces.
- https://pycairo.readthedocs.io/en/latest/reference/context.html (drawing/text API)
- https://pycairo.readthedocs.io/en/latest/reference/surfaces.html (image surface/data)
- https://pycairo.readthedocs.io/en/latest/reference/enums.html (format)
- https://www.cairographics.org/manual-1.17.2/cairo-Image-Surfaces.html
  (native-endian ARGB32 and premultiplied alpha).

No project source, documentation, tests, history or assets were consulted. Layout,
data model, colors and interaction geometry were authored from the requirements.
This is not a clean-room certification or license determination.

Run in this directory with an already installed Pycairo:
    python3 -m unittest -v

The transport tests create only unique temporary directories. No live paths
are accessed. No installation, deployment, production integration, hardware
calibration, VR display test, or live control validation has been performed.
Remaining work includes external reader/writer interoperability, scheduling,
watchdogs, session synchronization, reliable edge delivery, settings validation
and execution, navigation state management, and VR placement validation.
