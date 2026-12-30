#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
cache=${PAGEROOST_CACHE:-$HOME/.cache/pageroost-m1}
image="$cache/image"
mkdir -p "$image"
if [[ ${1:-} == --packaged ]]; then
    tools="$PWD/libexec"
    install -m644 "$tools"/{vmlinux,kernel.config} "$image/"
    (cd "$image" && sha256sum -c "$tools/kernel.sha256")
else
    if [[ ${1:-} != --root-only ]]; then bash guest/kernel/build.sh; fi
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
    features=()
    if [[ ${PAGEROOST_M10:-0} == 1 ]]; then features=(--features profile-builds); fi
    cargo build --locked --release --target x86_64-unknown-linux-musl -p pr-init --bins "${features[@]}"
    tools="${CARGO_TARGET_DIR:-target}/x86_64-unknown-linux-musl/release"
fi
root=$(mktemp -d "$cache/root.XXXXXXXX")
trap 'rm -rf -- "$root"' EXIT
mkdir -p "$root"/{sbin,dev,etc,proc,sys,run,work}
chmod 755 "$root"
install -m755 "$tools/pr-init" "$root/sbin/pr-init"
strip "$root/sbin/pr-init"
sha256sum "$root/sbin/pr-init" | cut -d' ' -f1 > "$root/etc/pageroost-id"
cp "$root/etc/pageroost-id" "$image/image-id"
size=16M
if [[ ${PAGEROOST_CODING:-0} == 1 ]]; then
    size=352M
    install -m755 "$tools/pr-tool" "$root/sbin/pr-tool"
    strip "$root/sbin/pr-tool"
    # Ubuntu's linker scripts can use either /lib or /usr/lib. Merge them
    # before ldd and the development package populate the workspace image.
    if [[ ${PAGEROOST_WORKSPACES:-0} == 1 ]]; then
        mkdir -p "$root/usr/lib"
        ln -s usr/lib "$root/lib"
    fi
    bash bench/fixtures/m2/bundle.sh "$root" "$image"
    if [[ ${PAGEROOST_WORKSPACES:-0} == 1 ]]; then
        size=448M
        bash guest/c-toolchain.sh "$root"
    fi
fi
# Populate ext4 without loop devices or mounting an image on the host.
export E2FSPROGS_FAKE_TIME=1796083200
for disk in rootfs work; do
    opts=()
    if [[ $disk == rootfs ]]; then opts=(-d "$root"); fi
    truncate -s 0 "$image/$disk.ext4"
    truncate -s "$size" "$image/$disk.ext4"
    mke2fs -q -F -t ext4 -L "$disk" -E root_owner=0:0,lazy_itable_init=0,lazy_journal_init=0 "${opts[@]}" "$image/$disk.ext4"
    e2fsck -fn "$image/$disk.ext4"
    size=16M
done
cd "$image"
if [[ -f vmlinux ]]; then
    sha256sum vmlinux kernel.config rootfs.ext4 work.ext4 image-id > SHA256SUMS
    if [[ ${PAGEROOST_WORKSPACES:-0} == 1 ]]; then
        sha256sum SHA256SUMS > workspace-v1
    fi
    cat SHA256SUMS
fi
