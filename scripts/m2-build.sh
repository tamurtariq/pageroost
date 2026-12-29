#!/bin/bash
# Build a separate coding image without overwriting the M1 reference.
set -euo pipefail
cd "$(dirname "$0")/.."
export PAGEROOST_CACHE=${PAGEROOST_M2_CACHE:-$HOME/.cache/pageroost-m2}
export PAGEROOST_CODING=1
base=${PAGEROOST_M1_CACHE:-$HOME/.cache/pageroost-m1}
if [[ "$(realpath -m "$PAGEROOST_CACHE")" == "$(realpath -m "$base")" ]]; then
    echo "Choose a separate M2 cache" >&2
    exit 1
fi
mkdir -p "$PAGEROOST_CACHE/image"
if [[ -f "$base/fc.tgz" && ! -e "$PAGEROOST_CACHE/fc.tgz" ]]; then
    cp "$base/fc.tgz" "$PAGEROOST_CACHE/"
fi
bash scripts/firecracker.sh
if [[ -f "$base/image/SHA256SUMS" ]]; then
    (cd "$base/image" && sha256sum -c SHA256SUMS)
    cp "$base/image/"{vmlinux,kernel.config} "$PAGEROOST_CACHE/image/"
    bash guest/build.sh --root-only
else
    bash guest/build.sh
fi
cargo build --locked --release -p pageroost
