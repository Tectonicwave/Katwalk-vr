# Backend crate split migration

The backend and UI now compile as two crates in the `native-ui` package:
- `native-ui/src/lib.rs` builds library crate `katwalk_backend` and owns backend modules: activity, battery, calibration, haptics, output_status, runtime, sensors, session, steam, store, vr_config.
- `native-ui/src/main.rs` builds binary crate `katwalk-ui` and owns UI modules, the launcher/update UI, and UI tests.
- `native-ui/Cargo.toml` declares `[lib]` and `[[bin]]` explicitly.

Packaging or overlay migrations must:
1. Copy `native-ui/src/lib.rs` with the rest of `native-ui/src`; do not package only a binary source tree.
2. Keep the `[lib]` and `[[bin]]` sections when generating a temporary manifest. Dependencies stay in `[dependencies]`; optional dependencies should not duplicate sections.
3. Update extension modules to import backend APIs from `katwalk_backend::...` (or keep the binary root re-export imports in `main.rs`). Modules may no longer declare backend modules again or reach into backend-private items.
4. Include backend tests and binary/UI tests in test runs; `cargo test` now reports one result for the library target and one for the binary target.
5. Keep golden replay resources under `native-ui/src/runtime/golden/` because they are compiled through the library target.
6. Remove any build assumptions that `native-ui/src/main.rs` is the only crate root or that `src/ui_profile/extension.rs` can access `crate::runtime` without the backend crate import in `main.rs`.
