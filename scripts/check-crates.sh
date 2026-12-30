#!/usr/bin/env bash
# Cargo stages the two unpublished dependencies in a temporary local registry.
set -euo pipefail
cd "$(dirname "$0")/.."
packages=(-p pageroost-policy -p pageroost-protocol -p pageroost)
for crate in cli policy protocol; do cmp LICENSE "crates/$crate/LICENSE"; done
cargo publish --locked --dry-run "${packages[@]}"
target=$(cargo metadata --locked --format-version 1 --no-deps |
    python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
packages_dir="$target/package/tmp-crate"
for name in pageroost-policy pageroost-protocol pageroost; do
    base="$name-$version"
    archive="$packages_dir/$base.crate"
    tar tzf "$archive" | grep -Fx "$base/LICENSE"
    tar tzf "$archive" | grep -Fx "$base/README.md"
done
tar tzf "$packages_dir/pageroost-$version.crate" | grep -Fx "pageroost-$version/src/vm/workspace.py"
if tar tzf "$packages_dir/pageroost-$version.crate" | grep -E '(__pycache__|\.pyc$)'; then
    echo 'Python bytecode in CLI archive' >&2
    exit 1
fi
