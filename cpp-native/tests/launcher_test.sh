#!/usr/bin/env bash
set -euo pipefail

# Test the real launcher with disposable stand-ins, never the hardware runtime.
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
source_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
cp "$source_root/run" "$root/run"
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
output=$(bash "$root/run" 2>&1) || result=$?
[[ "$result" == 1 && "$output" == *'device ownership lock held'* && ! -e "$root/app.ready" && ! -e "$root/overlay.ready" ]]
flock -u 9
exec 9>&-

expect_failure() {
    local expected="$1" needle="$2" result=0 output
    shift 2
    output=$("$@" 2>&1) || result=$?
    if [[ "$result" != "$expected" || "$output" != *"$needle"* ]]; then
        printf 'Expected exit %s and message %s; got exit %s:\n%s\n' "$expected" "$needle" "$result" "$output" >&2
        return 1
    fi
}

# Missing builds must fail before any child starts, with actionable commands.
app="$root/native-ui/target/release/katwalk-ui"
overlay="$root/cpp-native/bin/katwalk-overlay"
mv "$app" "$app.off"
expect_failure 1 'cargo build --locked --release --manifest-path native-ui/Cargo.toml' "$BASH" "$root/run"
mv "$app.off" "$app"
mv "$overlay" "$overlay.off"
expect_failure 1 'Native C++ overlay not built' "$BASH" "$root/run"
mv "$overlay.off" "$overlay"
expect_failure 1 'Gamepad adapter not built' "$BASH" "$root/run" --gamepad
[[ ! -e "$root/app.ready" && ! -e "$root/overlay.ready" ]]

# Missing or incompatible prerequisites must be reported before any child starts.
mkdir "$root/path"
for tool in dirname mkdir env true; do
    ln -s "$(type -P "$tool")" "$root/path/$tool"
done
expect_failure 1 'requires flock (util-linux)' env PATH="$root/path" "$BASH" "$root/run"
ln -s "$(type -P flock)" "$root/path/flock"
rm "$root/path/env"
printf '#!%s\nexit 125\n' "$BASH" > "$root/path/env"
chmod +x "$root/path/env"
expect_failure 1 'requires GNU coreutils env with --default-signal support' env PATH="$root/path" "$BASH" "$root/run"
rm "$root/path/env" "$root/path/flock"
ln -s "$(type -P env)" "$root/path/env"
printf '#!%s\nexit 71\n' "$BASH" > "$root/path/flock"
chmod +x "$root/path/flock"
expect_failure 1 'device ownership lock unavailable:' env PATH="$root/path" "$BASH" "$root/run"
[[ ! -e "$root/app.ready" && ! -e "$root/overlay.ready" ]]

echo "Launcher exit propagation, sibling shutdown, existing-owner refusal and prerequisites: PASS"

# Use the actual installers, with a disposable HOME/data directory and mock registration.
export HOME="$root/home"
export XDG_DATA_HOME="$root/data"
export MOCK_REG_LOG="$root/registration"
mkdir -p "$HOME" "$root/openxr-driver/bin" "$root/openvr-driver"
cp "$source_root/install-vr" "$root/install-vr"
cp "$source_root/openxr-driver/install.sh" "$root/openxr-driver/install.sh"
cp "$source_root/openvr-driver/install.sh" "$root/openvr-driver/install.sh"
manifest="$XDG_DATA_HOME/openxr/1/api_layers/implicit.d/katwalk_locomotion.json"
driver="$root/openvr-driver/katwalk/bin/linux64/driver_katwalk.so"
runtime="$HOME/.local/share/Steam/steamapps/common/SteamVR"

expect_failure 1 'VR installer requires mktemp (GNU coreutils)' env PATH="$root/path" "$BASH" "$root/install-vr"
expect_failure 1 'Build the OpenXR layer first' "$root/install-vr"
expect_failure 1 'OpenVR driver directory missing' "$root/openvr-driver/install.sh"
[[ ! -e "$manifest" && ! -e "$MOCK_REG_LOG" ]]
touch "$root/openxr-driver/bin/libkatwalk_xr_layer.so"
mkdir -p "$runtime/bin" "$(dirname "$driver")"
expect_failure 1 'vrpathreg.sh is missing or not executable' "$root/install-vr"
[[ ! -e "$manifest" && ! -e "$MOCK_REG_LOG" ]]
cat > "$runtime/bin/vrpathreg.sh" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$@" > "$MOCK_REG_LOG"
exit "${MOCK_REG_STATUS:-0}"
EOF
expect_failure 1 'vrpathreg.sh is missing or not executable' "$root/install-vr"
chmod +x "$runtime/bin/vrpathreg.sh"
expect_failure 1 'Build the SteamVR driver first' "$root/install-vr"
expect_failure 1 'Build the OpenVR driver first' "$root/openvr-driver/install.sh"
[[ ! -e "$manifest" && ! -e "$MOCK_REG_LOG" ]]
touch "$driver"
expect_failure 1 'SteamVR driver manifest missing' "$root/install-vr"
expect_failure 1 'OpenVR driver manifest missing' "$root/openvr-driver/install.sh"
cp "$source_root/openvr-driver/katwalk/driver.vrdrivermanifest" "$root/openvr-driver/katwalk/driver.vrdrivermanifest"
chmod -x "$root/openvr-driver/install.sh"
expect_failure 1 'SteamVR installer missing or not executable' "$root/install-vr"
chmod +x "$root/openvr-driver/install.sh"
[[ ! -e "$manifest" && ! -e "$MOCK_REG_LOG" ]]

MOCK_REG_STATUS=23 expect_failure 23 'SteamVR driver registration failed (vrpathreg.sh exit 23)' "$root/openvr-driver/install.sh"
MOCK_REG_STATUS=23 expect_failure 23 'OpenXR layer installed, but SteamVR registration failed' "$root/install-vr"
[[ -f "$manifest" ]]
rm "$MOCK_REG_LOG"
"$root/install-vr"
[[ $(cat "$MOCK_REG_LOG") == $'adddriver\n'"$root/openvr-driver/katwalk" ]]
grep -Fq '"library_path": "./libkatwalk_xr_layer.so"' "$manifest"

# No standard SteamVR installation is a supported OpenXR-only path.
rm "$MOCK_REG_LOG"
mv "$runtime" "$runtime.off"
expect_failure 1 'SteamVR installation not found in standard native Steam locations' "$root/openvr-driver/install.sh"
output=$("$root/install-vr")
[[ "$output" == *'installed OpenXR only'* && ! -e "$MOCK_REG_LOG" ]]

echo "VR installer prerequisites, missing driver/registration, registration failure and OpenXR-only path: PASS"
