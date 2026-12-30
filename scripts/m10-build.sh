#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cache=${PAGEROOST_M10_CACHE:-$HOME/.cache/pageroost-m10}
for old in "${PAGEROOST_M7_CACHE:-$HOME/.cache/pageroost-m7}" "$HOME"/.cache/pageroost-{m0,m8-core,m9}; do
    if [[ "$(realpath -m "$cache")" == "$(realpath -m "$old")" ]]; then
        echo "Use a dedicated M10 cache" >&2
        exit 1
    fi
done
export CARGO_TARGET_DIR="${PAGEROOST_HOST_TARGET:-$cache/target}" PAGEROOST_M10=1
PAGEROOST_M7_CACHE="$cache" bash scripts/m7-build.sh
