#!/usr/bin/env bash
set -euo pipefail

if ! type -P dirname >/dev/null; then
    echo 'OpenVR installer requires dirname (GNU coreutils); install it and retry.' >&2
    exit 1
fi
script_dir=$(dirname -- "${BASH_SOURCE[0]}")
if [[ ! -d "$script_dir/katwalk" ]]; then
    echo 'OpenVR driver directory missing: openvr-driver/katwalk. Restore the source tree and build with: make -C openvr-driver' >&2
    exit 1
fi
root=$(cd -- "$script_dir/katwalk" && pwd -P)
[[ -f "$root/bin/linux64/driver_katwalk.so" ]] || {
    echo 'Build the OpenVR driver first: make -C openvr-driver' >&2
    exit 1
}
if [[ ! -f "$root/driver.vrdrivermanifest" ]]; then
    echo 'OpenVR driver manifest missing: openvr-driver/katwalk/driver.vrdrivermanifest. Restore the source tree.' >&2
    exit 1
fi

: "${HOME:?HOME must be set to locate SteamVR}"
steamvr_dir=
for steam in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.steam/root"; do
    runtime="$steam/steamapps/common/SteamVR"
    reg="$runtime/bin/vrpathreg.sh"
    if [[ -f "$reg" && -x "$reg" ]]; then
        if "$reg" adddriver "$root"; then
            :
        else
            status=$?
            echo "SteamVR driver registration failed (vrpathreg.sh exit $status): $root" >&2
            exit "$status"
        fi
        echo 'KAT Walk SteamVR driver registered. Restart SteamVR when safe; check input bindings for the active game.'
        exit 0
    fi
    if [[ -d "$runtime" ]]; then
        steamvr_dir="$runtime"
    fi
done

if [[ -n "$steamvr_dir" ]]; then
    echo "SteamVR found at $steamvr_dir, but bin/vrpathreg.sh is missing or not executable. Repair SteamVR and retry." >&2
else
    echo 'SteamVR installation not found in standard native Steam locations; OpenXR remains usable.' >&2
fi
exit 1
