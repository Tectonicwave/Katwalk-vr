# Backend feature map

All replay inputs under `native-ui/src/runtime/golden/` are synthetic. Real-session recordings use `"synthetic": false` and contain no account, serial or personal fields.

| Feature | Headless check |
|---|---|
| HID report decoding, channel roles, truncation, quaternion bounds | `cargo test ... sensors::`; `runtime::receiver_io_safety_tests` |
| Receiver connect, reconnect, INIT failure, seat keepalive, disconnect | `runtime::sensor_rate_tests`; golden `disconnect_reconnect`, `receiver_transitions` |
| Pace models legacy, gait, responsive | golden `pace_legacy`, `pace_gait`, `pace_responsive` |
| Calibrated profile steering and speed scale | golden `calibrated_gait` |
| Sprint threshold and state | golden `sprint`, `pace_responsive`; `runtime::movement::calibrated_tests` |
| Turning and steering | golden `turning`; `runtime::movement::tests` |
| Stopping and expiry | golden `stop`; `runtime::sensor_rate_tests` |
| Recenter UI and OpenXR, muted/no-headset preservation | golden `recenter`; `runtime::recenter_tests` |
| Output worker, neutral barrier, file recovery and security | `runtime::output` tests; `runtime::shared_input_write_safety_tests` |
| Fitness observation and charging boundary | `runtime::sensor_rate_tests::invariant_properties` |
| Session journal, outbox, validation and recording | `cargo test ... session::`; `python3 scripts/test-validate-fitness.py` |
| Calibration capture, fit and replay | `cargo test ... calibration::` |
| C++ HID/capture/vibration tools and shared safety primitives | `make -C cpp-native test` |
| OpenXR input merge, HUD frame and swapchain policies | `make -C openxr-driver test test-vulkan` |
| OpenVR driver ABI and symbols | `make -C openvr-driver test` |
| Receiver lifecycle and recenter state models | `verification/ReceiverLifecycle.tla`, `verification/Recenter.tla` |
| Session teardown and stop/start state models | `verification/SessionTeardown.tla`, `verification/StopStart.tla` |
| Output mailbox and vibration stop obligation models | `verification/OutputMailbox.tla`, `verification/Haptics.tla` |
| Calibration capture and apply model | `verification/CalibrationLifecycle.tla` |
| Pose reader open, retry and identity model | `verification/PoseReader.tla` |
| Outbox delivery, acknowledgement and reconciliation model | `verification/Outbox.tla` |
| Journal queue bound, fault latch and stop drain model | `verification/Journal.tla` |
| Fitness observer shoe hysteresis, gaps and backwards-time model | `verification/FitnessObserver.tla` |
| Deterministic injected-clock fault simulation | `runtime::replay::tests::fault_simulation_is_deterministic_and_preserves_neutral_invariants`; `katwalk-ui --simulate <seed> [steps]` |
| Backend crate boundary and forbidden UI dependencies | `python3 scripts/check-backend-deps.py` |
| Public source boundary and workaround marker policy | `bash scripts/check-public-boundary.sh`; `python3 scripts/check-no-workaround-markers.py` |

Golden traces are compared by `runtime::replay::tests::synthetic_scenarios_match_golden_traces`.
