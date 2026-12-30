# PageRoost v0.1.1 · Developer preview

Set up PageRoost with one command in Bash on x86-64 Ubuntu 24.04 or 26.04. Use a normal sudo-enabled account with curl, KVM, systemd and cgroup v2. WSL2 needs nested virtualization.

```bash
curl -fsSL https://github.com/tamurtariq/pageroost/releases/download/v0.1.1/get-pageroost.sh | bash
```

The script verifies the Linux package against its embedded digest, installs missing Ubuntu dependencies with apt, prepares Firecracker and runs `doctor`. It leaves your shell configuration alone. The first run still needs internet access. See the [manual verification and installation guide](https://github.com/tamurtariq/pageroost/blob/v0.1.1/docs/install.md) to inspect the script before running it.

## Try the first build

```bash
export PATH="$HOME/.local/bin:$PATH"
pageroost create demo --workspace "$HOME/.local/share/pageroost/0.1.1/examples/vector"
pageroost build demo
pageroost test demo
pageroost destroy demo
```

Expect `PASS vector length`. Use only trusted local projects. Destroy discards the private guest disk.

## Changes since v0.1.0

* The Linux package includes the prebuilt Linux 6.12.123 guest kernel, its configuration and the static Rust tools. First setup skips the kernel download and build. The guest C toolchain and disk are assembled locally.
* Workspace images now mirror Ubuntu's `/lib` link to `/usr/lib`, so GCC on Ubuntu 24.04 can resolve the math library dependencies.
* Finish existing sessions before upgrading. The installer keeps the v0.1.0 files and changes its launcher link only after guest setup succeeds. It refuses to overwrite unrelated commands.
* Native free-page reporting remains the default. No scheduling or guest resource limits changed.

PageRoost code uses the MIT license. The Linux kernel retains its own terms. Its unmodified source is the separate `linux-6.12.123.tar.xz` asset. The [build instructions](https://github.com/tamurtariq/pageroost/blob/v0.1.1/docs/m18.md) describe the kernel configuration, licenses and reproducibility checks. Checksums are unsigned.
