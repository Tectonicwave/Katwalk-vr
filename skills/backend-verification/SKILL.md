---
name: backend-verification
description: Run and verify every katwalk-linux backend feature headlessly using tests, golden replay and formal models.
---

# Backend verification

Work from the repository root. Do not open hardware, SteamVR, a GUI session or a private repository.

## Steps

1. Run the full headless suite:

```sh
bash scripts/verify-backend.sh
```

2. For a focused change, run only the relevant named test and the golden replay:

```sh
cargo test --locked --release --manifest-path native-ui/Cargo.toml <filter>
cargo test --locked --release --manifest-path native-ui/Cargo.toml runtime::replay::tests
```

3. Regenerate a synthetic golden trace only when behavior intentionally changes and the change is a proven bug fix:

```sh
./native-ui/target/release/katwalk-ui --replay \
  native-ui/src/runtime/golden/gait.jsonl --golden /tmp/gait.trace.jsonl
```

Compare `/tmp/gait.trace.jsonl` with the committed `.trace.jsonl` before replacing it. Never edit a trace to silence a failure.

4. Add or extend a scenario under `native-ui/src/runtime/golden/` and register it with its parameters in `native-ui/src/runtime/replay.rs`. Every input line must contain `"synthetic": true`; recorded real sessions contain `"synthetic": false` and only HID bytes, headset yaw, recenter, disconnect and shutdown events.

5. Run formal checks when a state machine or lifecycle changed. CI uses Java 21 and a pinned `tla2tools.jar`; locally set `TLA2TOOLS` and `JAVA`, or run the loop in `verification/README.md`.

## Feature map

The feature-to-check map lives in `docs/verification.md`. Update it when adding a backend feature or test.
