#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/katwalk" && pwd -P)

for steam in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.steam/root"; do
    reg="$steam/steamapps/common/SteamVR/bin/vrpathreg.sh"
    if [[ -x "$reg" ]]; then
        "$reg" removedriver "$root"
        echo 'KAT Walk driver unregistered; restart SteamVR to unload.'
        exit 0
    fi
done

echo 'SteamVR installation not found.' >&2
exit 1
