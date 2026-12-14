# C2 fitness parity: evidence and acceptance

## Verified managed Gateway 2.4.3 behavior

Static inspection of the installed-client distribution, without executing its
native binaries or reading account records:

- `KAT_WalkC2_Dx.dll` SHA-256 `9beb116d8c25280fb0f4753c1771fb7e56a8c25939f7bdffbd65515498f911fd`.
- `IBizLibrary.dll` SHA-256 `241820764e17bb43f9ae0ef7754a42ae2540515993c44f09aab7bc2b5c78922b`.
- `Home_Form_Walk_C2_Main.timerGDIWalkPaint_Tick` (IL 0xaa–0x22a,
  0x25b–0x3de): individual left/right accepted step transitions, gated by
  native ground/position and device state, movement speed or recent movement
  history, and charging checks. It does not integrate cadence. Native speed
  magnitude greater than 3 classifies running; the units are not established.
- `Receiver_Update_thread_event` (IL 0x5e9–0x70d): active duration uses
  native movement-speed magnitude and sensor readiness; separate walking and
  running duration counters. The managed client uses a 15 ms substitution
  for invalid or large elapsed intervals; Linux does not copy this behavior.
- `DeviceWalkManager` (IL 0x133–0x1d6, 0x34d–0x3d2): combined walking and
  running step count, distance 0.7 metres per step.
- `Games.Get_Today_NotUploaded` (IL 0x200–0x27a) and
  `Get_Month_NotUploaded` (IL 0x200–0x27f): base distance 0.7 m/step,
  base calories steps × 60 × 1.2 / 1000 = 0.072 kcal/step, active hours
  from accumulated milliseconds. These are client estimates, not metabolic
  measurements. Optional heart-rate correction is a different calculation.

## Verified C2-family native optical input

Static driver evidence (not executed):

- KATDriverC2.dll SHA-256 295845c91ac7ba35f8b05c95e34f5988a998d10d58e5b71d8fae0626eb8ff81c.
- KATWalkerBase.dll SHA-256 f0b36d1c6897c6363c92e2a553e1e7f0fc151772638aa570c2dadf770109c0.
- Driver RVAs 0x3170–0x3210 select the optical algorithm for receiver PIDs
  2F37, 3F37 and 3F12. Optical parsing at 0x2360–0x242b reads signed
  little-endian displacements (local report offsets 21/23), quality (26),
  and the signed metadata word (9/10). Displacement scale 59055.1171875;
  elapsed time lower bound 4 ms. No position-mode gate on optical data.
- WalkerBase 0x1ee0–0x1fca and 0x2390–0x23e0: each new sample decrements
  the contact score when quality >=25 and metadata word !=0x4e20
  (raw little-endian bytes 20 4e), increments otherwise, saturates
  [-5,+6], grounded when negative; static displacement magnitude <1e-5.
  Initial score zero. Driver status byte at local offset 8 bit 0 is charging.
- Output-stage processing at 0x2b60 also mutates contact scores. Native
  movement output incorporates configuration scaling, conditional smoothing,
  nonlinear high-speed handling and postprocessing. Exact scheduling and
  final output speed are not independently reconstructed.

## Linux implementation

The receiver now independently tracks integer optical-contact candidates
using the verified input fields and per-report hysteresis. The managed
step latch is approximated by arming on an observed ungrounded static
shoe and accepting a grounded transition with recent optical motion.
Optical displacement / observed elapsed time is a local speed proxy,
not the official native processed moveSpeed. Both shoes and the direction
sensor must be fresh, and both shoe charging flags must be known false.
Observed active time accumulates only between adjacent fresh moving
observations; no missing interval is substituted. No walking/running split
is claimed. Tracking is limited to the C2-family receiver IDs above.

The old idle-marker locomotion implementation is deliberately unchanged.
The fitness path is independent of its cadence, sensitivity, game tuning,
output refresh, and GUI frames. A separate journal worker consumes ordered
nonoverlapping integer events and observed durations. v4 history preserves
exact interval boundaries, integer counts, durations and method provenance;
v1/v2/v3 history remains readable and retains original values. New distance
and calories use 0.7 m/step and 0.072 kcal/step without heart-rate correction.
Queue overflow, invalid intervals and storage errors are surfaced instead
of falling back to cadence. Graceful shutdown drains and flushes after the
receiver stops. No account or ranking uploads.

State JSON exposes fitness_epoch, fitness_generation,
fitness_candidate_transitions [left,right], fitness_active_ms,
fitness_supported, fitness_ready, fitness_grounded, fitness_static and
fitness_sample_epoch_ms. Counters are local estimates since reader start;
they are not official Gateway counters. Source timestamps use a monotonic
clock anchored to the wall clock at reader start.

## Outstanding physical acceptance

The native output-stage classifier and processed movement speed remain
unverified; exact walking/running classification cannot be inferred from
joystick magnitude or raw displacement velocity. The implemented tracker
is an explicitly provisional estimate, not a verified physical or official
step counter. The existing synthetic tests are not matched reference traces.

Use `scripts/validate-fitness.py` and the [fitness validation guide](fitness-validation.md) for
read-only comparison against actual manually counted or Gateway reference
deltas. Include idle, starts/stops, slow/normal/fast walking, shuffles,
same-foot movement, reconnects and missing reports. Compare duration
separately. Only claim parity after actual reference evidence establishes
the step predicate, native speed/time classification and coverage.
Never combine local estimates with server totals.
