# PageRoost v0.1.0 · Developer preview

PageRoost runs stateful C build and test sessions in local Firecracker microVMs. Import a trusted directory, compile it, run its tests and keep the build state until you destroy the session.

## Get started

Use **pageroost-0.1.0-linux-x86_64.tar.gz** and **SHA256SUMS** from the assets below. Follow the [installation and first build guide](https://github.com/tamurtariq/pageroost/blob/v0.1.0/docs/install.md). The binary package includes the PageRoost tools. First setup still needs internet access, Ubuntu build dependencies and time to compile a Linux kernel. The source archive requires Rustup.

Tested on x86-64 Ubuntu 26.04 under WSL2 with nested KVM. Use a normal Linux account with sudo and systemd. This is a prerelease for single-user machines and trusted code.

## What you can try

- Named sessions with a private workspace, incremental Make builds and plain C projects.
- A Rust guest supervisor with bounded output, tool timeouts and resource limits.
- Guest memory statistics, session inspection and explicit recovery of verified abandoned slots.
- Native free-page reporting by default. Pulse reclamation, CPU placement and build admission remain opt-in.

## Limits

Destroying a session discards the private disk. There is no live host mount, artifact export, guest networking, interactive shell or recovery of lost guest RAM. Imports allow 16 MiB and 2,048 entries. Commands have a ten-second limit. The guest does not provide a hostile-code or multi-tenant security boundary.

The [M13 study](https://github.com/tamurtariq/pageroost/blob/v0.1.0/docs/m13.md) used earlier frozen builds. It found no repeatable session-density increase under the fixed latency budget. Performance depends on host conditions.

Report reproducible problems in [GitHub Issues](https://github.com/tamurtariq/pageroost/issues). Include the version, OS, failed step and redacted doctor output. Keep credentials, private projects and raw guest disks out of issue reports.

PageRoost is distributed under the MIT license. Included dependencies retain their own notices.
