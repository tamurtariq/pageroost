#!/usr/bin/env bash
# Start the selected M4 preset with the existing M3 coding image.
set -euo pipefail
cd "$(dirname "$0")/.."
slot=${1:-m1}
if (( $# > 1 )) || [[ "$slot" != m1 && "$slot" != m2 ]]; then
    echo "usage: bash scripts/m4-session.sh [m1|m2]" >&2
    exit 2
fi
cli="${CARGO_TARGET_DIR:-target}/release/pageroost"
cache="${PAGEROOST_M3_CACHE:-$HOME/.cache/pageroost-m3}"
if [[ ! -x "$cli" || ! -f "$cache/image/SHA256SUMS" ]]; then
    echo "Build the coding image and CLI with bash scripts/m3-build.sh first." >&2
    exit 1
fi
elevate=()
if (( EUID != 0 )); then
    elevate=(sudo)
fi
exec "${elevate[@]}" "$cli" create --profile offline-coding-v1 --id "$slot" \
    --cache "$cache" --mode reporting --policy adaptive --max-balloon-mib 832 --idle-ms 5000
