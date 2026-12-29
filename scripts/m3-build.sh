#!/bin/bash
# Preserve the two frozen M1/M2 reference images.
set -euo pipefail
cd "$(dirname "$0")/.."
export PAGEROOST_M3=1
m3=${PAGEROOST_M3_CACHE:-$HOME/.cache/pageroost-m3}
if [[ "$(realpath -m "$m3")" == "$(realpath -m "${PAGEROOST_M2_CACHE:-$HOME/.cache/pageroost-m2}")" ]]; then
    echo "Choose a separate M3 image directory" >&2
    exit 1
fi
PAGEROOST_M2_CACHE="$m3" bash scripts/m2-build.sh
