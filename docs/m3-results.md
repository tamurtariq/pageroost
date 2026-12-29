# M3 · The cost of reclaiming guest cache

[Reproduce the pilot](m3.md) · [Per-session results](../bench/results/m3-wsl.csv) · [M2 measurements](m2-results.md)

**Keep native reporting as the default for the small coding workload.** A 1 GiB balloon request did little when the guest held only a few hundred MiB of cached files. Under synthetic cache pressure, the adaptive mode reduced the late-idle host charge by 288 MiB, but the next incremental build took about 252 ms longer.

## What we compared

Each row below is a paired comparison on one WSL2 host. A is stock Firecracker with no balloon, B has native reporting and a zero balloon target, C applies the original declared-wait policy, and E adds the file-cache check. E was developed after the initial pilot showed little value in inflating a small working set. This is exploratory data. The [M3 guide](m3.md) explains the exact schedules, modes and admission rules.

| Workload and baseline | Builds per arm | Mean host MiB, baseline / E | Late idle MiB, baseline / E | Median build ms, baseline / E |
| --- | ---: | ---: | ---: | ---: |
| Coding alone, B | 2 | 753.9 / 753.5 | 754.2 / 753.8 | 56.3 / 60.8 |
| Coding plus 768 MiB burst, B | 2 | 877.0 / 876.0 | 856.7 / 852.2 | 50.5 / 48.9 |
| Build first after idle, A | 10 | 754.6 / 754.3 | 754.6 / 753.7 | 47.6 / 54.1 |
| Build first after idle, B | 10 | 754.2 / 753.9 | 753.8 / 753.5 | 53.2 / 49.4 |
| Cache pressure then build, A | 3 | 1,770.9 / 1,551.9 | 1,848.3 / 1,428.9 | 57.6 / 242.4 |
| Cache pressure then build, B | 6 | 1,759.5 / 1,588.0 | 1,847.5 / 1,559.7 | 97.6 / 350.0 |

Values use per-VM cgroup memory.current, including the Rust controller, VMM and private image cache. Mean charge is time-weighted over each complete window. Late idle averages the final second before each scheduled wake or the end of a declared wait at the window boundary. The two B/E cache trials swapped slots. Their reported memory averages weight each equal-length trial equally. Build medians pool individual scheduled-to-response measurements across both assignments. Each A/E row uses a separate paired run. Compare the two arms within each row since host timing varied substantially.

### Why the build-first test matters

On M2's trace the first command after a wait is search. An edit also runs before GCC. Measuring only that later build could hide the cost paid by the first command. In the dedicated wake and cache tests, restoration starts at the planned build arrival. The agent never supplies an advance wake hint.

E skipped all inflation opportunities in the ordinary coding, mixed and small build-first tests. The observed differences of about 1 MiB or less are too small to claim savings. The earlier M2 mixed mean was 1,304.1 MiB with A and 851.1 MiB with B. M3's instrumented image and timing differ, so compare E to the simultaneous B guest. Crediting the M2 reporting effect to the new controller would overstate its benefit.

### What happened over 100 cycles

The original declared-wait policy C and reporting-only B each ran 100 edit, wait, build and test cycles over 400 seconds. Both guests completed all 300 commands with an unchanged boot identity and the expected value on every test. C issued 100 inflation requests, reached tolerance 100 times and confirmed 100 restorations. The median observed time to settlement was 250 ms, limited by the polling interval. Median restoration took 166 ms. There were no recorded safety aborts or controller read retries.

| Metric | B · reporting | C · declared |
| --- | ---: | ---: |
| Mean host charge | 755.57 MiB | 755.65 MiB |
| Median build | 52.8 ms | 204.8 ms |
| p95 build | 68.6 ms | 262.9 ms |
| Median guest-side build | 45.6 ms | 36.1 ms |
| Session CPU time | 20.9 s | 53.5 s |

This short wait is a stress test for repeated restoration. The target was often held for only a fraction of a second. C's added latency and CPU bought no measurable host memory reduction here. E's short ten-build pairs in the first table are separate runs.

### Cache pressure exposed the tradeoff against native reporting

The cache diagnostic adds a sequential read of a 1,088 MiB sparse file to the existing 256 MiB search. This intentionally fills guest file cache without adding a gigabyte of real source code. The controller issued six requests for 1,024 MiB. Four reached the target tolerance before the next command. The first build of each run arrived while inflation was still in progress, with last sampled actual sizes of 681 and 645 MiB. All six wakes confirmed restoration before dispatch. Neither guest had a tool or guest OOM.

- **Memory** fell by 171.5 MiB (9.7%) over the full windows and by 287.8 MiB (15.6%) in late idle. Mean VMM PSS fell by 172.6 MiB while the per-session host file charge stayed close to 394.3 MiB. Both arms still peaked near 1,850 MiB.
- **Responsiveness** deteriorated. Median end-to-end build latency rose from about 98 to 350 ms. Median guest-side tool time was 81 versus 88 ms. Returning the balloon to zero took a median 238 ms. These are separate distributions. The medians do not add exactly.
- **Reuse and CPU** also matter. E recorded 266,146 guest file refaults across the two sessions, versus zero in B. Mean CPU time per 48-second session rose from 8.70 to 12.62 seconds. File refaults count pages returning to the working set, and do not measure physical disk traffic.

The separate stock A/E check produced the same direction of change. All three requests reached tolerance before wake. E used 419.4 MiB less in late idle (22.7%), while median build latency rose by 184.8 ms. This comparison includes both native reporting and the policy. Only the B/E comparison isolates the additional policy effect.

### Negative control

With all wait labels removed, C made no inflation requests. D, the timer policy, made five over its session, counting warm-up and final verification. The two measured builds in D had a median of 129.8 ms, versus 59.1 ms in C. Two samples illustrate the timing hazard but cannot establish a latency distribution.

## Scope and exclusions

- Nine accepted paired windows contained 18 independent boots, 3,225 paired observations and 886 verified commands including 270 builds. Across all modes there were 114 inflations, 112 observed settlements and 114 confirmed returns to zero. The counts include controller actions around the measured windows. No guest or fleet OOM or fleet swap was recorded.
- Single WSL2 machine, two simultaneous guests, 1 vCPU and 2 GiB guest RAM each, a 6 GiB no-swap fleet, Firecracker v1.19.0, Linux 6.12.123-pageroost, GCC 15.2.0 and Make 4.4.1. This is a development pilot with shared host resources. It does not establish eight-session density, production p99 or a win on the full benchmark contract.
- The first long run lost host connections. Both supervisors stopped and the incomplete block under `runs/m3/retention` was excluded. The new transport coalesces request writes, logs more context, allows bounded read-only reconnects and refuses to resubmit an unknown command. Multiple changes were made together, so the original failure's exact cause remains uncertain.
- The first short B/E wake pair charged 778.7 MiB of host file cache to B and 394.3 MiB to E. Its VMM PSS measurements were nearly identical. That pair remains in the raw pilot and is excluded from the comparison. The repeat pre-read shared files from outside the fleet and restored balanced charges. Only matched pairs appear in the tracked CSV.
- The CLI and guest image are frozen across reported comparisons. The CLI SHA-256 is `4e43bbd2f446cbd30d92049d9f7fcd62c8c21585d7c764171d4aa0991c9fca74`. The measured rootfs SHA-256 is `33c741f3f088263abdfadb0b9a48f82a05160b4bdfbfcb676878c07cc7d2c9ea`. The manifests retain driver revisions, configuration and tool versions. Raw artifacts are local under `runs/m3`.

Rebuild the local report with `python3 bench/m3/report.py runs/m3/pilot runs/m3/rerun runs/m3/stock`. This regenerates the paired CSV and standalone interactive HTML under `runs/m3/pilot`. Both the incomplete attempt and the file-charge imbalance remain available for audit.

The next experiment should vary idle duration and balloon cap while tracking the cost of the first useful command. A shorter wake path or smaller target would have to offset the extra CPU and cache refaults before making this policy the default.
