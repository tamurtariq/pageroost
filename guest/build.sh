#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
cache=$(realpath -m "${PAGEROOST_CACHE:-$HOME/.cache/pageroost-m1}")
image="$cache/image"
mkdir -p "$image"
runtime=${PAGEROOST_RUNTIME:-}
case "$runtime" in
    ""|c|cpp|python|shell|benchmark) ;;
    *) echo "Unsupported runtime: $runtime" >&2; exit 2 ;;
esac
if [[ -n $runtime && ( ${PAGEROOST_CODING:-0} != 1 || ${PAGEROOST_WORKSPACES:-0} != 1 ) ]]; then
    echo 'Runtime selection requires a workspace guest.' >&2
    exit 2
fi
source_revision() {
    if [[ -e .git && ${1:-} != --packaged ]]; then
        git rev-parse --verify HEAD
    else
        cat REVISION
    fi
}
revision=$(source_revision "${1:-}")
[[ $revision =~ ^[0-9a-f]{40}$ ]] || { echo 'Missing guest source revision' >&2; exit 1; }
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
build=$(mktemp -d "$cache/build.XXXXXXXX")
trap 'rm -rf -- "$build"' EXIT
root="$build/root"
destination=$image
image="$build/image"
mkdir "$image"
if [[ -f "$destination/vmlinux" ]]; then
    cp "$destination"/{vmlinux,kernel.config} "$image/"
fi
mkdir -p "$root"/{sbin,dev,etc,proc,sys,run,work}
chmod 755 "$root"
install -m755 "$tools/pr-init" "$root/sbin/pr-init"
strip "$root/sbin/pr-init"
sha256sum "$root/sbin/pr-init" | cut -d' ' -f1 > "$root/etc/pageroost-id"
cp "$root/etc/pageroost-id" "$image/image-id"
printf '%s\n' "$revision" > "$root/etc/pageroost-revision"
cp "$root/etc/pageroost-revision" "$image/source-revision"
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
    if [[ -n $runtime && $runtime != benchmark ]]; then
        bash guest/developer.sh "$root" "$runtime" "$image"
        # Allocate enough temporary space for the Ubuntu toolchain, then shrink
        # the unmounted filesystem. No benchmark corpus enters this path.
        case "$runtime" in
            shell) size=48M ;;
            python) size=96M ;;
            c) size=192M ;;
            cpp) size=384M ;;
        esac
    else
        bash bench/fixtures/m2/bundle.sh "$root" "$image"
        if [[ ${PAGEROOST_WORKSPACES:-0} == 1 ]]; then
            size=448M
            bash guest/c-toolchain.sh "$root"
        fi
    fi
fi
# Populate ext4 without loop devices or mounting an image on the host.
export E2FSPROGS_FAKE_TIME=1796083200
for disk in rootfs work; do
    opts=()
    if [[ $disk == rootfs ]]; then opts=(-d "$root"); fi
    truncate -s 0 "$image/$disk.ext4"
    truncate -s "$size" "$image/$disk.ext4"
    compact=false
    if [[ $disk == rootfs && -n $runtime && $runtime != benchmark ]]; then
        # Root is immutable. Leave journaling enabled on the writable disk.
        compact=true
        opts+=(-m 0 -O ^has_journal -b 4096 -N 8192)
    fi
    mke2fs -q -F -t ext4 -L "$disk" -E root_owner=0:0,lazy_itable_init=0,lazy_journal_init=0 "${opts[@]}" "$image/$disk.ext4"
    if $compact; then
        e2fsck -pf "$image/$disk.ext4"
        resize2fs -M "$image/$disk.ext4"
    fi
    e2fsck -fn "$image/$disk.ext4"
    size=16M
done
[[ $revision == "$(source_revision "${1:-}")" ]] || { echo 'Source changed during guest build' >&2; exit 1; }
cd "$image"
if [[ -f vmlinux ]]; then
    sha256sum vmlinux kernel.config rootfs.ext4 work.ext4 image-id source-revision > SHA256SUMS
    if [[ -n $runtime ]]; then
        printf '%s\n' "$runtime" > runtime
        sha256sum runtime >> SHA256SUMS
    fi
    if [[ ${PAGEROOST_WORKSPACES:-0} == 1 ]]; then
        sha256sum SHA256SUMS > workspace-v1
    fi
    cat SHA256SUMS
fi
# Keep the last working disks through failed toolchain builds. Invalidate the
# old manifest during replacement so concurrent creates fail closed.
rm -f "$destination"/{runtime,source-revision,workspace-v1,SHA256SUMS}
for item in rootfs.ext4 work.ext4 image-id source-revision bundle.sha256 versions runtime workspace-v1 SHA256SUMS; do
    if [[ -f $item ]]; then mv -fT "$item" "$destination/$item"; fi
done
