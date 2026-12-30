#!/bin/bash
# Build in the Linux filesystem, never on a Windows-mounted checkout.
set -euo pipefail
cd "$(dirname "$0")"
fragment=$PWD/m1.config
cache=${PAGEROOST_CACHE:-$HOME/.cache/pageroost-m1}
version=6.12.123
archive=linux-$version.tar.xz
digest=392e4f76ff9c70efabf4dc6d35ed340934b8b8c58e1c02fe8e19c53d842d37d5
mkdir -p "$cache"
cd "$cache"
if [[ ! -f "$archive" ]] || ! echo "$digest  $archive" | sha256sum -c --status; then
    curl -fsSL --retry 3 "https://cdn.kernel.org/pub/linux/kernel/v6.x/$archive" -o "$archive.part"
    echo "$digest  $archive.part" | sha256sum -c -
    mv "$archive.part" "$archive"
fi
if [ ! -f "linux-$version/.extracted" ]; then
    tar xf "$archive"
    touch "linux-$version/.extracted"
fi
cd "linux-$version"
export KBUILD_BUILD_TIMESTAMP="2026-12-01 00:00:00 UTC" KBUILD_BUILD_USER=pageroost KBUILD_BUILD_HOST=m1 KBUILD_BUILD_VERSION=1
make ARCH=x86_64 KCONFIG_ALLCONFIG="$fragment" allnoconfig
for flag in 64BIT KVM_GUEST ACPI PCI VIRTIO_MMIO VIRTIO_BLK VSOCKETS VIRTIO_VSOCKETS VIRTIO_BALLOON MEMORY_BALLOON PAGE_REPORTING EXT4_FS SERIAL_8250_CONSOLE DEVTMPFS PROC_FS SYSFS TMPFS CGROUPS MEMCG BINFMT_ELF; do
    grep -qx "CONFIG_$flag=y" .config || { echo "Missing built-in CONFIG_$flag" >&2; exit 1; }
done
make ARCH=x86_64 -j"${JOBS:-$(nproc)}" vmlinux
mkdir -p "$cache/image"
objcopy --strip-debug vmlinux "$cache/image/vmlinux"
cp .config "$cache/image/kernel.config"
sha256sum "$cache/image/vmlinux"
