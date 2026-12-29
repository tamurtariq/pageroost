#!/usr/bin/env bash
# Build the matching one-shot supervisor without touching the M7 target tree.
set -euo pipefail
cd "$(dirname "$0")/.."
cache=${PAGEROOST_M7_CACHE:-$HOME/.cache/pageroost-m7}
ref=04d34e9af2374785f7f6fd39e307cbd1c9dd2eed
if [[ -e "$cache/pageroost-m6" ]]; then
    echo "M6 already staged. Keeping the existing reference."
    sha256sum "$cache/pageroost-m6"
    exit 0
fi
mkdir -p "$cache"
source_dir=$(mktemp -d "$cache/m6-source.XXXXXXXX")
git archive "$ref" | tar -x -C "$source_dir"
(
    cd "$source_dir"
    cargo build --locked --release -p pageroost --target-dir target
)
ln "$source_dir/target/release/pageroost" "$cache/pageroost-m6"
sha256sum "$cache/pageroost-m6"
