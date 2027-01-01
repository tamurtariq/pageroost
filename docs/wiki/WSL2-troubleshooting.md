# Run PageRoost on WSL2 and troubleshoot the first build

[Wiki](README.md) / [Tested hosts](Host-requirements.md) / [Claude Code walkthrough](Claude-Code-and-MCP.md)

Use Windows PowerShell to select a distro. Run PageRoost inside Ubuntu as a normal user with sudo. This guide covers the **v0.2.0 developer preview** and trusted local projects.

## 1. Check the right Linux instance

In PowerShell run `wsl.exe -l -v`. Choose a distro with VERSION 2 and open it with `wsl.exe -d Ubuntu`, replacing Ubuntu with its registered name. In Bash run the following checks.

```bash
uname -m
ls -l /dev/kvm
ps -p 1 -o comm=
stat -fc %T /sys/fs/cgroup
systemd-run --help | grep -- --expand-environment
df -hT /srv
df -i /srv
```

Expect x86_64, a KVM character device, systemd, cgroup2fs and a matching systemd-run option. Use local ext4 for checkpoints and keep the project in your Linux home. Check the [disk budget](Host-requirements.md).

- **Missing KVM** — Confirm virtualization is available to WSL2. Check [Microsoft's nested virtualization settings](https://learn.microsoft.com/en-us/windows/wsl/wsl-config). If the host cannot expose KVM, use a Linux x86-64 KVM machine. Changing device permissions cannot supply a missing device.
- **PID 1 is not systemd** — Follow the [WSL systemd guide](https://learn.microsoft.com/en-us/windows/wsl/systemd). Before restarting WSL, export your work and finish active sessions. A WSL shutdown stops other distros too and invalidates same-boot restore.
- **Missing cgroup v2 or systemd-run option** — Check your distro version against the matrix. A Windows terminal alone cannot provide these Linux features.

## 2. Read the health check

Follow the [installer](../install.md) in Ubuntu. In any new terminal use these commands.

```bash
export PATH="$HOME/.local/bin:$PATH"
command -v pageroost
pageroost --version
pageroost doctor --json
```

We reproduced `pageroost: command not found` in a fresh shell without the launcher directory. The PATH line above restored version 0.2.0 without reinstalling. If an older binary still runs, check `type -a pageroost` and the distro name.

| Doctor field | Observed on the test hosts | What it proves |
| --- | --- | --- |
| KVM | KVM API 12, created and closed an empty VM | KVM can create a VM. The first build tests the guest itself. |
| systemd | background services supported | The host can manage transient services. |
| slots | 8 of 8 available | All slots were free during this check. Another active session reduces this count. |
| image | verified guest 36e9f5f... and VMM | The selected runtime passed image checks. For Python run `pageroost init --runtime python` then `pageroost doctor --runtime python`. |

Run the [first build](../install.md#first-build). Expect `PASS vector length`. If the build fails, inspect `pageroost list --json` before creating another session with that name.

## 3. Handle a slot that is still shutting down

We saw **Unit pageroost-m1.service was already loaded or has a fragment file** during rapid session turnover on both test distros. An empty session list can precede systemd unloading the old unit.

```bash
pageroost list --json
systemctl show pageroost-m1.service -p LoadState -p ActiveState
journalctl -u pageroost-m1.service -n 15 --no-pager
```

Substitute the unit from the actual error. If a session exists, reconcile its identity and job history first. For a finished disposable example, wait for `LoadState=not-found` and `ActiveState=inactive`, then retry the failed example once. We reran each example separately with a pause between runs. This is a workaround. Avoid deleting unit files, killing other sessions or replaying a mutation with a new ID.

## 4. Diagnose a reconnect

Use `pageroost stats NAME --json` before waking the session. A warm session is normal unless the API requested checkpointing. Inspect `checkpoint_deferred_reason`, free blocks and inodes on /srv. For a lost supervisor start with `pageroost recover NAME` and the [recovery guide](../m23.md). A reboot or expired lease cannot be repaired by reconnecting Claude.

[Report a setup result](https://github.com/tamurtariq/pageroost/issues/1) with versions, the failed step and a short sanitized error. Keep private paths, source, full journals and snapshot files out of public issues.
