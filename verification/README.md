# Formal checks

Synthetic backend models checked with TLC 2.19 (`tla2tools.jar` 1.7.4, Java 21). The JVM and jar are local test tools, not repository dependencies.

```sh
for m in Recenter ReceiverLifecycle SessionTeardown StopStart OutputMailbox CalibrationLifecycle Haptics PoseReader Outbox Journal FitnessObserver; do
  java -cp tla2tools.jar tlc2.TLC -config "$m.cfg" -metadir "/tmp/tlc-$m" -deadlock "$m.tla"
done
```

- `Recenter`: 28 distinct states, `MutedSuppresses` holds for the UI request flag and the pose recenter sequence.
- `ReceiverLifecycle`: 17 distinct states, `SafeOutput` holds.
- `SessionTeardown`: 5 distinct states, neutral output and ordered SLEEP then STOP hold.
- `StopStart`: bounded retry/stop model; `StopNeutral` and `StreamNeedsInit` hold.
- `OutputMailbox`: 13 distinct states, `NeutralBeforeActive`, `StoppedNeutral` and `PendingEventuallyCleared` hold.
- `CalibrationLifecycle`: 114 distinct states, `NeutralWhileMuted`, `AppliedOnlyFromValidCapture` and `FaultLatchedDuringCapture` hold.
- `Haptics`: 12 distinct states, `ActiveImpliesStopPending`, `FaultLatched` and `PulseEventuallyEnds` hold.
- `PoseReader`: 125 distinct states under the bounded sequence/time constraint, `WaitingHasRetry`, `OpenHasNoRetry`, `RetryBounded`, `FreshYawNeedsOpenChangedRecord` and `MismatchCloses` hold.
- `Outbox`: 32 distinct states, `ReceiptMatches`, `AtMostOneUnresolved`, `UnresolvedDurable`, `UncertainOnlyReconciles`, `RecoveryIsUncertain` and `PendingEventuallyClaimed` hold.
- `Journal`: 28 distinct states, `QueueBounded`, `StoppedQueueEmpty`, `FaultLatched`, `EnqueuesOnlyHealthy`, `NoNewFinalizeAfterFault` and `StoppingEventuallyStops` hold.
- `FitnessObserver`: 22,750 distinct states without a state constraint, `GroundedByScore`, `ScoreBounded`, `LandingNeedsArmed`, `FaultLatched`, `BackwardsLatchesFault`, `FaultStopsTracking`, `ActiveBounded`, `ActiveOnlyContinuous` and `LandingEventClears` hold.

The models omit HID parsing, protocol timing and file IPC; the synthetic replay traces cover those paths. CI runs TLC on Java 21 with the pinned tla2tools jar.
