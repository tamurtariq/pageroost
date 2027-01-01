# PageRoost host compatibility matrix

v0.2.0 developer preview · [Home](README.md)

## Verified on 2027-01-01

Both rows used the public v0.2.0 installer (core `36e9f5f`, Firecracker 1.19.0) on **one** x86-64 Windows machine with WSL 2.7.11.0. Both distros used nested KVM API 12, kernel `6.18.33.2-microsoft-standard-WSL2`, cgroup v2 and local ext4. Each test began with a new Linux account on a prepared distro. These are functional checks. Discarded timing data from the second distro showed a clock discontinuity.

| Ubuntu | systemd | Installed runtime examples | Agent API | Claude Code |
| --- | --- | --- | --- | --- |
| 24.04.5 LTS | 255 | C, C++, Python and shell passed | Passed on retry | Checkpoint, reconnect and export passed |
| 26.04.1 LTS | 259 | C, C++, Python and shell passed | Passed on retry | Untested |

**Known failure on both hosts.** In the initial sequence a new transient service could collide with a just-destroyed slot. After checking for an empty session list and waiting between examples, client, idle, checkpoint and adaptive all passed. See the [workaround](WSL2-troubleshooting.md#3-handle-a-slot-that-is-still-shutting-down). This remains a runtime issue in the preview.

**Claude Code 2.1.316 on Windows with adapter d93aa31.** On Ubuntu 24.04 the unpaced optional adapter test also hit the slot collision. A private test copy with two-second pauses after each intermediate destroy passed, including cancellation and stale-handle checks. The released adapter test is unchanged. After restarting the API separately, the [walkthrough](Claude-Code-and-MCP.md) reproduced two failures, changed one file, resumed with job 3 intact and passed job 4. The patch skipped two bytecode files. Applying it to a fresh copy reproduced the exported source bytes, passed both tests and preserved the original hashes. The test harness launched the installed API directly with the QA account identity and used the same project and export paths as the client config. The installation checks exercised `pageroost serve` separately with the bundled API examples. The full interactive launcher-to-Claude sequence was not exercised. The Windows JSON template was used with the QA distro, username and home paths substituted. The Linux template received a static review only.

**Outside this run.** Native Linux, other kernels, other CPU architectures, WSL1 and Linux-hosted Claude Code were not tested here. No claim of independent hardware coverage or maximum session density follows from two distros.

## Prerequisites

Use x86-64 Ubuntu 24.04 or 26.04. On Windows, run these checks inside Ubuntu on WSL2 with nested virtualization. Native macOS cannot host this Linux KVM guest.

```bash
uname -m
ls -l /dev/kvm
ps -p 1 -o comm=
stat -fc %T /sys/fs/cgroup
df -hT /srv
df -i /srv
```

Expect x86_64, a KVM device, systemd and cgroup2fs. These checks alone do not establish that a VM can boot. Run [installation and doctor](https://github.com/tamurtariq/pageroost/blob/main/docs/install.md), then the first build. Launch requires 768 MiB free under `/srv`. For checkpoints use local ext4 with 2,128 MiB and 64 free inodes per concurrent save. Budget up to 4 GiB per session for overlapping snapshots.

[Share feedback](https://github.com/tamurtariq/pageroost/issues/1) · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md)
