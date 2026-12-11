# Motion intent candidate

An independent, dependency-free library candidate for converting two shoe samples and
tracking orientations into bounded movement intent. It contains no device IO and does
not configure or interact with hardware.

## Input and output contract

- All timestamps are Rust Duration values from the same caller-owned monotonic
  origin, including the evaluation time. No wall clock is used.
- Each shoe supplies desired signed body-relative intent, right and forward
  components in [-1, 1], and a contact boolean. These are **not** raw sensor counts,
  measured metres/second or a device protocol. The caller must establish sign,
  scale, contact detection and validity before supplying a sample; omit invalid
  samples. One stationary but valid shoe contributes zero to the mean; one missing
  or stale shoe inhibits motion. Both shoe vectors are averaged before the radial
  deadzone, so opposite intents cancel. Diagonal magnitude saturates at one.
- Direction and headset each supply a quaternion in (x, y, z, w) order rotating
  local axes into a common tracking frame: +X right, +Y up, -Z forward. Their
  horizontal forward projections define yaw; positive yaw turns forward right.
  Finite nonzero quaternions are normalized. A projection magnitude at or below
  1e-9 is rejected as numerically unsuitable for yaw, not a physical threshold.
- Explicit calibration records headset yaw minus direction yaw when the user is
  facing along their body direction. A failed calibration invalidates the previous
  calibration. Recalibrate after a tracking-origin or sensor-frame change.
  Independent head turning changes only the headset-relative representation of
  the movement vector, not the world direction. The body direction sensor must
  actually be independent of the headset for this to work.
- Both output vectors are normalized intent, with Euclidean magnitude <= 1
  (subject to floating-point rounding). World components correspond to +X and
  -Z; headset components are right and forward relative to its current yaw.

## Timing and filtering

Every update requires all four streams to be present, finite/valid, no newer than
the update time and no older than max_sample_age (inclusive). Per-stream timestamps
must never regress, and identical timestamps must contain identical accepted data.
The update clock must not regress. Invalid input immediately clears movement and
cadence and returns a neutral status describing the error. The first valid tick
after initialization, calibration or invalid input establishes a baseline at zero.
If previously accepted samples are already stale at the next evaluation, even
fresh replacements cannot prove continuous coverage; restart the filter from zero.
The caller must evaluate periodically and independently neutralize downstream
output if updates stop. This library cannot act without being called.

Configuration has no defaults: deadzone is a fraction in [0, 1), gain is a
nonnegative finite multiplier, acceleration and deceleration are positive finite
normalized intent units per second, and both time limits are positive durations.
The averaged input magnitude above the radial deadzone is rescaled from zero to
one and multiplied by gain, then saturated. The world-space vector moves along a
straight segment toward the current target, using deceleration while its speed
decreases and acceleration while its speed increases. Time is measured between
evaluation ticks, and each new target is treated as constant during that interval
(zero-order approximation; sub-tick motion cannot be recovered). A reversal is
split at the minimum-speed point along that segment. Valid stationary input ramps
down; invalid input bypasses the filter and neutralizes immediately.

Cadence is an optional instantaneous estimate in alternating contact events per
minute: 60 divided by seconds between consecutive rising contact edges on opposite
feet. Initial contact states are baselines; held contacts are not new events.
Repeated same-foot edges clear the estimate and establish a new reference;
simultaneous or out-of-order cross-foot edges clear ambiguous history. A gap
longer than max_step_interval clears the estimate. The library does not infer
contacts from the movement vector or count unobserved edges between samples.

## Optional pace mapping and cruise

The existing `Motion::new(Config)`, `calibrate`, `update`, and
`Config`, `Input` and `Output` layouts remain unchanged.
`PaceConfig::PROPORTIONAL` is the original proportional mapping, without
sprint or cruise. To opt in, call `set_pace(PaceConfig)`. A successful
configuration change resets movement and cadence and disarms cruise.
An invalid configuration is rejected without changing any state.

The usable input is the radial magnitude of the averaged signed shoe vectors,
clamped to one, with the configured deadzone removed and the remainder
rescaled to [0, 1]. This is a normalized intent, not a speed or a measured
gait. The selectable mappings are:

- `PaceMode::Proportional`: use the usable magnitude unchanged.
- `PaceMode::Fixed { walking_intent }`: use the configured magnitude for
  every nonzero usable input, keeping its signed direction.
- Optional `SprintConfig { threshold, intent }`: at or above the configured
  usable input threshold, raise the mapped magnitude to at least the
  configured sprint intent. This floor cannot reduce a larger proportional
  or fixed walking magnitude. There is no independent gait classifier or
  sprint hysteresis.

The existing gain multiplies the mapped magnitude, which then saturates at
one. A zero gain inhibits all movement. Fixed walking and sprint magnitudes,
and the sprint threshold, must be finite in (0, 1]. There are no physical
pace defaults.

Cruise requires both an optional `CruiseConfig` and an explicit successful
`enable_cruise()` call. Configuration alone never engages cruise.
The configuration specifies an engagement threshold (finite in (0, 1] of
usable input, before gain) and a positive `Duration` on the monotonic clock.
`cruise_state()` reports the state:

| State | Behavior |
| --- | --- |
| Disabled | Live pace mapping only; explicit enable required |
| Armed | Await a qualifying nonzero valid sample |
| Qualifying { since } | Track elapsed time since the first continuously qualifying evaluation |
| Engaged { intent } | Hold the post-gain, saturated magnitude at engagement |

The qualifying timer resets to Armed if a valid nonzero input falls below
the threshold before engagement. Engagement occurs at the first qualifying
evaluation at or after the configured duration. Repeated enable calls do
not restart qualification. Valid repeated samples are accepted only within
the existing freshness window; an unknown coverage gap disarms cruise.
Continuous qualification means observed valid samples and their accepted
freshness intervals, not proof of unobserved physical movement.

Engaged cruise holds the captured magnitude, taking precedence over later
walking/sprint magnitude changes, but follows the current live signed input
direction and body heading. The existing acceleration/deceleration filter
still applies. Any zero usable input (including opposing shoe cancellation
or deadzone entry) or zero mapped output disarms cruise and uses the normal
deceleration to zero. Invalid/stale data, loss of coverage, calibration and
pace changes immediately clear movement and disarm cruise. Cruise never
generates autonomous movement without a nonzero valid direction.
After any disarm, a new explicit enable is necessary, and a zero-input
evaluation while Armed also disarms it.

`cancel_cruise()` disarms the hold but allows the next valid evaluation to
resume live pace through the normal filter. `stop()` clears the internal
motion and cadence immediately, disarms cruise and makes the next valid
evaluation a zero-output baseline. The caller must send neutral downstream
at the stop event and inhibit subsequent input if a persistent stop is
required. Neither command performs device IO.

## Remaining integration and calibration

Physical walk/run/sprint thresholds, sensor scaling, contact extraction,
direction source, freshness budgets and physical speed calibration are intentionally
unspecified. Pace modes are configurable intent mappings; actual gait
classification, physical speed and hardware validation remain unresolved.
Cruise enable/cancel commands and downstream stop/watchdog delivery require
controller integration. This candidate does not claim parity with any existing
app or suitability for hardware use. Test configuration values are synthetic,
not recommended device settings.

The design was derived from the movement behavior requirements, elementary vector
geometry, quaternion rotation algebra (the projected rotated -Z axis), and Rust
standard-library Duration and floating-point operations. No external source text
or inherited app, driver, documentation, tests, Git objects, or dependencies were
consulted. This records the scope of this candidate only, not a certification of
clean-room independence or a licensing determination.

Run offline checks in this directory:
```sh
cargo fmt --check
cargo check --offline --locked
cargo clippy --offline --locked --all-targets -- -D warnings
cargo test --offline --locked
```
