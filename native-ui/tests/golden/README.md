# Synthetic replay golden traces

All scenarios and traces here are synthetic. They contain no hardware captures.

Regenerate a trace with:

```sh
cargo build --locked --release --manifest-path native-ui/Cargo.toml
./native-ui/target/release/katwalk-ui --replay native-ui/tests/golden/NAME.jsonl \
  --golden native-ui/tests/golden/NAME.trace.jsonl
```

`gait.jsonl`, `recenter.jsonl` and `disconnect_reconnect.jsonl` drive the production sensor, movement, recenter and shutdown pipeline with synthetic HID and headset events. `runtime::replay` requires every input line to state `"synthetic": true`.
