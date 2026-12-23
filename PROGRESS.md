# Backend finishing progress

## A. Baseline suites
- Rust: 303 passed, 0 failed, 12 ignored (release).
- cpp-native: all tests PASS (24 checks including OpenXR header tests).
- openxr-driver: test + test-vulkan PASS.
- openvr-driver: driver test + HmdDriverFactory symbol PASS.
- B: typed ReceiverPhase enum replaces stall flag and assigns phases matching TLA model; golden replay passes.
- C: backend crate katwalk_backend + binary crate katwalk-ui; compiler enforces pub boundary; 214 lib + 89 bin tests pass; docs/migration.md added.
- D (split runtime.rs/layer.cpp/daemon.cpp/tools.cpp): in progress, not complete.
- E-I: pending after D.
- C2: CI backend dependency boundary check forbids eframe/egui in backend sources.
- D partial: runtime/state.rs, openxr-driver/src/layer_log.hpp, cpp-native/src/state_publisher.hpp split; tools.cpp still unsplit.
