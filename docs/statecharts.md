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
