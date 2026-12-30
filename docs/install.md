# Install PageRoost v0.1.0

This developer preview runs trusted local C projects in disposable Firecracker microVMs. You need one Linux x86-64 development machine with KVM, systemd, cgroup v2 and sudo. The tested host is Ubuntu 26.04 under WSL2 with nested virtualization. Windows users run these commands **inside Ubuntu**. Other distributions and older systemd releases are unverified.

## 1. Check the host

```bash
uname -sm
ls -l /dev/kvm
systemctl --version
systemd-run --help | grep -- --expand-environment
test -d /run/systemd/system && test -f /sys/fs/cgroup/cgroup.controllers
df -h "$HOME" /srv
```

Look for `Linux x86_64`, a KVM device and support for the systemd environment option. The launcher checks actual VM creation with `doctor` later. If KVM is unavailable, enable virtualization on the host and nested virtualization when using a VM. Keep WSL running throughout the session. Use the Linux filesystem for your home and cache. The jail needs a device-enabled filesystem under `/srv` with Linux temporary file support.

Plan for several GiB of free disk for the Linux sources, build products and guest. Each VM uses one vCPU and 2 GiB of configured memory. The host also needs memory for its own work and at least 768 MiB free on `/srv` at launch. Start with one session. Install the Ubuntu build dependencies.

```bash
sudo apt-get update
sudo apt-get install build-essential binutils curl ca-certificates python3 bc bison flex libelf-dev libc6-dev linux-libc-dev xz-utils e2fsprogs util-linux diffutils sudo
```

## 2. Download and verify

Use a fresh directory. Both archives have the same top-level directory, so extract only the one you intend to use. The Linux package contains static PageRoost binaries for the host CLI, guest PID 1 and guest tool runner. It includes the source, documentation and third-party notices. It needs no Rust installation.

```bash
mkdir -p "$HOME/Downloads/pageroost-v0.1.0"
cd "$HOME/Downloads/pageroost-v0.1.0"
base=https://github.com/tamurtariq/pageroost/releases/download/v0.1.0
file=pageroost-0.1.0-linux-x86_64.tar.gz
curl -fLO "$base/$file"
curl -fLO "$base/SHA256SUMS"
grep -F "  $file" SHA256SUMS | sha256sum --check - && tar -xzf "$file"
cd pageroost-0.1.0
```

Check that the **Linux archive** printed `OK`. Stop on any error. The checksums detect corruption. They are served with the release and are unsigned. Use only the official repository and trusted local files. In the extracted directory, run the installer as your normal user.

```bash
JOBS=4 bash install.sh
export PATH="$HOME/.local/bin:$PATH"
pageroost --version
pageroost doctor
```

The first install downloads the pinned Firecracker v1.19.0 bundle and Linux 6.12.123 source, verifies SHA-256, builds the guest kernel, and assembles the guest disk from local Ubuntu tools and headers. Allow time for compilation. Reduce `JOBS` on a busy machine. The installer never edits your shell startup files. Open a new terminal with `~/.local/bin` on PATH or use the full launcher path. `doctor` calls sudo and should pass KVM, systemd, slot and image checks.

## 3. Run the example

```bash
pageroost create demo --workspace "$HOME/.local/share/pageroost/0.1.0/examples/vector"
pageroost build demo
pageroost test demo
pageroost stats demo
pageroost destroy demo
pageroost list --json
```

Expect `PASS vector length` and an empty list on an otherwise idle machine. To use your own project substitute its path. PageRoost copies a snapshot, runs offline and discards the private disk on destroy. There is no live sync, artifact export or interactive shell. The [project guide](m15.md) covers Makefile and plain C projects. For installed commands use `pageroost` wherever the source guides say `./pageroost`.

## Troubleshooting and removal

* The installer refuses unrelated launchers and existing installations with different files. Stop sessions with their original version before switching builds. If setup failed while downloading or building, fix the reported problem and rerun the same installer. Use `pageroost init` to rebuild the installed guest with the original files.
* Keep `~/.local/share/pageroost/0.1.0`, `~/.cache/pageroost/v0.1.0` and their parent directories writable only by trusted users. The launcher elevates the CLI for VM operations. Never grant blanket passwordless access or expose the service to other tenants. Run only trusted projects and remove secrets before import.
* For stale slots, follow the [recovery guide](m16.md). Inspect first. Discarding an abandoned session permanently deletes its private disk.
* To uninstall, finish your sessions and verify `pageroost list`. Use `readlink "$HOME/.local/bin/pageroost"` to check the link points to this version. Unlink that launcher with `unlink "$HOME/.local/bin/pageroost"`. You can then remove only the version-specific share and cache directories above. Other milestone caches and the source checkout are separate.

## Build from source instead

Use Git and Rustup plus the Ubuntu dependencies above. Rustup installs the pinned Rust 1.95.0 toolchain and the launcher adds the musl target. The source checkout uses `~/.cache/pageroost/v0.1`.

```bash
git clone --branch v0.1.0 --depth 1 https://github.com/tamurtariq/pageroost.git
cd pageroost
JOBS=4 ./pageroost init
./pageroost doctor
```

The source release archive also works with `./pageroost init`. See [session commands](m14.md) for the built-in coding exercise.
