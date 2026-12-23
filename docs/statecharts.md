# Backend statecharts

These charts describe the state machines enforced by backend types. They are derived from the production transitions and checked by the synthetic replay golden traces where a scenario exists.

## Pose file reader

`PoseConnection` in `native-ui/src/runtime/pose.rs` makes the two invalid combinations (`Open` with a retry deadline, `Closed` with a file) unrepresentable.

```mermaid
stateDiagram-v2
    [*] --> Closed
    Closed --> Open: open owned regular file
    Closed --> Closed: open fails or untrusted [retry_at = now + 250ms]
    Closed --> Closed: retry deadline not reached [no syscall]
    Open --> Open: identity check matches [every 250ms]
    Open --> Closed: identity check fails [unlink, rename, mode, owner, inode]
    Open --> Open: torn snapshot [ignored]
    Open --> Closed: short read or read error [clear sequence state, retry_at = now + 250ms]
```

## Receiver lifecycle

```mermaid
stateDiagram-v2
    [*] --> Searching
    Searching --> Identifying: receiver open and INIT sent
    Searching --> Searching: no device, config error, unsupported PID, INIT write failed [retry]
    Identifying --> Streaming: valid direction and fresh shoes
    Identifying --> Waiting: no valid direction or shoe freshness lost
    Streaming --> Waiting: direction expires or shoe expires
    Streaming --> InvalidOrientation: invalid quaternion
    Waiting --> Streaming: fresh direction and both shoes
    InvalidOrientation --> Identifying: channel reassignment status
    Streaming --> Reconnecting: read, poll, or hangup error
    Waiting --> Reconnecting: read, poll, or hangup error
    Reconnecting --> Identifying: receiver reopened and INIT succeeded
    Streaming --> Stopped: shutdown
    Waiting --> Stopped: shutdown
    Identifying --> Stopped: shutdown
    Stopped --> [*]
```

## Movement pace model

`PaceModel` in `native-ui/src/runtime/movement.rs` replaces the floating-point mode comparisons inside the movement pipeline. The serialized settings field remains numeric at the config boundary.

```mermaid
stateDiagram-v2
    [*] --> Legacy: pace_model < 0.5
    [*] --> Gait: 0.5 <= pace_model < 1.5
    [*] --> Responsive: pace_model >= 1.5
    Legacy --> Gait: settings update
    Gait --> Responsive: settings update
    Responsive --> Gait: settings update
    Gait --> Legacy: settings update
    Responsive --> Legacy: settings update
```

## Output mailbox

```mermaid
stateDiagram-v2
    [*] --> Neutral
    Neutral --> Target: submit movement target
    Target --> Target: submit newer target
    Target --> Neutral: neutral() or target expiry
    Neutral --> Neutral: failed neutral write [bounded retry]
    Target --> Neutral: stop [write neutral before exit]
    Neutral --> [*]: worker stop
```

## Calibration capture

`Capture` in `native-ui/src/calibration.rs` owns the active `Run`. `ReceiverPhase` and `calibration_muted` keep game output neutral while a capture runs. `CalibrationLifecycle.tla` models the same phases.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Recording: begin preparation capture
    Recording --> Recording: motion sample [mute output and swallow recenter]
    Recording --> Recording: valid sample collected
    Recording --> Recording: invalid sample rejected
    Recording --> Cancelled: cancel [fault latched]
    Recording --> Reviewing: UI takes run
    Reviewing --> Rejected: fault, no valid samples, or stale baseline
    Reviewing --> Ready: fault-free capture with valid samples
    Ready --> Applied: apply settings [baseline unchanged]
    Ready --> Rejected: baseline changed
    Rejected --> Idle: reset
    Cancelled --> Idle: reset
    Applied --> Idle: reset
```

## Walking haptics

`WalkingHaptics` in `native-ui/src/haptics.rs` owns vibration pulses and the motor-off obligation. Its `Motor` enum represents the motor state: `Off`, `Active { level, until }` and `Stopping { level, retry_at }`. A separate `fault` field latches write errors. `Haptics.tla` models the stop and fault invariants.

```mermaid
stateDiagram-v2
    [*] --> Off
    Off --> Active: alternate real foot contact [activation write succeeds]
    Active --> Stopping: self-stop, intensity change, disconnect, or shutdown [motor-off write fails]
    Active --> Off: pulse expires or motor-off write succeeds
    Off --> Stopping: activation write fails and motor-off write fails
    Stopping --> Off: retry or disconnect motor-off write succeeds
    Stopping --> Stopping: retry motor-off write fails [fault latched]
    Off --> [*]: unsupported receiver or close
```

## Session outbox

`Outbox` in `native-ui/src/session/outbox.rs` stores typed states `Pending`, `InFlight`, `Accepted`, `Uncertain` and `Reconciled`. `Outbox.tla` models one in-flight or uncertain entry, durable claims and reconciliation.

```mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> InFlight: durable claim [no unresolved entry]
    InFlight --> Accepted: transport receipt
    InFlight --> Uncertain: ambiguous result or recovery after reopen
    Uncertain --> Reconciled: explicit reconciliation
    Accepted --> Pending: reset after receipt
    Reconciled --> Pending: reset after receipt
```

## Session journal and fitness observer

The bounded journal in `native-ui/src/session/journal.rs` latches a fault when the queue of 4096 entries is full, drains or discards queued events, and stops only after the queue is empty. `Journal.tla` checks the bound, fault latch and stop drain.

The fitness observer in `native-ui/src/runtime/fitness_observer.rs` keeps a hysteresis score (`grounded` when the score is below zero), arms landing only while ungrounded and stationary, sums active time only for continuous ready and moving gaps, and faults on backwards epochs. `FitnessObserver.tla` checks these transitions.
