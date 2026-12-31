# Suggested changes for Codex: PageRoost M27

Reviewed at `13f758508b112caecb53a62cbcd7b33bd3d1d4a4`. The reviewer changed no code. Items 1 and 2 were reproduced twice each on real Firecracker guests under CPU emulation. The rest come from reading the code. Confirm each one on real KVM hardware before fixing it. Full reasoning is in [the review report](m27-macbook-review.md).

**Start from current main.** Line numbers refer to `13f7585`. M28 and M29 landed during the review and do not fix items 1 to 3. M28's independent-arrival test already covers part of item 4, so check what remains before rerunning it. See [changes on main](m27-macbook-review.md#changes-on-main-since-this-review).

## Before the next preview

### 1. Make a missed restore check recoverable, or clearly final
- **File:** `crates/cli/src/vm/api/snapshot.rs:262-292`
- **Problem:** the guest runs before it is confirmed. If the 4 s check fails, the guest may have changed `work.ext4`, and every retry then fails with `snapshot integrity mismatch`. `stats` still reports a healthy checkpoint.
- **Suggest, one of:**
  - Keep the running guest and go on checking it, with a longer deadline under host pressure, before killing it.
  - Copy the 64 MiB `work.ext4` before resuming, and restore that copy if the check fails.
  - At minimum, return a distinct final error and mark the checkpoint unusable in `stats` and `list`.
- **Do not** relax the integrity check. It correctly refuses mismatched memory and disk.
- **Accept when:** a restore that misses its deadline after a guest disk write either succeeds on retry or reports a final error, and a successful retry keeps the job history.

### 2. Make failed checkpoint saves recoverable
- **Files:** `crates/cli/src/vm/api/snapshot.rs` (`save`), `crates/cli/src/vm/api/lease.rs:248-256`, `crates/cli/src/vm/recovery.rs:97`
- **Problem:** a failed save leaves `save-memory` on disk. Any error before commit also disables checkpoints for the lease, even when Firecracker captured nothing.
- **Suggest:**
  - Remove `save-memory` and `save-state` when a save fails before commit.
  - Return separate errors for before and after `transport::snapshot`. Retry the first kind with backoff. Keep the permanent disable for the second.
  - Replace the fixed 768 MiB check with one based on the expected image size, and account for simultaneous writers.
- **Accept when:** a session that hits low disk checkpoints normally after space is freed, a failed capture leaves no partial files, and a failure after capture still disables further incremental saves.

### 3. Make the running build identifiable
- **Files:** `pageroost:6-7`, CLI version output, `crates/cli/src/vm/doctor.rs`
- **Problem:** all source checkouts share one cached binary, only `init` rebuilds it, and M27 reports `0.1.2`.
- **Suggest:** embed the git SHA, show it in `--version` and `doctor`, and stop with a clear message when it differs from the checkout. Give unreleased source a development version.
- **Accept when:** changing revision without rebuilding is refused or rebuilt, never run silently.

## Before changing the adaptive default

### 4. Rerun M27 with randomized arrivals
- **Files:** `docs/m27.md`, private lab harness
- **Problem:** the policy uses only the previous interval, and the benchmark repeats one fixed order. That order explains the commit counts at 4.35, 6.5 and 12 seconds.
- **Suggest:** use independent, seeded arrivals per agent with several seeds, for both M26 and M27. Report mean memory, writes per verified job and p99 per seed. Add a note on the order effect to `docs/m27.md` now.
- **Accept when:** the memory and write results hold across seeds. Until then keep `adaptive_idle` opt-in.

## Investigate

### 5. Heartbeats during a save
- **File:** `crates/cli/src/vm/api/lease.rs:81,248`
- **Suggest:** measure heartbeat delay during saves with short leases on a slow disk. If renewals are lost, let them proceed without the lock held for the whole save.

## Smaller improvements

| # | Where | Suggestion |
| --- | --- | --- |
| 6 | `crates/guest/src/jobs/resources.rs:31` | Keep the start and end of tool output. Errors are usually at the end. |
| 7 | `crates/cli/src/vm/sessions.rs:153-168`, `docs/m25.md` | Forward `PAGEROOST_CHECKPOINT_WRITERS` to the supervisor, or document that normal sessions ignore it. |
| 8 | `.github/workflows/` | Add a KVM job that runs the four `examples/agent` scripts plus recovery. Pin `actions/checkout` by SHA in `check.yml`. |
| 9 | `docs/m22.md`, `docs/m23.md` | State what happens to guest wall-clock time after a pause or restore. |

| 10 | `docs/macos-e2e.md`, `tests/m15`, `tests/m20` | Add Clippy for `x86_64-unknown-linux-gnu` to the Mac plan, skip the Linux-only suites on macOS, and run `rustup toolchain install` first. |

## Test status

The native Mac checks passed. An exploratory microVM test under emulation passed the core lifecycle, all four agent examples and most recovery cases. It failed on items 1 and 2. The Docker image was not tested. Codex's Linux guest checks are blocked because no x86-64 Ubuntu KVM machine is available. Please run sections 2 and 3 of `docs/macos-e2e.md` on one before release.
