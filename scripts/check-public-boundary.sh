#!/usr/bin/env bash
# Local release hygiene check. No network operations.
set -euo pipefail
root=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
exec python3 "$root/scripts/check-public-boundary.py" "$@"
