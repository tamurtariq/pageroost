# Benchmark contract · v1

[Overview](../README.md) · [Design](architecture.md) · [Frozen-input template](../bench/mvp.toml)

**Primary question** — At eight active sessions on the same machine, does C reduce mean host memory charged to the fleet by at least 25% versus B, with at most 10% higher end-to-end p99 command latency? Then measure how many sessions actually meet a common latency budget. Eight sessions and the thresholds are design choices, not measured performance.

## 1. Comparisons and controls

| Arm | Stock Firecracker | Free-page reporting | Balloon target | Question |
| --- | --- | --- | --- | --- |
| A | Yes | No device | N/A | What does an unmodified fixed-size VM cost? |
| B | Yes | On | Always zero | What does upstream reporting already save? |
| C | Yes | On | Declared waits + quiet probes | What does the proposed controller add? |
| D | Yes | On | Quiet timer + same probes | Does knowing the agent phase matter? |

Run the same launcher, daemon, probes, VM image, instrumentation, guest workload and wait events in every arm. B–D use identical device settings and polling. A lacks a balloon, so its comparison includes the cost of adding that device. B is the primary baseline. C vs A is the end-to-end comparison. C vs D tests the value of the signal. Never label the entire difference between A and C as policy savings.

### Reference machine

- Dedicated x86-64 Linux/KVM host with 32 GiB RAM, local SSD, cgroup v2, PSI, access to process accounting and enough CPU for the pilot. Set `memory.max=25769803776` and `memory.swap.max=0` on a fresh fleet subtree. Keep the other 8 GiB outside this cap for the OS, observer and safety margin. Verify limits by reading them back. Do not change global settings on a shared machine.
- Fix the CPU set, NUMA placement, governor, guest page size, memory backing, disk cache mode and work-disk provisioning. Use a dedicated host with KSM off and a fixed transparent huge-page policy. Record effective settings. No remote downloads or external API calls. If a different host is used, define a separate experiment and repeat every arm.
- Before each block record CPU model, core topology, microcode, RAM, storage, host kernel and command line, cgroup tree, swap, PSI, host free space, guest kernel/config, boot args, VMM/jailer hashes, tool versions, image/fixture hashes, controller revision, policy config hash and seed. Refuse mixed builds in paired comparisons.
- Use the same pre-warmed read-only base image and fixture backing files across arms. Pre-read shared inputs identically from outside the measured cgroup before each trial. Log initial host MemAvailable and file cache. Reset each work disk from the same template into a private file with identical allocation semantics. No global cache dropping. Track changes in host memory alongside cgroup charges to detect shifts in shared-page accounting.
- Create a new fleet cgroup and fresh guests per trial. Start at the same fixed launch rate (two VMs/s), stagger initial work only after all guests are ready, then warm up. Tear down after collecting final counters. Require all VMM PIDs gone, the fleet empty and idle host memory within 5% of its pre-block reference for 10 consecutive seconds before the next arm. Investigate drift rather than silently skipping runs.

See [cgroup v2 memory accounting](https://docs.kernel.org/admin-guide/cgroup-v2.html), [pressure stall information](https://docs.kernel.org/accounting/psi.html) and [Firecracker's balloon documentation](https://github.com/firecracker-microvm/firecracker/blob/v1.19.0/docs/ballooning.md).

## 2. Prove the instruments work

1. **Positive control** — In A and B, allocate 768 MiB anonymous memory, write one nonzero byte per 4 KiB page, hold for 5 s, release and wait 30 s. Capture the rise and fall in leaf anonymous charges and process PSS. Confirm reporting negotiation via guest driver evidence, plus a repeatable drop in B after release. If ambiguous, repeat isolated with an unfragmented guest and inspect negotiated features and guest config. Do not treat an unverified B as a valid baseline.
2. **Actuation** — In a diagnostic VM request 256 MiB, observe target and actual values, then request zero and verify recovery and command execution. Test a second allocation after recovery. Page counts and host memory can move by different amounts.
3. **State retention** — Keep a file and long-lived worker with a monotonic counter across a declared wait. Verify boot ID, file digest, counter continuity and zero positive PATCHes while the worker is active. Repeat with a late command arriving mid-inflation and a missing heartbeat.
4. **Negative control** — Run the primary tools with all wait labels removed. C should match B apart from measurement noise. Check the action log for zero inflation. If C differs materially without any actions, resolve the confounder before interpreting results.
5. **Measurement overhead** — Repeat B with expensive PSS collection disabled. If the p99 changes by over 2% across paired pilot trials, move PSS to diagnostic runs and freeze that choice for all arms.

## 3. Deterministic workload

Use one checked-in, generated offline repository. Include generator seed, a 256 MiB searchable text corpus, a small multi-file C project, pinned compiler and make, deterministic tests and a manifest of expected matches and outputs. Build single-threaded. Each edit toggles a source constant using the iteration index. Each test checks the compiled program against the current constant. Verify also checks a session-specific file created during boot. A first clean build happens during warm-up. Use incremental builds thereafter. Keep tool commands, expected files and inputs identical for every arm.

| Offset in 60 s cycle | Operation | What it exercises |
| --- | --- | --- |
| 0, 2 s | Edit and search | Persistent workspace and sequential reads |
| 5, 10, 12 s | Build, test, verify | Compiler, process startup and consistency |
| 15 s | Touch and release 768 MiB, then declare model wait | Already-free pages and cached files |
| 30, 32 s | Search and edit | First tool after reclaim and cache reuse |
| 37, 40 s | Build and test, then declare model wait | Second working set and extended idle time |

The unlabelled 5 s gaps test unnecessary timer-driven reclaim. Specified waits begin only on successful command exit, last until the next scheduled request and never look ahead. Do not issue a wait token if a newer command is already pending. Use the exact arrays in [mvp.toml](../bench/mvp.toml).

**Open-loop schedule.** Assign each session a phase in 10 ms increments using the first eight bytes of SHA-256 of UTF-8 `seed:session_index` interpreted as unsigned big-endian modulo 6000. Multiply by 10 ms, add to the offsets and wrap modulo 60 s. Indices start at zero. Start the first complete cycle at each session's phase. Fill the initial partial minute before the two common warm-up minutes, so the first measured edit has a valid prior state. Use a shared 900 s observation window for 15 measured cycles. Count commands by scheduled arrival in that window, drain outstanding commands to deadline after the window and stop memory integration exactly at the boundary.

Schedule each command at its original timestamp even if the prior one is slow. Timestamp from planned arrival through queueing, restoration, guest execution and host receipt of the terminal response, using one host monotonic clock. Timeouts occur 10 s after scheduled arrival. Record late, skipped, rejected and failed requests explicitly. Excluding failed requests from the latency sample never makes a failed run qualify. Compare 8 × 15 × 10 = **1,200 scheduled commands per arm per seed**. Twelve seeds yield 14,400 commands per arm.

### Additional traces, reported separately

| Trace | Change from primary | Failure it should expose |
| --- | --- | --- |
| Free-only | Anonymous burst and release, no file scan | Taking credit for native reporting |
| Cache reuse | Scan the same corpus before and after each wait | Evicting a useful cache |
| Continuous | No wait labels, new tool every 2 s | Reclaim during intensive work |
| Persistent worker | Background worker updates counter throughout | False idle detection |
| Synchronized wake | Remove phase offsets | Simultaneous capacity restoration and CPU contention |

Run these first as diagnostics with the two pilot seeds. Repeat any trace used to make a public quantitative claim with frozen inputs, the full holdout protocol and its own denominator. The synthetic coding workload supports a claim about that trace. Confirm on independently collected, sanitized real tool timings before generalizing to real agents.

## 4. Measurements and formulas

| Source | Sampling | Use |
| --- | --- | --- |
| Fleet `memory.current` | 250 ms plus exact window boundaries | Primary charged bytes, accounting for controller and helper overhead |
| Fleet and VM leaves | 1 s and before/after | `memory.stat` anon/file/kernel, refaults, `memory.events`, `memory.swap.current`, `cpu.stat`, `io.stat`, CPU/memory/I/O pressure |
| VMM `smaps_rollup` | 5 s if overhead permits | PSS and anonymous memory cross-check |
| Host `/proc/meminfo`, PSI and CPU | 1 s | Host-wide side effects and saturation |
| Guest probes and balloon stats | 1 s plus wake acknowledgements | Available memory, OOM counters, workers, target vs actual, freshness |
| Tool and policy events | Each transition | Scheduled/queued/dispatched/done times, command type, result, wait epoch, action and reason |

Use the fleet parent once. Its accounting includes descendants. Never add its leaves, sum RSS across guests, or estimate physical savings from configured RAM, balloon size or guest MemAvailable. `memory.peak` may include startup, so report it as lifetime high water separately from the sampled in-window peak. A host-charged byte includes cache and kernel charges and is not necessarily unreclaimable DRAM.

For paired run i, compute the following before summarizing across seeds.

```text
mean_bytes(X,i)    = sum(bytes[k] * (t[k+1] - t[k])) / window_duration
GiB_seconds(X,i)   = mean_bytes(X,i) * window_seconds / 2^30
savings(C,B,i)     = 1 - mean_bytes(C,i) / mean_bytes(B,i)
latency_ratio(i)   = p99(C,i) / p99(B,i)
cpu_cost(X,i)      = delta_fleet_cpu_usage_usec / verified_commands
capacity_gain(C,B) = largest_passing_N(C) / largest_passing_N(B)
```

Use left-continuous sample holding from each sample to the next with boundary samples. Sort successful end-to-end latencies and take rank ceil(0.99 × count), one-based. Report p50, p95 and p99 overall, by tool and separately for first commands after model waits. Report wake-control time and subsequent tool time separately to reveal cache misses. Include throughput, deadline misses, failures, CPU per command, disk read/write bytes, refaults, pressure, peak memory and OOM counts. Show the raw numerator and denominator for every ratio.

## 5. Execution order and analysis

1. **Pilot.** Seeds 5 and 17 only. Use the two warm-up cycles and three measured cycles per arm. The eight pilot trials require 24 measured minutes plus setup, warm-up and reset. Check fixture timing at low load and observe each failure mode. If A or B cannot support eight sessions on this machine, reduce the fixed load before freezing and document a new experiment version. Do not drop failed C runs.
2. **Freeze.** Store binaries, config, manifest, schedule, thresholds and analysis revision. Holdout seeds are in the TOML. For each seed, run all four arms consecutively in the assigned balanced order. Cycle through ABDC, BCAD, CDBA and DACB. No simultaneous competing arms on the same machine. The primary experiment alone requires 48 trials, 12 measured host-hours, plus warm-up, reset and teardown.
3. **Pair by seed.** Report median paired savings and median paired latency and CPU ratios. Resample entire paired seed blocks with replacement 10,000 times, using the recorded analysis RNG algorithm, version and seed. Use equal-tailed 95% percentile intervals for each median. Do not treat individual commands as independent experiments. Show all twelve block values. Interpret small differences cautiously.
4. **Validate.** A missing run, configuration drift, >1% missing fleet samples or >1 s fleet gap makes a block incomplete. Preserve artifacts, explain the cause and repeat the whole block only for verified instrumentation or external host failure. An OOM, controller failure, timeout or tool error caused by the configuration is a failed outcome. Never silently discard it. No claim from incomplete data.
5. **Capacity.** Use the separate procedure below. Never infer density by inverting memory savings.

### Capacity search under a common service target

Set the absolute p99 budget once to 1.10 × median holdout p99 of B at eight sessions. The budget applies to every arm and session count. Keep per-session arrivals and fleet resources fixed. A passing trial must return a verified result by deadline for every scheduled command. Reconcile terminal records against the original list of request IDs. Missing, duplicated, rejected, incorrect or late results fail the trial. Guest or host OOMs, restarts, watchdog trips and instrumentation gaps beyond tolerance also prevent a pass. The observed p99 must meet the absolute budget.

- Screen each arm at 8, 12, 16, …, 48 sessions using two pilot seeds with three measured cycles after normal warm-up. Stop at first failing level. Never exceed a failed safety limit. Search the intervening counts in steps of one.
- Confirm the candidate and next higher count with four predetermined confirmation seeds, full 15-cycle runs and balanced arm order wherever applicable. Require all four trials to pass at the candidate. Move down on a failure or up if the higher count passes. At a safety stop, report the failing trial without forcing additional unsafe repeats. Recheck any non-monotonic boundary. Reuse identical valid fixed-load trials at eight.
- At the ceiling report ≥48 and identify censored ratios. If B has no passing level, report no ratio. If CPU or storage saturates first, label the limit and report memory at equal load. A CPU-limited experiment cannot establish a RAM-density benefit.
- Outside the budget, sample host MemAvailable once per second. Stop if it stays below 2048 MiB for 3 s, host memory PSI full stalls exceed 10% of a rolling 10 s window (delta `full total` in microseconds / 10,000,000), or any OOM or data-integrity failure occurs. Save evidence before cleanup. A fleet cap is essential even with a watchdog.

### Decision rules

| Result | Action |
| --- | --- |
| C vs B lower 95% bound on savings ≥25%, upper bounds on p99 ratio ≤1.10 and CPU ratio ≤1.15, all scheduled commands verified by deadline and zero safety failures | Equal-load gate passes. Inspect per-tool regressions and test capacity. |
| Confirmed C/B capacity ≥1.25 at the same absolute budget | Density gate passes. A 2× result remains a stretch objective. |
| C saves ≥5% vs D at the lower confidence bound without worse median p99, or C meets the latency gate while D fails it | Keep lifecycle hints. Otherwise prefer D if it passes the same gates vs B. |
| Intervals cross a threshold | Inconclusive. Report uncertainty. Plan a new frozen run before claiming a win. |
| C and D improve on A alone, or neither controller beats B | Prefer upstream reporting if B beats A within the latency budget. Otherwise retain A. Publish the negative result and identify which pages remain resident. |

## 6. Reproduction package

Proposed commands after implementation, run on the benchmark Linux host.

```sh
pr-bench doctor --config bench/mvp.toml
pr-bench prepare --config bench/mvp.toml --out runs/v1
pr-bench run --dir runs/v1 --stage controls
pr-bench run --dir runs/v1 --stage pilot
pr-bench freeze --dir runs/v1
pr-bench run --dir runs/v1 --stage fixed
pr-bench run --dir runs/v1 --stage capacity
pr-bench report --dir runs/v1
```

Store `runs/v1/{manifest.json,experiment.toml,schedule.json,checksums.txt}` plus `<stage>/<seed>/<N>/<arm>/<attempt>/` containing `events.jsonl`, `samples.jsonl`, `results.jsonl`, `health.json` and `stderr.log`. Include schema version, run ID, monotonic timestamp in ns, session ID and generation where applicable. Sample records carry scope, counter name, numeric value and unit. Tool records include expected and observed digest, scheduled/start/end times and terminal reason. Keep failed attempts immutable.

Generate a Markdown report, raw paired CSV, capacity CSV and three figures with units and sample counts. Show memory over time aligned to tool boundaries, memory saved against p99 change, and p99 against session count with the fixed budget line. Include all arm configurations and indicate stopped or censored points. Publish only synthetic artifacts scrubbed of machine identifiers and credentials.
