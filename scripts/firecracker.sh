#!/bin/bash
set -euo pipefail
cache=${PAGEROOST_CACHE:-$HOME/.cache/pageroost-m1}
mkdir -p "$cache/bin"
cd "$cache"
version=v1.19.0
digest=400ed33374acad0ab938d0462bfcc4b86a972ea0ae36c8caaab2cf9dc9df5d4a
if [[ ! -f fc.tgz ]] || ! echo "$digest  fc.tgz" | sha256sum -c --status; then
    curl -fsSL --retry 3 "https://github.com/firecracker-microvm/firecracker/releases/download/$version/firecracker-$version-x86_64.tgz" -o fc.tgz
fi
echo "$digest  fc.tgz" | sha256sum -c -
for tool in firecracker jailer; do
    member="release-$version-x86_64/$tool-$version-x86_64"
    tar xzf fc.tgz "$member"
    install -m755 "$member" "bin/$tool"
    "bin/$tool" --version
done
sha256sum bin/firecracker bin/jailer
