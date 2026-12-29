#!/bin/sh
# Run from the workspace root. Only this transient service gets a delegated subtree.
set -eu
cargo build --locked -p pr-bench
bin=$(realpath "${CARGO_TARGET_DIR:-target}/debug/pr-bench")
exec systemd-run --user --quiet --pipe --wait --collect --same-dir \
  --setenv="PATH=$PATH" -p Delegate=yes -p DelegateSubgroup=observer "$bin" "$@"
