# PageRoost v0.2.0 · Developer preview

Run a coding task in a private Firecracker workspace, keep the session alive between calls and bring a patch or artifact back to the host for review.

## Install or upgrade

Use x86-64 Ubuntu with KVM, systemd, cgroup v2 and sudo. On WSL2, enable nested virtualization. Finish old sessions and stop older API servers before upgrading. Run as your normal user.

```bash
curl -fsSL https://github.com/tamurtariq/pageroost/releases/download/v0.2.0/get-pageroost.sh | bash
export PATH="$HOME/.local/bin:$PATH"
pageroost create demo --workspace "$HOME/.local/share/pageroost/0.2.0/examples/vector"
pageroost build demo
pageroost test demo
pageroost destroy demo
```

Expect `PASS vector length`. The installer prepares C. Add Python, C++ or shell with `pageroost init --runtime python`, substituting `cpp` or `shell` as needed. See the [install and verification guide](https://github.com/tamurtariq/pageroost/blob/v0.2.0/docs/install.md).

## Changes since v0.1.3

* Use [files, edit-file and export](https://github.com/tamurtariq/pageroost/blob/v0.2.0/docs/m32.md) to review changes. Edits check the expected content digest. Export reports skipped entries. Review the patch before applying it and export wanted files before destroying the session.
* Build and test jobs support explicit timeouts up to 120 seconds. Truncated diagnostics retain the beginning and end of output.
* Connect the [separate MIT MCP adapter](https://github.com/tamurtariq/pageroost-mcp/tree/d93aa314a06ba5d039b3043cb6b0af7f2d5e6375) to the local API. No adapter or model runs inside the guest.
* Warm sessions remain the default. Suspension and checkpointing require explicit timers. CPU placement stays off. Neither placement mode met the 500 ms first-test p99 target in the [mixed workload study](https://github.com/tamurtariq/pageroost/blob/v0.2.0/docs/m40.md).

## Boundaries

Use one trusted local account and reviewed projects. Guest networking is disabled. Checkpoints can contain plaintext RAM and code. Recovery requires the same host boot and an unexpired lease. Allow 2,128 MiB and 64 free inodes per concurrent save under `/srv`, plus free space for restore. The GHCR image remains the separate v0.1.1 one-shot runner.

The Linux archive includes the prebuilt kernel and static Rust tools. Verify downloads with `SHA256SUMS`. The KVM receipt identifies the packaged CLI and the guest built during packaging. Installation builds a fresh guest disk locally.
