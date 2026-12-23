# Formal checks

Synthetic backend models checked with TLC 2.19 (`tla2tools.jar`, Java 21). The JVM and jar are local test tools, not repository dependencies.

```sh
java -cp tla2tools.jar tlc2.TLC -config Recenter.cfg -deadlock Recenter.tla
java -cp tla2tools.jar tlc2.TLC -config ReceiverLifecycle.cfg -deadlock ReceiverLifecycle.tla
```

- `Recenter`: 28 distinct states, no property violation. Muting suppresses recenter and preserves pending UI/file requests; calibration can toggle muted after an earlier recenter.
- `ReceiverLifecycle`: 17 distinct states, no SafeOutput violation. Output is non-neutral only while streaming with an open receiver and fresh direction plus both shoes; waiting can resume streaming, and disconnect, waiting and invalid orientation force neutral output.

`Recenter` models request state and muting; it does not model file-system timing or UI rendering. `ReceiverLifecycle` models session phases and output neutrality; it does not model HID byte parsing or stop/start protocol timing. Session teardown is exercised by the synthetic replay trace and unit teardown tests rather than a separate TLA+ model.
