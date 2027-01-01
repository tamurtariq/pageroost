# Install PageRoost v0.2.0

For Claude Code, use the [MCP guide](m33.md). The standalone adapter is distributed separately. The v0.2.0 installer includes the workspace client it uses.

This developer preview runs trusted local C, C++, Python and shell projects in Firecracker microVMs. You need one Linux x86-64 development machine with KVM, systemd, cgroup v2 and sudo. Use Ubuntu 24.04 or 26.04 with working virtualization. WSL2 requires nested virtualization. Windows users run these commands **inside Ubuntu**. Other distributions and older systemd releases are unverified.

## One command

Start in Ubuntu as your normal sudo-enabled user with Bash, curl and CA certificates. Run the following command from a trusted terminal. It executes the versioned release script from GitHub.

```bash
curl -fsSL https://github.com/tamurtariq/pageroost/releases/download/v0.2.0/get-pageroost.sh | bash
```

The installer checks for KVM and systemd, verifies the release archive against a SHA-256 digest embedded in the script, and uses sudo for missing Ubuntu packages and the final doctor check. It installs under your home directory and leaves shell startup files alone. Expect a sudo prompt on a new system. If curl is missing, install it with `sudo apt-get update && sudo apt-get install curl ca-certificates` first.

The Linux archive contains static Rust tools and a prebuilt Linux 6.12.123 guest kernel. The installer downloads the pinned Firecracker v1.19.0 bundle, verifies it and assembles the guest filesystem using local GCC, Make, binutils and C headers. No Rust installation, Linux source download or kernel compilation is required. Installation and runtime preparation may download dependencies. Guest builds always run offline.

If you already have v0.1.0, v0.1.1, v0.1.2 or v0.1.3, finish old sessions and stop old API servers first. Installation preserves that version's files and switches its managed launcher link after guest setup succeeds. Versions use separate caches but share the same VM slots. An unrelated launcher at `~/.local/bin/pageroost` stops installation.

For WSL2 see [tested hosts](wiki/Host-requirements.md) and [troubleshooting](wiki/WSL2-troubleshooting.md).

## First build

```bash
export PATH="$HOME/.local/bin:$PATH"
pageroost --version
pageroost create demo --workspace "$HOME/.local/share/pageroost/0.2.0/examples/vector"
pageroost build demo
pageroost test demo
pageroost stats demo
pageroost destroy demo
pageroost list --json
```

Expect `PASS vector length` and an empty list on an otherwise idle machine. To use your own project substitute its path. PageRoost copies a snapshot, runs offline and discards the private disk on destroy. There is no live sync or interactive shell. Use [explicit export](m32.md) before destroying a session to keep a patch or artifact. The [project guide](m15.md) covers Makefile and plain C projects. For installed commands use `pageroost` wherever the source guides say `./pageroost`.

## Add runtimes and connect an agent

The installer sets up C. Prepare other [runtime profiles](m20.md#choose-a-runtime) as your normal user when needed. For C++ or shell, replace `python` in both the runtime flags and the example directory with `cpp` or `shell`. The session name `py-demo` is arbitrary. Python uses Ubuntu's standard library. C++ requires matching G++ tools, which setup can download from Ubuntu or you can install with `sudo apt-get install g++`.

```bash
examples="$HOME/.local/share/pageroost/0.2.0/examples"
pageroost init --runtime python
pageroost doctor --runtime python
pageroost create py-demo --runtime python --workspace "$examples/python"
pageroost build py-demo
pageroost test py-demo
pageroost destroy py-demo
```

After preparing Python, start the local [agent API](m21.md) with `pageroost serve --workspace-root "$examples"`. In a second terminal as the same user, run one of these examples.

```bash
cd "$HOME/.local/share/pageroost/0.2.0/examples/agent"
python3 client.py
python3 idle.py
python3 checkpoint.py
python3 adaptive.py
```

The examples create and destroy their own sessions. Stop the server with Ctrl+C. Use a dedicated project root that contains only trusted files. The checkpoint and adaptive examples write guest memory to disk. Each concurrent save needs 2,128 MiB and 64 free inodes for admission. Check `pageroost stats NAME --json` for `checkpoint_deferred_reason`. A full volume can prevent wake. Use local ext4 in `/srv`, allow up to 4 GiB per session for overlapping memory images, and keep secrets out of the guest. Recovery requires the same Linux boot and an active lease. See [checkpoint storage and recovery](m23.md#storage-and-recovery).

## Review the installer before running it

Use this alternative to review the release script or to download the package once for reuse. The checksums are unsigned and served alongside the release. Trust only the official repository. Verify both files before running any code.

```bash
cd "$(mktemp -d)" || exit 1
base=https://github.com/tamurtariq/pageroost/releases/download/v0.2.0
file=pageroost-0.2.0-linux-x86_64.tar.gz
curl -fLO "$base/get-pageroost.sh"
curl -fLO "$base/$file"
curl -fLO "$base/SHA256SUMS"
grep -F -e '  get-pageroost.sh' -e "  $file" SHA256SUMS | sha256sum -c -
less get-pageroost.sh
bash get-pageroost.sh --archive "$file"
```

Stop on any error or missing `OK`. The [release](https://github.com/tamurtariq/pageroost/releases/tag/v0.2.0) also includes `KVM-RESULTS.txt`. Its CLI digest should match `sha256sum "$HOME/.local/share/pageroost/0.2.0/libexec/pageroost"` after installation. The guest disk is assembled locally and its digest can vary. The local archive option still needs access to Ubuntu repositories if packages are missing and to GitHub for the initial Firecracker download. To manage dependencies manually, run `sudo apt-get update && sudo apt-get install sudo curl ca-certificates python3 gcc make binutils libc6-dev linux-libc-dev e2fsprogs util-linux diffutils`, verify and extract the Linux archive, then run `bash install.sh` followed by `~/.local/bin/pageroost doctor`.

## Troubleshooting and removal

* Check that `uname -sm` prints `Linux x86_64`, `/dev/kvm` exists, and `systemd-run --help` lists `--expand-environment`. On WSL2, enable nested virtualization and systemd, then restart the distribution. Keep WSL running during sessions. Use Linux storage for your home and cache.
* Allow at least 2 GiB of free disk for setup and additional space under `/srv` for guests. The host checks for 768 MiB free in `/srv` before launch. Checkpointing separately requires 2,128 MiB and 64 free inodes per concurrent save. Budget up to 4 GiB per session for overlapping snapshots. Each guest is configured with 2 GiB of RAM and one vCPU. Start with one session.
* If you cannot find the command, run `~/.local/bin/pageroost doctor` or put `~/.local/bin` on PATH. Doctor checks VM creation, systemd, available slots, the guest image and the VMM.

* The installer refuses unrelated launchers and existing installations with different files. Stop sessions with their original version before switching builds. If setup failed while downloading or building, fix the reported problem and rerun the same installer. Use `pageroost init` to rebuild the installed guest with the original files.
* Keep `~/.local/share/pageroost/0.2.0`, `~/.cache/pageroost/v0.2.0` and their parent directories writable only by trusted users. The launcher elevates the CLI for VM operations. Never grant blanket passwordless access or expose the service to other tenants. Run only trusted projects and remove secrets before import.
* For stale slots, follow the [recovery guide](m16.md). Inspect first. Discarding an abandoned session permanently deletes its private disk.
* To uninstall, finish your sessions and verify `pageroost list`. Use `readlink "$HOME/.local/bin/pageroost"` to check the link points to this version. Unlink that launcher with `unlink "$HOME/.local/bin/pageroost"`. You can then remove only the version-specific share and cache directories above. Other milestone caches and the source checkout are separate.

## Build from source instead

Use Git and Rustup plus the Ubuntu dependencies above and `build-essential bc bison flex libelf-dev xz-utils`. This path can require several GiB of disk for the kernel build. Rustup installs the pinned Rust 1.95.0 toolchain and the launcher adds the musl target. The source checkout uses `~/.cache/pageroost/m20`.

```bash
git clone --branch v0.2.0 --depth 1 https://github.com/tamurtariq/pageroost.git
cd pageroost
JOBS=4 ./pageroost init
./pageroost doctor
```

The source release archive also works with `./pageroost init`. See [session commands](m14.md) for the built-in coding exercise.

### Identifying a development checkout

Starting with 0.1.3, `./pageroost --version` and `./pageroost doctor` show the full build commit. Doctor JSON includes `version` and `revision`. The source launcher compares the cached CLI with Git HEAD or the exported archive's `REVISION` before dispatch. A legacy or mismatched binary stops with a rebuild instruction. Run `./pageroost init --runtime python` for the Python profile, or use the runtime you need. Uncommitted edits do not change HEAD. Rebuild after local edits and restart any previously running API server before testing.

Each newly built runtime includes `/etc/pageroost-revision` and a checksummed `image/source-revision` beside the disk. Both `doctor` and session creation check the selected image against the running CLI. After switching commits, rebuild **each runtime you use**, including the default C guest. For example, run `./pageroost init --runtime python` followed by `./pageroost doctor --runtime python --json`. Treat the entire image cache as trusted. These checks detect mixed builds and do not authenticate the publisher.
