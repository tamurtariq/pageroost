# PageRoost M27: review report

**Status: source review and native Mac checks complete. Independent microVM test pending.** Reviewed at `13f758508b112caecb53a62cbcd7b33bd3d1d4a4` (main). M27 `7a60d01` is an ancestor. No guest has been booted for this report so far. Findings below come from reading the code unless marked otherwise.

## Decision

- **Next preview:** fix findings 1 and 2 first, and run the agent lifecycle on real KVM at the release commit.
- **Adaptive timing:** keep it opt-in. The published data does not show that it predicts returns (finding 3).
- **Most important blocker:** a checkpoint that runs out of disk can stop other sessions checkpointing for the rest of their leases (finding 1).
- **Next experiment:** rerun M26 against M27 with independent, randomized arrivals per agent. Compare mean memory, writes per verified job and p99.

## Findings in priority order

### 1. A failed save keeps its partial RAM file, and low disk disables checkpoints for the whole lease
**High · logic confirmed by reading, not reproduced · predates M27**

- **Where:** `crates/cli/src/vm/api/snapshot.rs:187-189`, `crates/cli/src/vm/api/lease.rs:248-256`, `crates/cli/src/vm/recovery.rs:97`
- **What happens:** `save()` never removes `save-memory` after an error, so a partial file stays until the session ends. The preflight needs only 768 MiB free, while `docs/m23.md` says RAM storage can approach 4 GiB per session. Two writers, the default limit, can pass that check against the same free space.
- **Why it spreads:** any `save()` error before the checkpoint commits sets `failed = true` for the lease. That includes the preflight failing before Firecracker captured anything. The stated reason, that a diff may reset KVM dirty bits, applies only after line 189. One full disk can therefore disable checkpointing in every session that next tries to save.
- **Impact:** guests stay suspended with RAM resident, which removes the main memory benefit. `snapshot_failed` does report it.
- **Reproduce (disposable host):** leave under 768 MiB free in `/srv`, let one idle session reach `snapshot_ms`, then free the space. Expected: a later save succeeds. By the code: `snapshot_failed` stays true.
- **Fix:** delete `save-memory` and `save-state` on failure, treat errors before capture as retryable with backoff, and size the space check from the image.
- **Regression test:** separate pre-capture from post-capture errors, and assert retry and cleanup for each.

### 2. The source launcher can silently run an older build
**Medium · confirmed by reading**

- **Where:** `pageroost:6-7`
- **What happens:** every source checkout shares `~/.cache/pageroost/m20/target/release/pageroost`. After a `git pull` or a fresh clone, `serve`, `create` and `doctor` use whatever was last built. Only `init` rebuilds an existing binary. M27 source also reports version `0.1.2`, the same as the M23 release.
- **Impact:** someone can test or benchmark the wrong revision without noticing. Following the handoff's `init` step avoids it.
- **Fix:** record the git SHA at build time, print it in `--version` and `doctor`, and refuse or rebuild on a mismatch.

### 3. M27's write savings follow from the benchmark's fixed arrival order
**Medium · confirmed by replaying the schedule through the policy rule**

- **Where:** `crates/policy/src/lifecycle.rs:39`, `docs/m27.md` results table
- **What happens:** the rule looks only at the previous interval. With a 4 s delay it defers when that interval was 8 s or less. In the published schedule, half the 4.35 s and 6.5 s waits follow a 12 s wait and half follow a short one. Every 12 s wait follows a short one.

| Wait, 8 sessions | Share of rounds predicted to checkpoint | Published M27 commits |
| --- | --- | --- |
| 4.35 s | 2 of 4 | 12, against 26 for M26 |
| 6.5 s | 2 of 4 | 32 of 64 |
| 12 s | 4 of 4, always after the full 8 s | 64 of 64 |

- **Meaning:** "saved half the writes" at 6.5 s reflects the sequence, not a property of 6.5 s waits. The rule was wrong for every 12 s wait, which is where memory rose from 429 to 765 MiB with no write saving. A different order would give different totals.
- **Also:** p99 rests on two passes per size and is the second or third slowest call. The report already says so.

### 4. A restore that times out may leave a checkpoint that can never be resumed
**Medium · hypothesis**

- **Where:** `crates/cli/src/vm/api/snapshot.rs:262-292`
- **What happens:** the guest is running once line 262 returns. If it does not answer within 4 s, the VMM is killed and the checkpoint kept. If the guest wrote to `work.ext4` in that window, the timestamp check rejects every later attempt. Rejecting is the safe choice, but the workspace is lost after what may be a brief host stall.
- **Test:** delay the first status reply past 4 s with a guest write in flight, then retry.

### 5. Heartbeats wait behind a checkpoint save
**Low to medium · confirmed by reading, impact not measured**

- **Where:** `crates/cli/src/vm/api/lease.rs:81,248`
- **What happens:** the session lock is held for the whole save, and a heartbeat checks the time only after getting it. A heartbeat sent before expiry can be rejected if the save ends after expiry. This matters mainly for short leases and slow disks, since the snapshot call alone may take up to 30 s.

### 6. Tool output keeps the first 4 KiB and drops the end
**Medium for agents · confirmed by reading**

- **Where:** `crates/guest/src/jobs/resources.rs:31`
- **Impact:** build and test failures usually report at the end, so an agent can lose the line it needs. The limit is documented, but which end is kept is not obvious. Keep a head and a tail.

### 7. `PAGEROOST_CHECKPOINT_WRITERS` does not reach normal sessions
**Low · confirmed by reading**

- **Where:** `crates/cli/src/vm/sessions.rs:153-168`, `writers.rs:113`, `docs/m25.md`
- **What happens:** `systemd-run` receives only the lease, disk and slot variables, so setting this on `serve` has no effect.

### 8. CI never exercises the agent lifecycle on KVM
**Medium coverage gap · confirmed**

- **Where:** `.github/workflows/check.yml`
- **What happens:** `adaptive.py` and the other agent examples are only syntax-checked. Real boots run only in the manual distribution workflow, for the v0.1.1 one-shot path. Suspend, checkpoint, restore and recovery have no automated check. `check.yml` also uses `actions/checkout@v4` by tag, while the distribution workflow pins SHAs.

### 9. The Mac plan covers little of M27, and two suites fail unclearly on macOS
**Medium coverage gap, low documentation issue · confirmed by running**

- **Where:** `crates/cli/src/main.rs:1-9`, `tests/m15`, `tests/m20`, `docs/macos-e2e.md`
- **What happens:** the CLI modules compile only on Linux. Only 21 of 78 Rust tests run on a Mac, and none of the 49 in `crates/cli`. `tests/m15` and `tests/m20` are described as needing no KVM, but fail on macOS because they use `os.O_PATH` and `realpath -m`.
- **Fix:** add the Linux-target Clippy command to the Mac plan and skip those suites on macOS with a clear message. Run `rustup toolchain install` first, because the plan relies on auto-installation that Rustup warns may stop working.

## Codex's review questions

| Question | Answer |
| --- | --- |
| First pause | No history, so it checkpoints at the normal delay unless CPU or I/O is busy. |
| Rapid returns | Defers up to twice the delay. |
| Slow build | Work time counts in the interval, so frequent use can look infrequent. Documented. |
| Several pressure signals | Low memory wins, then the deadline, then I/O, CPU and recent activity. |
| Missing telemetry | Unknown headroom counts as low memory and requests a save. Missing PSI is ignored. |
| Can a deferred save block a returning tool? | No. The lock is released on every deferral and on writer contention. A save already in progress does block it. |
| Can it bypass writer admission? | No. Every path to `save()` goes through `writers::acquire()`. |
| Old leases and bindings | Compatible. `adaptive_idle` defaults to false, false is omitted, and a unit test covers both. |
| Duplicate jobs | Same ID and payload replays the cached result. A changed payload conflicts. Only the last 32 are kept. |
| Supervisor loss | Parked checkpoints can be reattached after a full digest check. Anything ambiguous is refused. |

**Workloads.** Adaptive timing suits agents that keep returning within about twice the checkpoint delay on a host with spare memory. Use fixed timing when memory is the constraint or waits alternate between short and long.

## What is solid

- Paths, UIDs and vsock IDs come from eight compiled-in slots, never from callers.
- The workspace importer drops to the calling user, refuses symlinks and nested mounts, and detects files changing during the copy.
- The API checks the peer UID, caps frame size and time, and does not automatically replay a job whose outcome is unknown.
- Firecracker, jailer, kernel and release archives are pinned by digest.
- No common token or private-key patterns turned up in the git history. All relative links and anchors in 53 Markdown files resolve.
- The headline M27 percentages match the published CSV files.

## Product scope

The trusted, offline, single-user scope is stated clearly. The limits most likely to block real coding agents are the 10 s tool timeout, 16 MiB import, 4 KiB output, one vCPU and no way to export results. I would put output tails, longer jobs and artifact export ahead of more scheduling work. The README leads with v0.1.2 while the handoff covers M27, so a build that states its own revision would help both.

## Environment

| Item | Result |
| --- | --- |
| Mac | Intel Core i7-8559U, x86_64, 16 GB, Darwin 24.6.0 |
| macOS and tools | macOS 15.7.7, command line tools 26.2, Python 3.14.4 |
| Rust | 1.95.0, installed in an isolated temporary folder for this review |
| Linux KVM target | None available, Mac only |

## Test evidence

| Check | Machine | Status | Evidence |
| --- | --- | --- | --- |
| M27 CSV and limitations review | Mac | PASS | Percentages recomputed. See finding 3 for interpretation. |
| Launcher refuses Linux-only setup | Mac | PASS | `init` and `doctor` print the x86-64 Ubuntu with KVM requirement |
| Formatting | Mac | PASS | `cargo fmt --all --check`, 1.31 s |
| Clippy | Mac | PASS | `-D warnings`, 12.88 s |
| Locked Rust tests | Mac | PASS | 21 passed: policy 15, protocol 1, replay 5. 13.43 s |
| Lifecycle policy tests | Mac | PASS | 2 passed, 0.12 s |
| M0 replay | Mac | PASS | 5.0 GiB·s, mean 1,342,177,280 bytes, 0 failed commands |
| Python example | Mac | PASS | 1 test |
| Linux-only refusal | Mac | PASS | Exit 1, `pageroost requires a Linux KVM host` |
| Clippy for `x86_64-unknown-linux-gnu` | Mac | PASS | Extra to the plan. Compiles and lints the Linux code without running it. |
| Benchmark tooling, `tests/m18`, `tests/m22` | Mac | PASS | Extra to the plan. 72, 3 and 2 tests. |
| `tests/m15`, `tests/m20` | Mac | FAIL, Linux-only | m15: 14 errors. m20: 12 errors, 1 failure. See finding 9. |
| `tests/m17` | Mac | NOT RUN | It executes `install.sh`, which the plan rules out on a Mac |
| Clean checkout | Mac | PASS | No tracked changes |
| Codex plan: Linux guest checks | Linux | BLOCKED | No x86-64 Ubuntu KVM machine is available. This makes it a partial review under Codex's plan. |
| Independent microVM test | Mac-hosted VM | PENDING | Still running |

The key Mac checks were run twice: formatting, workspace tests, Linux-target Clippy, M0 replay, the refusal and `tests/m15`. Durations are from the first run.

First successful build took about 24 s after a 100 s toolchain download. The plan's Mac instructions worked as written.

## Coverage gaps

- The disk-full and restore-timeout cases above, on real KVM.
- Guest wall-clock time after a long checkpoint. I found no host-to-guest time sync, and M22, M23 and M27 do not mention it.
- The optional balloon, CPU placement and build-admission policies got a lighter read. They are off by default.
- Dependencies were not checked against an advisory database.
