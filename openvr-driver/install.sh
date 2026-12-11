#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/katwalk" && pwd -P)
[[ -f "$root/bin/linux64/driver_katwalk.so" ]] || {
    echo 'Build the OpenVR driver first: make -C openvr-driver' >&2
    exit 1
}

for steam in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.steam/root"; do
    reg="$steam/steamapps/common/SteamVR/bin/vrpathreg.sh"
    if [[ -x "$reg" ]]; then
        "$reg" adddriver "$root"
        echo 'KAT Walk SteamVR driver registered. Restart SteamVR when safe; check input bindings for the active game.'
        exit 0
    fi
done

echo 'SteamVR installation not found; OpenXR remains usable.' >&2
exit 1
