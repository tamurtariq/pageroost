#!/usr/bin/env bash
# Keep all earlier guests and their measured disk hashes intact.
set -euo pipefail
cd "$(dirname "$0")/.."
cache=${PAGEROOST_M7_CACHE:-$HOME/.cache/pageroost-m7}
for previous in "${PAGEROOST_M1_CACHE:-$HOME/.cache/pageroost-m1}" \
                "${PAGEROOST_M2_CACHE:-$HOME/.cache/pageroost-m2}" \
                "${PAGEROOST_M3_CACHE:-$HOME/.cache/pageroost-m3}"; do
    if [[ "$(realpath -m "$cache")" == "$(realpath -m "$previous")" ]]; then
        echo "Choose a separate M7 cache" >&2
        exit 1
    fi
done
PAGEROOST_M3_CACHE="$cache" bash scripts/m3-build.sh
