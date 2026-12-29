# PageRoost M2 · What free-page reporting returned to the host

[Reproduce the experiment](m2.md) · [Per-session measurements](../bench/results/m2-wsl.csv)

**The coding-only workload used about 754 MiB per session in both configurations.** With an additional 768 MiB allocation that was touched and freed, reporting saved 453 MiB on average over a minute. The observed benefit came after the allocation ended. Both configurations still needed the same peak headroom.

## Results on one WSL2 host

Each number is the average of the per-session measurements across equal-duration runs. A is stock Firecracker without a balloon. B is the same binary with its native free-page reporting enabled and the balloon target held at zero. Both boot the same PageRoost guest.

| Workload | Paired runs | Commands per arm | A mean MiB | B mean MiB | Lower charge with B | A / B mean sampled peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Edit, compile, test, verify and search | 2 | 18 | 754.17 | 753.57 | 0.60 MiB (0.08%) | 754.8 / 755.1 |
| Same work plus a temporary 768 MiB allocation | 4 | 40 | 1,304.15 | 851.12 | 453.03 MiB (34.74%) | 1,521.8 / 1,522.0 |

All 116 scheduled commands returned the expected output. The two slots retained independent versions of a C program across requests. Each test checked one million inputs. Each grep scanned 256 MiB and found 65,536 matching lines. Warm-up, final verification and four control commands are excluded from the count. The paired mean reductions for the mixed runs ranged from 34.48% to 34.92%.

Median scheduled-to-response latency for A / B was 23.9 / 25.3 ms for coding alone and 30.8 / 31.4 ms for the mixed workload. The mixed p95 was 2,112 / 2,105 ms, dominated by the allocation itself. With only 18 coding-only commands per arm the nearest-rank p95 is the maximum. These samples cannot establish a latency guarantee or a repeatable coding-only improvement.

## Where the memory went

These are individual observations in MiB from the first seed 5 mixed run, rounded to the nearest MiB. Each cell lists A / B.

| Elapsed | Host cgroup charge | Firecracker PSS | Guest MemAvailable |
| --- | ---: | ---: | ---: |
| 14 s, before allocation | 755 / 754 | 348 / 347 | 1,969 / 1,969 |
| 18 s, after both bursts exited | 1,522 / 1,522 | 1,112 / 1,112 | 1,763 / 1,765 |
| 25 s | 1,522 / 921 | 1,112 / 512 | 1,818 / 1,820 |
| 45 s | 1,522 / 765 | 1,112 / 356 | 1,969 / 1,969 |

The configured 2,048 MiB is the guest RAM capacity. Guest MemAvailable includes memory Linux estimates it could reclaim, including part of the file cache. The two guests saw almost identical available memory even after their host charges diverged. Reporting let the host release backing for eligible free pages. The average VMM proportional set size (PSS) fell from 894.7 to 441.5 MiB in the mixed trace. The host session cgroup also charged about 394 MiB of file cache from private image staging plus supervisor and kernel overhead. These views overlap and should never be summed.

### Controls

Two separate 42-second controls ran without coding warm-up. Each guest held 768 MiB for five seconds. In the last five seconds, A averaged 1,233.7 MiB and B averaged 481.5 MiB. With an otherwise identical zero-target balloon and reporting disabled, B0 averaged 1,234.9 MiB against B at 481.1 MiB. B dropped by 753.4 and 753.5 MiB from its respective peaks. Attaching the device alone did little. No measured arm received an inflation request.

A separate live test verified actual balloon size at 256 MiB and then zero. A second allocation succeeded and the same compiled program still passed. The test also covered cancellation, malformed frames, stale boot IDs, duplicate requests, disconnected clients, bounded output, deadlines and eviction of old results.

## Scope and audit trail

- Two simultaneous jailed guests, one vCPU each, shared a 6 GiB no-swap cgroup on WSL2 kernel 6.18.33.2-microsoft-standard-WSL2. Each 60-second window followed warm-up. Slots swapped between runs for each seed. The mixed trace used seeds 5 and 17. Coding alone used seed 5 with the burst removed. Host charges were sampled every 250 ms and integrated over time. PSS and guest available memory were sampled every second.
- All eight paired windows completed with 16 distinct guest boots. The 1,784 paired observations included the window endpoints. No fleet OOM, swap use or increase in host full memory pressure was observed. A preliminary attempt stopped before measurement due to an incorrect second-slot socket path. The corrected block ran from the start.
- The frozen inputs were Firecracker v1.19.0, guest Linux 6.12.123-pageroost, GCC 15.2.0, GNU Make 4.4.1, ld 2.46 and grep 3.12. The measured rootfs SHA-256 was `4e3850ebf293fa35100ee92ca1079d375ea1a146bfb4403f63e32a2bbed186c4`. A later build had different Rust binary hashes. Both Rust binaries had byte-identical executable sections across builds and both images passed the live suite. Only the frozen image contributed measurements.
- Local data is in `runs/m2/pilot02` and `runs/m2/natural`. Each manifest includes the image, driver, CLI and VMM fingerprints. The second driver added the coding-only schedule. Rebuild the interactive timeline with `python3 bench/m2/report.py runs/m2/pilot02 --natural runs/m2/natural`. Use fresh directories for new trials.
- This pilot measures native reporting in stock Firecracker. It leaves open whether an adaptive PageRoost policy can reduce the coding-only footprint without hurting the next build. Longer isolated runs on a dedicated host are needed for density and tail-latency claims.
