#!/usr/bin/env bash
# Run only on an ephemeral Ubuntu runner with KVM, systemd and passwordless sudo.
set -euo pipefail
cd "$(dirname "$0")/.."
cli=$(realpath -e "${1:?pass the packaged CLI}")
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
"$cli" --version | grep -Fx "pageroost $version ($(git rev-parse HEAD))"
# This compatibility check uses the pinned previous C guest and launcher.
# New runtime and checkpoint checks run on the matching release package.
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 \
    https://github.com/tamurtariq/pageroost/releases/download/v0.1.1/get-pageroost.sh -o "$tmp/get.sh"
echo "bde547697b95634edeff093dff6177f86e75d065d54959fa1ef148994cc50ac8  $tmp/get.sh" | sha256sum -c -
HOME="$tmp" bash "$tmp/get.sh"
cache="$tmp/.cache/pageroost/v0.1.1"
sudo "$cli" doctor --cache "$cache"
sudo "$cli" create qa --cache "$cache" --workspace "$PWD/examples/vector"
trap 'sudo "$cli" destroy qa; rm -rf -- "$tmp"' EXIT
sudo "$cli" build qa
sudo "$cli" test qa | grep -F 'PASS vector length'
sudo "$cli" destroy qa
trap 'rm -rf -- "$tmp"' EXIT
[[ $(sudo "$cli" list --json) == '[]' ]]
