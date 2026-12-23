#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
cargo fmt --manifest-path native-ui/Cargo.toml -- --check
cargo clippy --locked --release --all-targets --manifest-path native-ui/Cargo.toml -- -D warnings
cargo test --locked --release --manifest-path native-ui/Cargo.toml
python3 scripts/check-backend-deps.py --self-test
python3 scripts/check-backend-deps.py
python3 scripts/check-no-workaround-markers.py --self-test
python3 scripts/check-no-workaround-markers.py
python3 scripts/check-backend-comments.py --self-test
python3 scripts/check-backend-comments.py
bash scripts/check-public-boundary.sh --self-test
bash scripts/check-public-boundary.sh
python3 scripts/test-validate-fitness.py
make -C cpp-native -j4 all
make -C cpp-native test
make -C openvr-driver test
if [[ -n "${TLA2TOOLS:-}" && -n "${JAVA:-}" ]]; then
  for model in Recenter ReceiverLifecycle SessionTeardown StopStart OutputMailbox CalibrationLifecycle Haptics PoseReader Outbox Journal FitnessObserver; do
    rm -rf "/tmp/tlc-$model"
    "$JAVA" -XX:+UseParallelGC -cp "$TLA2TOOLS" tlc2.TLC \
      -config "verification/$model.cfg" -metadir "/tmp/tlc-$model" -deadlock "verification/$model.tla"
  done
else
  echo "TLC skipped: set JAVA and TLA2TOOLS to run formal checks (CI runs them)."
fi
