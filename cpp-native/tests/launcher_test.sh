#!/usr/bin/env bash
set -euo pipefail

# Test the real launcher with disposable stand-ins, never the hardware runtime.
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
cp ../run "$root/run"
mkdir -p "$root/native-ui/target/release" "$root/cpp-native/bin"
export XDG_CONFIG_HOME="$root/config"
export MOCK_DIR="$root"

cat > "$root/mock" <<'EOF'
#!/usr/bin/env bash
set -eu

case "$0" in
    */katwalk-ui)
        role=app
        other=overlay
        ;;
    *)
        role=overlay
        other=app
        ;;
esac

trap 'printf "stopped\n" > "$MOCK_DIR/$role.stopped"; exit 0' INT TERM
printf 'ready\n' > "$MOCK_DIR/$role.ready"

while [[ ! -f "$MOCK_DIR/$other.ready" ]]; do
    sleep .01
done

if [[ "${FAIL_ROLE:-}" == "$role" ]]; then
    exit 17
fi
if [[ "${EXIT_ROLE:-}" == "$role" ]]; then
    exit 0
fi

while :; do
    sleep .01
done
EOF

install -m 755 "$root/mock" "$root/native-ui/target/release/katwalk-ui"
install -m 755 "$root/mock" "$root/cpp-native/bin/katwalk-overlay"

run_case() {
    local expected="$1" survivor="$2"
    rm -f "$root/"*.ready "$root/"*.stopped
    local result=0
    timeout --kill-after=2s 8s bash "$root/run" || result=$?
    [[ "$result" == "$expected" && -f "$root/$survivor.stopped" ]]
}

FAIL_ROLE=overlay run_case 17 app
FAIL_ROLE=app run_case 17 overlay
EXIT_ROLE=app run_case 0 overlay

mkdir -p "$XDG_CONFIG_HOME/katwalk"
exec 9>"$XDG_CONFIG_HOME/katwalk/ui.lock"
flock -x 9
rm -f "$root/"*.ready
result=0
bash "$root/run" || result=$?
[[ "$result" == 1 && ! -e "$root/app.ready" && ! -e "$root/overlay.ready" ]]
flock -u 9

echo "Launcher exit propagation, sibling shutdown and existing-owner refusal: PASS"
