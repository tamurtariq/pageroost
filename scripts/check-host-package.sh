#!/usr/bin/env bash
# Run only on an ephemeral Ubuntu runner with KVM, systemd and passwordless sudo.
set -euo pipefail
cd "$(dirname "$0")/.."
cli=$(realpath -e "${1:?pass the packaged CLI}")
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
"$cli" --version | grep -Fx "pageroost $version ($(git rev-parse HEAD))"
# A previous installer supplies the pinned VMM and kernel. Reject its stale
# guest, then rebuild the C runtime at this checkout's revision.
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 \
    https://github.com/tamurtariq/pageroost/releases/download/v0.1.1/get-pageroost.sh -o "$tmp/get.sh"
echo "bde547697b95634edeff093dff6177f86e75d065d54959fa1ef148994cc50ac8  $tmp/get.sh" | sha256sum -c -
HOME="$tmp" bash "$tmp/get.sh"
cache="$tmp/.cache/pageroost/v0.1.1"
if sudo "$cli" doctor --cache "$cache" > "$tmp/old.log"; then
    echo "Unexpectedly accepted a legacy guest" >&2
    exit 1
fi
grep -F 'guest revision missing' "$tmp/old.log"
rustup target add x86_64-unknown-linux-musl
mkdir -p "$tmp/current/image"
cp "$cache/image/"{vmlinux,kernel.config} "$tmp/current/image/"
cp -r "$cache/bin" "$tmp/current/"
cache="$tmp/current"
PAGEROOST_CACHE="$cache" PAGEROOST_RUNTIME=c PAGEROOST_CODING=1 \
    PAGEROOST_WORKSPACES=1 PAGEROOST_M10=1 PAGEROOST_M3=1 bash guest/build.sh --root-only
sudo "$cli" doctor --cache "$cache"
sudo "$cli" create qa --cache "$cache" --workspace "$PWD/examples/vector"
trap 'sudo "$cli" destroy qa; rm -rf -- "$tmp"' EXIT
sudo "$cli" build qa
sudo "$cli" test qa | grep -F 'PASS vector length'
sudo "$cli" destroy qa
trap 'rm -rf -- "$tmp"' EXIT
[[ $(sudo "$cli" list --json) == '[]' ]]
