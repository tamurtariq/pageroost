# PageRoost v0.1.3 · Developer preview

Keep a coding agent's workspace and job history between tool calls. This preview gives long-running agents more control over when a microVM releases memory, how concurrent sessions return to work and how a parked session recovers after a supervisor crash.

## Install or upgrade

Use x86-64 Ubuntu 24.04 or 26.04 with KVM, systemd, cgroup v2 and sudo. WSL2 needs nested virtualization. Finish old sessions and stop older API servers first. Run as your normal user inside Ubuntu.

```bash
curl -fsSL https://github.com/tamurtariq/pageroost/releases/download/v0.1.3/get-pageroost.sh | bash
export PATH="$HOME/.local/bin:$PATH"
pageroost --version
pageroost create demo --workspace "$HOME/.local/share/pageroost/0.1.3/examples/vector"
pageroost build demo
pageroost test demo
pageroost destroy demo
```

Expect `PASS vector length`. The installer prepares C. Add Python, C++ or shell with `pageroost init --runtime python`, substituting `cpp` or `shell` as needed. See the [installation and verification guide](https://github.com/tamurtariq/pageroost/blob/main/docs/install.md).

## Changes since v0.1.2

* **Idle policy.** Warm remains the default. With both timers configured, opt into [adaptive idle timing](https://github.com/tamurtariq/pageroost/blob/v0.1.3/docs/m28.md) to delay a checkpoint briefly when a quick return looks likely and memory permits.
* **Concurrent sessions.** The host coordinates [checkpoint writes](https://github.com/tamurtariq/pageroost/blob/v0.1.3/docs/m25.md) and [restore reads](https://github.com/tamurtariq/pageroost/blob/v0.1.3/docs/m29.md). [Python startup changes](https://github.com/tamurtariq/pageroost/blob/v0.1.3/docs/m30.md) reduce the work before the first test after wake.
* **Recovery.** Workspace rollback protects a retry after a failed restore. Recovery verifies backing files before completing an interrupted manifest update. The supervisor replaces abandoned staging files and reports directory sync errors. A successful retry cannot prove durability after an I/O error.
* **Diagnostics.** Check `pageroost stats NAME --json` for checkpoint deferrals and their reasons. The CLI reports its source revision and checks runtime image compatibility.

## Limits and verification

Use one trusted local account and reviewed projects. Guests run offline. Checkpoint files can contain plaintext memory and code. Recovery requires the same host boot and an unexpired lease. Allow 2,128 MiB and 64 free inodes per concurrent save under `/srv`. A full volume can also block wake. Read the [recovery guide](https://github.com/tamurtariq/pageroost/blob/v0.1.3/docs/m23.md#storage-and-recovery).

Two builds of `bc635b6` with different local paths produced identical Linux archives, source archives and installers. On a fresh Ubuntu 24.04.4 WSL2 installation, all four runtime examples and four API examples passed. The installed preview completed 15 recovery rounds in 30 minutes 26 seconds, with 165 KVM case passes and 15 additional supervisor crash recoveries.

Download `SHA256SUMS` and the assets together for offline verification. `KVM-RESULTS.txt` identifies the tested CLI and build-time guest. The installer builds a fresh guest disk on your machine. The separate GHCR image remains the v0.1.1 one-shot C runner.
