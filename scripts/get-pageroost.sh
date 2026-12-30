#!/usr/bin/env bash
# The packager fills in the version and archive digest. Only run the release asset.
set -euo pipefail

fail() { printf 'PageRoost: %s\n' "$*" >&2; exit 1; }

version='@VERSION@'
expected='@DIGEST@'

fetch() {
    local file="pageroost-$version-linux-x86_64.tar.gz"
    local base="https://github.com/tamurtariq/pageroost/releases/download/v$version"
    tmp=$(mktemp -d)
    trap 'rm -rf -- "$tmp"' EXIT
    if (( $# == 0 )); then
        printf 'Downloading PageRoost %s for Linux x86-64...\n' "$version"
        curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 "$base/$file" -o "$tmp/$file"
    elif [[ $# == 2 && $1 == --archive ]]; then
        cp -- "$2" "$tmp/$file"
    else
        fail 'Usage: bash get-pageroost.sh [--archive FILE]'
    fi
    (cd "$tmp" && printf '%s  %s\n' "$expected" "$file" | sha256sum -c - && tar -xzf "$file") ||
        fail 'Archive verification or extraction failed.'
}

main() {
    [[ $expected =~ ^[a-f0-9]{64}$ ]] || fail 'Download get-pageroost.sh from the release assets.'
    [[ $EUID != 0 ]] || fail 'Run as your normal user. The installer calls sudo when needed.'
    [[ $(uname -sm) == 'Linux x86_64' ]] || fail 'This package requires x86-64 Linux.'
    [[ -f /etc/os-release ]] && grep -qx 'ID=ubuntu' /etc/os-release || fail 'This installer targets Ubuntu.'
    [[ -c /dev/kvm ]] || fail 'Missing /dev/kvm. Enable hardware or nested virtualization first.'
    [[ -d /run/systemd/system && -f /sys/fs/cgroup/cgroup.controllers ]] ||
        fail 'Enable systemd and cgroup v2 before installing.'
    systemd-run --help | grep -- '--expand-environment' >/dev/null ||
        fail 'Use Ubuntu 24.04 or newer with systemd-run --expand-environment.'
    command -v sudo >/dev/null || fail 'Install sudo and use a sudo-enabled account.'
    fetch "$@"
    local missing=() pkg
    for pkg in ca-certificates curl python3 gcc make binutils libc6-dev linux-libc-dev e2fsprogs util-linux diffutils; do
        if [[ $(dpkg-query -W -f='${db:Status-Status}' "$pkg" 2>/dev/null || true) != installed ]]; then
            missing+=("$pkg")
        fi
    done
    if (( ${#missing[@]} )); then
        printf 'Installing missing Ubuntu packages with sudo: %s\n' "${missing[*]}"
        sudo apt-get -o Acquire::Retries=2 update
        sudo apt-get install --no-remove --no-install-recommends -y "${missing[@]}"
    fi
    echo 'Preparing the local guest disk and Firecracker...'
    bash "$tmp/pageroost-$version/install.sh"
    local cli="$HOME/.local/bin/pageroost"
    "$cli" --version
    "$cli" doctor
    if [[ $(command -v pageroost || true) != "$cli" ]]; then
        echo 'To use pageroost from this shell, run: export PATH="$HOME/.local/bin:$PATH"'
    fi
    printf 'Try your first build:\n  pageroost create demo --workspace "$HOME/.local/share/pageroost/%s/examples/vector"\n' "$version"
    echo '  pageroost build demo && pageroost test demo'
    echo '  pageroost destroy demo'
}

main "$@"
