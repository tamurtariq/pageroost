# Runtime design

[Overview](../README.md) · [Delivery plan](implementation.md) · [Measurement protocol](benchmark.md)

## 1. One host, three interfaces

```text
Linux x86-64 host
  CLI or replay driver ───── host Unix socket ────┐
  outside the fleet cgroup                        │
  ┌─ fleet cgroup (fixed physical memory budget) ──┼──────────────────────┐
  │  controller leaf                              ▼                      │
  │    pageroostd ── registry ── per-VM actor ── pure policy             │
  │         │                       │        └─ telemetry → event stream │
  │    launch broker                │                                    │
  │         │             per-VM sockets                                 │
  │         ▼              │                 │                           │
  │  VM leaf               │ HTTP/Unix       │ Unix → virtio-vsock       │
  │    jailer → Firecracker API              │                           │
  │                │ KVM                     ▼                           │
  │                └── Linux guest ─── pr-init (PID 1)                  │
  │                        │              └─ unprivileged tool group     │
  │                 virtio-balloon + read-only root + private work disk   │
  │  ... repeat VM leaf per session                                      │
  └─────────────────────────────────────────────────────────────────────┘
  independent watchdog + sampler ─── cgroupfs, /proc, receipts → run dir
```

The CLI and replay driver use the same local API. The host owns lifecycle decisions, the guest owns process supervision, and Firecracker exposes the balloon device. The policy never gets the replay schedule or the next command time. Keep the model outside the VM. There are no model API calls in a measured run.

### Host responsibilities

| Component | Contract |
| --- | --- |
| Daemon | One local socket restricted by filesystem permissions and peer UID. Own session IDs, generations, monotonic timestamps and a bounded queue per VM. |
| Launcher | Accept only validated profile IDs and opaque session IDs. Resolve image paths from a locked manifest. Create fresh jail, UID/GID, VM leaf, disk and sockets. Apply resource limits before starting the VMM. Keep elevated operations isolated from request parsing. |
| VM actor | Sole writer to one Firecracker API socket. Serialize generation changes, commands, deadlines and balloon requests. Cancel pending idle work on any new command. |
| Policy library | Pure function of mode, current state, observed values and monotonic time. Return a decision and reason. No I/O, async runtime, Firecracker dependency or knowledge of fixture names. |
| Observer | Sample fleet and leaf counters outside the budget. Collect identical control events in every mode, detect missing samples, write append-only run artifacts. |
| Watchdog | Independent process outside the fleet. On budget violation, host distress or controller loss, stop new requests, record the failure and tear down only that run's leaves. |

Run the daemon and all its helpers inside the fleet budget. Leave the fleet parent empty for cgroup v2 domain controllers. Put the driver and independent observer outside, with fixed resources across modes. Track their CPU cost separately. Verify every VMM PID's cgroup membership before admitting a trial.

### Firecracker boot sequence

1. Pin the matching Firecracker and jailer release, starting with [v1.19.0](https://github.com/firecracker-microvm/firecracker/releases/tag/v1.19.0). Verify artifacts and record digests. Start one jailed process per session with distinct sockets and a private work disk. Use default anonymous guest backing, no explicit huge pages, no network device, no guest swap.
2. Over HTTP on the API Unix socket, set `PUT /machine-config` to 1 vCPU and 2048 MiB. Set `PUT /boot-source` to the image manifest's uncompressed x86-64 kernel and fixed boot arguments, including `root=/dev/vda ro init=/sbin/pr-init console=ttyS0 reboot=k panic=1 pci=off`.
3. Attach a read-only ext4 root drive and a private writable ext4 work drive via `PUT /drives/{drive_id}`. Mount the latter at `/work`. Use the same I/O engine, cache settings and reset procedure in all modes. Place build outputs, scratch data and home under the work mount.
4. Set `PUT /vsock` with a unique guest CID ≥ 3 and jailed UDS path. Configure `PUT /balloon` **before boot** for B, C and D with the exact payload below. Omit the device in A.
5. Send `PUT /actions` with `{"action_type":"InstanceStart"}`. Wait for the host-initiated handshake, validate protocol version, image ID, tool manifest and writable mount. Require the reporting capability probe for B–D. A 15 s deadline covers this handshake. Measure readiness separately from command latency.
6. For B–D, poll `GET /balloon/statistics` once per second. Track `actual_mib`, `target_mib` and optional `available_memory` (bytes). C and D change only `amount_mib` via `PATCH /balloon`. API success acknowledges a target, not completed reclamation. Reconcile against actual values.

```json
{
  "amount_mib": 0,
  "deflate_on_oom": true,
  "stats_polling_interval_s": 1,
  "free_page_reporting": true
}
```

Free-page reporting stays enabled throughout B–D. Linux returns eligible ranges of already free pages. Balloon inflation can induce additional guest reclaim, including eviction of useful page cache. The host must verify savings independently because a page reported earlier may already cost little physical memory. Deflation makes guest capacity available again. It does not reload evicted data.

**Reference contracts** — [Firecracker API schema](https://github.com/firecracker-microvm/firecracker/blob/v1.19.0/src/firecracker/swagger/firecracker.yaml), [balloon behavior and caveats](https://github.com/firecracker-microvm/firecracker/blob/v1.19.0/docs/ballooning.md), [vsock transport](https://github.com/firecracker-microvm/firecracker/blob/v1.19.0/docs/vsock.md), [production host guidance](https://github.com/firecracker-microvm/firecracker/blob/v1.19.0/docs/prod-host-setup.md).

## 2. Guest and wire protocol

Build a static Rust PID 1. Mount devtmpfs, proc, sysfs, a small /run tmpfs and the work volume. Initialize a guest cgroup v2 subtree for tools. Reap all descendants, handle shutdown signals, and place each tool in its own cgroup before exec. Run it as a dedicated non-root UID with a fixed environment, no inherited control descriptors, no new privileges and resource bounds. Capture both output streams concurrently. Continue draining after truncation.

| Interface | v1 messages |
| --- | --- |
| Host client → daemon | `Create(profile)`, `Exec(session, generation, request_id, tool, args, deadline)`, `WaitBegin(epoch, reason)`, `WaitEnd(epoch)`, `Inspect`, `Destroy`. All session operations carry ID and generation. |
| Daemon → guest | Connect to the VM's vsock UDS, send ASCII `CONNECT 5000\n`, consume `OK <port>\n`, then exchange `Hello`, `Run`, `Cancel`, `Probe`, `Shutdown`. Use a separate probe channel to avoid blocking behind output. |
| Guest → daemon | `Ready`, `Started`, bounded `Output`, exactly one `Exited` per completed command, `Health` or `Error`. Health reports sequence, running groups, persistent worker status, MemAvailable, guest OOM counters and boot ID. |

Use length-prefixed UTF-8 JSON (u32 big-endian, max 64 KiB per frame, 1 MiB captured per stream per command). Include version, generation and request ID. Use a small tool allowlist with typed arguments, relative work paths and no user-supplied shell strings. Reject oversized frames before allocating. Keep request IDs unique per session. Return a cached terminal response for duplicates within a bounded window and reject old IDs after eviction. Never re-execute a command with unknown completion.

On timeout terminate the tool cgroup, escalate after 500 ms, drain output and require an empty group. Treat orphaned activity or failed cleanup as a failed session. A persistent worker, when the negative-control trace requests one, has its own tracked cgroup. Its presence prevents inflation. Probe every second in all modes. A stale, inconsistent or absent probe vetoes reclaim.

## 3. Lifecycle and policy v1

```text
Creating → Ready → Busy → Ready ── eligible wait ──→ Cooling → Reclaiming → Reduced
             ↑       ↑                               │            │           │
             │       └──── queued tool ── Restoring ←┴────────────┴───────────┘
             └──────────────────────────── no queued tool ─────┘
Any state → Stopping → Gone             Error → Quarantine → Stopping
```

The initial release keeps vCPUs available. No VM pause or snapshot is involved. The controller must be able to wake a guest even if its work channel stops responding.

| Mode | Eligibility for inflation |
| --- | --- |
| A · stock | No balloon device. Observe only. |
| B · reporting | Balloon target always zero. Observe native free-page reporting. |
| C · declared wait | Require a live host wait token for model or user input, 3 s uninterrupted quiet, no pending command and two consecutive fresh probes showing no active tools or workers. |
| D · timer | Same gates, size and restoration as C, except use time since the last tool exited and ignore wait tokens. Only eligible after the first tool. |

In C the host issues a wait token only when its agent loop actually enters a waiting phase. Expire tokens after 30 s unless renewed. Ignore old epochs. End the token on command arrival even if a client omits WaitEnd. Handle WaitEnd just ahead of a tool as part of the same timed request in the replay. No advance wake-up hints. In D, only incoming work or safety conditions end a quiet interval.

### One bounded decision per eligible interval

Use the newest guest probe, received within 2 s, and check that the balloon API is responsive and its target and actual values are zero. Trigger on monotonic ticks. The following values are starting hypotheses in [mvp.toml](../bench/mvp.toml). Tune only in the pilot.

```text
available = floor(guest.MemAvailable_bytes / 1048576)
limit     = min(guest_mib - 768, floor(guest_mib / 2))
target    = round_down(min(limit, max(0, available - 384)), 64)
if target < 128: skip this interval
else: set absolute balloon target to target MiB once
```

For a 2048 MiB guest with 1100 MiB available, request 704 MiB. At 450 MiB available, request zero. The controller uses saturating integer arithmetic. Never repeatedly subtract the same available-memory estimate. Use the lower of two fresh guest readings. Skip on missing fields. Record input values and reason codes even on skipped decisions.

- **Inflating** — Poll actual size, enter Reduced within 16 MiB of the target. If progress stalls for 2 s or the operation exceeds 5 s, request zero, disable further inflation for that interval and log the fault. Treat unexpected auto-deflation as pressure and return to zero.
- **Returning to work** — Invalidate the idle epoch immediately. Serialize any in-flight PATCH, then request zero if needed. Check actual size at 20 ms intervals up to 2 s. A stale completion cannot set a new positive target. Dispatch only once actual size is ≤ 16 MiB and the requested target is zero. Time every step. On failure quarantine the VM and count the command as failed. Never silently rerun it elsewhere.
- **Loss of evidence** — On background activity, a lost probe, a token expiry in C or unexpected low guest memory (below 192 MiB), abort reclamation and request zero. On a broken API channel mark the session unhealthy. The host watchdog still enforces the fleet budget.
- **Overload** — Bound the queue to one waiting command per VM. Reject excess requests explicitly and count them as failures. During replay, fixed arrivals continue even when a previous request is late. Stop admission on unsafe host pressure. Do not opportunistically remove slow sessions.
- **Exit** — Refuse new work, cancel timers, request guest shutdown, reap the VMM, then remove only resources owned by this run. Persist launcher IDs and kernel process start times so restart cleanup checks identity before acting. Run teardown tests with injected failures at each launch step.

The balloon depends on guest cooperation. Keep host limits independent of guest statistics. Use only trusted, offline fixtures. Before testing third-party code, separately review launcher privilege separation, filesystem exposure, guest RPC handling, VMM and host hardening, and per-tenant resource isolation.

## 4. What would justify a second version?

If reporting already reclaims most temporary allocations, inspect file cache and refaults before inflating harder. If repeated builds slow down, try a smaller cap or longer delay on development traces. If most idle bytes belong to a live interpreter, ballooning may have little to reclaim. Evaluate hibernation as a separate experiment with its own restore and state-integrity tests. Do not add it to the initial comparison.
