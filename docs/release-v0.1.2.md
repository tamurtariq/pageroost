# PageRoost v0.1.2 · Developer preview

PageRoost now gives an AI agent a local workspace that can wait between tool calls. Choose a small C, C++, Python or shell guest. Keep the session warm, pause it for short waits, or save its state and stop Firecracker during longer waits.

## Install on Ubuntu

Use an x86-64 Ubuntu 24.04 or 26.04 machine with KVM, systemd, cgroup v2, curl and sudo. WSL2 requires nested virtualization. Run in Ubuntu as your normal user. Finish existing sessions and stop older servers before upgrading.

```bash
curl -fsSL https://github.com/tamurtariq/pageroost/releases/download/v0.1.2/get-pageroost.sh | bash
export PATH="$HOME/.local/bin:$PATH"
pageroost --version
```

The [installation guide](https://github.com/tamurtariq/pageroost/blob/v0.1.2/docs/install.md) covers manual verification, first builds and removal. The installer checks the archive, installs missing Ubuntu dependencies and prepares the C guest. Managed v0.1.0 and v0.1.1 installations keep their files. The launcher switches only after setup succeeds.

## Try the agent API

Prepare the Python guest and start the local server.

```bash
pageroost init --runtime python
pageroost serve --workspace-root "$HOME/.local/share/pageroost/0.1.2/examples"
```

From a second terminal as the same user, run the checkpoint example.

```bash
python3 "$HOME/.local/share/pageroost/0.1.2/examples/agent/checkpoint.py"
```

The example builds the project, waits for Firecracker to exit, restores the guest, verifies its boot ID and job history, then runs the tests. It destroys its session afterward. Stop the server with Ctrl+C.

## Changes since v0.1.1

- [Runtime profiles](https://github.com/tamurtariq/pageroost/blob/v0.1.2/docs/m20.md) separate developer toolchains from the large benchmark fixtures.
- The [local API](https://github.com/tamurtariq/pageroost/blob/v0.1.2/docs/m21.md) adds session leases, cancellation, job IDs and recovery after an API restart.
- [Idle suspension](https://github.com/tamurtariq/pageroost/blob/v0.1.2/docs/m22.md) pauses the vCPU and trims private file cache. The Python guest includes precompiled startup modules.
- [Experimental checkpoints](https://github.com/tamurtariq/pageroost/blob/v0.1.2/docs/m23.md) reclaim anonymous guest memory at the cost of disk activity and slower wakeups. Warm sessions remain the default.

## Memory and resume cost

In a one-hour WSL2 run on AC power, four concurrent agents completed 928 restores and 1,400 tool executions without swap or OOM events. Compared with M22 suspension, total median idle memory fell from 539.9 to 75.1 MiB. Mean memory across the workload fell 43.0%. P99 client resume increased from 9.4 to 674.4 ms. Saves increased peak memory and CPU use. The [benchmark details](https://github.com/tamurtariq/pageroost/blob/v0.1.2/docs/m23.md) cover the two shorter controls and single-host limits.

## Limits and downloads

Use only trusted local projects. The guest works offline on a private copy. Destroy or lease expiry discards that copy. Checkpoints contain plaintext guest memory, require local Linux storage and can only be resumed on the same Linux boot before the lease expires. A checkpoint still occupies a slot. Keep credentials out of imported directories.

The Linux archive includes static Rust tools, a prebuilt Linux 6.12.123 kernel, its configuration and notices. The corresponding Linux source, PageRoost source, installer and SHA-256 inventory accompany the binary. The GHCR one-shot C runner remains at v0.1.1. This preview targets the native Linux installer.
