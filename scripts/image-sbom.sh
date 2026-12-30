#!/usr/bin/env bash
# Generate an SPDX inventory on the QA runner before any registry login.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 \
    https://github.com/anchore/syft/releases/download/v1.58.0/syft_1.58.0_linux_amd64.tar.gz -o "$tmp/syft.tgz"
echo "8bf6b1b9f1cd0b9eaca595f8f4b45f5d2815850a5b0f78d31fac0023772d24e8  $tmp/syft.tgz" | sha256sum -c -
tar xzf "$tmp/syft.tgz" -C "$tmp" syft
SYFT_CHECK_FOR_APP_UPDATE=false "$tmp/syft" scan "docker:${1:?pass a local image}" -o spdx-json=pageroost.spdx.json
jq -e '.packages | length > 1' pageroost.spdx.json
