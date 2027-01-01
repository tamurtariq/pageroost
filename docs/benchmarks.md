# PageRoost benchmarks and research history

| Study | Workload | Main finding |
| --- | --- | --- |
| [M46](m46.md) · incomplete pilot | Four concurrent Python sessions on one AC-powered WSL2 boot | Lean startup cut initial minor faults by 24%. First-test latency did not improve against the same upstream compact VMM. The reverse run awaits AC. |
| [M45](m45.md) | Four concurrent Python file tests, two WSL2 boots | Pre-faulting reduced KVM exits but raised first-test p99 from 1,018 to 1,345 ms against the identical build with it off. Keep it disabled. |
| [M44](m44.md) · opt-in experiment | Four concurrent Python file tests after restore on WSL2 | Narrow repeat wake reduced observed first-test p99 from 3,202 to 1,398 ms. Parked memory stayed near 112 MiB. The 500 ms target remains open. |
| [M40](m40.md) · source experiment | Four WSL2 boots, identical binaries, two CPU and two file tests per burst | Neither setting met 500 ms first-test p99. Keep placement off by default. |
| [M39](m39.md) · source experiment | Four concurrent Python sessions with guest CPU and fault markers | Median last test went from 709 to 560 ms and 591 to 544 ms. The effect of vCPU placement remains inconclusive. |
| [M38](m38.md) · source experiment | Four concurrent Python wakes on two WSL2 boots | Major faults fell 34% compared with M37. Observed resume p99 improved, but first-test p99 was effectively unchanged. |
| [M37](m37.md) · source experiment | Four Python sessions returning together across two WSL2 boots | Median last resume improved on both boots. First-test timing varied and major faults increased. |
| [M36](m36.md) · source experiment | 104 measured returns per path and 100 paired stats requests | A parked stats request took about 0.7 ms less. Variable launch and load times prevented a reliable conclusion about end-to-end latency. |
| [M35](m35.md) · source experiment | 26 four-session bursts per client path | Median time until all four tests passed was 637 ms directly and 825 ms in MCP blocks. Memory differed between direct blocks for an unknown reason. |
| [M34](m34.md) · source experiment | Import, build and test 1,024 or 1,920 files via Python API and MCP | On the larger fixture, median time through test fell 2.9% directly and 7.5% with a fresh adapter. |
| [M30](m30.md) · source experiment | First verified test after eight simultaneous or independent returns | Against a fresh M29 run, pooled first-test p99 fell from 746 to 406 ms and mean memory fell 6%. Independent resume p99 rose from 216 to 228 ms. |
| [M29](m29.md) · source experiment | Eight simultaneous restores after 12 seconds and independent agent arrivals | Synchronized p99 resume fell from 648 to 288 ms versus M28. Pooled mean memory stayed within 1 MiB. Synchronized first-test p99 rose to 1,064 ms. |
| [M28](m28.md) · source experiment | Eight sessions, burst and independent arrivals on WSL2 | Compared with M27, shorter delays reduced mean memory 20.6% but increased writes per job 33.2% and p99 resume from 414 to 606 ms. |
| [M27](m27.md) · source experiment | Mixed idle intervals with four and eight sessions on WSL2 | At eight, adaptive timing cut writes 29% but raised mean memory 29% and resume p99 from 407 to 473 ms. Remains opt-in. |
| [M26](m26.md) · source experiment | Four and eight sessions on WSL2 | Eight-session p99 resume fell from 3,129 ms on M25 to 1,013 ms with zero limit events. M24 resumed faster at 477 ms and hit the limit. |
| [M25](m25.md) · source experiment | Four and eight sessions on WSL2 | At eight sessions, 881 memory-limit events fell to zero. Pooled p99 resume rose from 1.67 to 3.47 seconds. |
| [M24](m24.md) · source experiment | Repeated saves and restores | At eight sessions the candidate used 81% less CPU per round than M23, with slower p99 resume. |
| [M23](m23.md) · v0.1.2 | Four sessions, one-hour checkpoint soak | 928 successful restores. Idle charge fell from 539.9 to 75.1 MiB versus suspension. |
| [M22](m22.md) | Eight sessions, in-place suspension | Idle charge fell from 1,792 to 1,065 MiB. Readiness p99 rose. |
| [M20](m20.md) | C developer guest versus v0.1.1 | Smaller private disk copies reduced idle charge. Both versions completed eight sessions. |
| [M13](m13.md) | Concurrent builds | Adaptive admission missed the latency target in seven of twelve rounds. Native reporting stayed the default. |

Each row compares controls from the same study. Fleet size, fixtures, idle windows and timing endpoints vary across studies. A lower resident memory charge alone does not establish higher session density. See the [measurement contract](benchmark.md), [results files](../bench/results/) and [current installation guide](install.md).

## Milestone index

| Phase | Guides and evidence |
| --- | --- |
| Boot and measurement | [M0 accounting](m0.md) · [M1 KVM boot](m1.md) · [M2 stateful commands](m2.md) · [M2 results](m2-results.md) |
| Memory reclamation | [M3 controller](m3.md) · [M3 results](m3-results.md) · [M4 tuning](m4.md) · [M5 density](m5.md) · [M6 latency](m6.md) |
| Transport and scheduling | [M7 vsock](m7.md) · [M8 CPU placement](m8.md) · [M9 adaptive placement](m9.md) · [M10 guest profiling](m10.md) · [M11 host profiling](m11.md) · [M12 staggering](m12.md) · [M13 admission](m13.md) |
| Developer preview | [M14 sessions](m14.md) · [M15 imports](m15.md) · [M16 recovery](m16.md) · [M17 packaging](m17.md) · [M18 bootstrap](m18.md) · [M19 distribution](m19.md) |
| Agent lifecycle | [M20 guest profiles](m20.md) · [M21 agent API](m21.md) · [M22 suspension](m22.md) · [M23 checkpoints](m23.md) |
| Studies leading to v0.1.3 | [M24 restore and CPU](m24.md) · [M25 checkpoint scheduling](m25.md) · [M26 restore latency](m26.md) · [M27 adaptive lifecycle](m27.md) · [M28 bounded delays](m28.md) · [M29 concurrent restores](m29.md) · [M30 Python startup](m30.md) |

## Research milestones

The [M25 checkpoint admission pilot](m25.md) reduced memory pressure during simultaneous saves. All four eight-session M25 blocks avoided memory-limit events. CPU and latency results varied across repeats. Keep the full data, including the slow confirmation block, when evaluating this change.

The [M24 WSL2 comparison](m24.md) measured 81% less CPU per round and 43% less average memory than M23 at eight sessions. P99 resume improved at four sessions but rose from 661 to 760 ms at eight. All three versions completed the eight-slot limit. Keep in-place suspension for interactive work and opt into checkpoints for long waits. The v0.1.2 package used M23. The [v0.1.3 preview](release-v0.1.3.md) includes the later work through M30 and checkpoint recovery fixes. The study results below describe the individual revisions tested.

The [M23 one-hour WSL2 comparison](m23.md#wsl2-ac-benchmark-december-31-2026) measured 75.1 MiB across four checkpointed sessions versus 539.9 MiB with M22 suspension. Mean memory fell 43.0% across the workload. P99 client resume increased from 9.4 to 674.4 ms. All 928 restores passed. Use checkpoints when long idle periods justify the extra disk I/O, CPU time and wake latency.

The [M22 eight-session AC pilot](m22.md#final-implementation) measured 1,065 MiB idle with suspension versus 1,792 MiB on M21. Almost all of the savings came from file cache and kernel memory. P99 readiness rose from 19.3 to 32.5 ms. P99 time to the first verified project test fell from 689 to 134 ms with the revised host and Python guest. Suspension remains opt-in.

The [M20 C workspace pilot](m20.md#sustained-c-workspace-comparison) exercised 6,064 scheduled rebuilds. Four idle sessions used 1,118 MiB of host cgroup memory versus 2,601 MiB on v0.1.1, mostly from smaller private disk copies. M20 ran eight sessions under 3 GiB without hitting the cap. Both versions completed eight. Per-trial latency varied enough that a repeatable p99 improvement remains unproven.

**v0.1 keeps native free-page reporting, unrestricted CPU placement and no build gate by default.** The [M13 AC comparison](m13.md) covered 48 WSL2 fleets and 9,216 timed builds. M13 saved 6.02–7.39% mean memory versus native, with less than 0.2% difference from either M12 or M8. Its p99 stayed within 10% of native or faster in five of twelve rounds. All four policies ran eight sessions, but none met the fixed density budget in every round at any tested size. Adaptive admission remains opt-in.

The [M12 AC study](m12.md) compared 40 WSL2 fleets and 7,168 incremental builds. M12 kept at most three builds in flight and saved **5.95–7.44%** mean memory versus native reporting. M8's static sibling masks alone had lower median p99 at all three sizes. Four and six sessions completed four counterbalanced rounds each. Eight sessions has two matched rounds after AC interruptions. The new `--limit-builds` flag remains opt-in.

The [M11 counterbalanced AC study](m11.md) measured 9,216 incremental builds across 48 WSL2 fleets. M11 saved **6.03–7.39%** mean memory versus native reporting. At eight sessions the median trial p99 was **179.2 ms** for M11, 337.0 ms for M10, 101.3 ms for M8 and 128.6 ms for native. The new `--contention-aware` option reduced use of wide affinity. M8 had lower median p99 at all three sizes with almost identical memory use. M11 remains experimental.

The [M10 WSL2 pilot](m10.md) profiled **72 cold and 2,304 incremental builds** across 12 fleets. M10 saved **6.15–7.48%** of mean fleet memory versus native free-page reporting. Its p99 was lowest at four sessions and highest at eight, where all eight guests slowed together during one build. The new `--isolate-cold-start` option kept the first build out of CPU feedback in every M10 session. Placement widened again on almost all subsequent builds. Scheduling defaults remain unchanged.

The [M9 counterbalanced WSL2 study](m9.md) completed 7,488 builds in 27 matched fleets, with two additional M8 warmup failures retained. M9 saved **6.10–7.36%** in mean memory versus native reporting. At eight sessions the median trial p99 was **75.7 ms for M9**, 61.3 ms for M8's sibling masks and 74.9 ms for native. M9 missed the fixed 62.3 ms density budget in every trial. Adaptive placement is available through `--adaptive-cpu` for experiments. The scheduling default remains unrestricted.

The [M8 WSL2 pilot](m8.md) tested core-first vCPU placement on the M7 guest. With `--spread-vcpus`, p99 was **50.0 ms at four sessions** and **59.3 ms at six**. Mean memory savings versus native reporting were 6.15–7.57% across the primary matrix. At eight sessions, single-thread affinity missed the latency budget twice, including a 1.22 s p99 in the repeat. A separate `--spread-vcpus --allow-siblings` trial reached **57.0 ms** at eight by allowing both threads of each assigned core. Scheduling remains unrestricted by default. No increase in sustainable session density has been established.

The [M7 WSL2 pilot](m7.md) completed 2,496 measured builds across nine fleets. M7 used **18 supervisor streams** across 4, 6 and 8 sessions, compared with 5,367 connections for the M6 control. Both finished without retries. At eight sessions M7 saved **6.43%** mean memory versus native reporting and recorded **98.4 ms p99**, versus 99.0 ms for M6 and 120.1 ms for native. M7 missed the fixed 62.3 ms density threshold at every level. Persistent transport remains opt-in with `--persistent-vsock` on an M7 guest.

The [M6 pulse policy](m6.md) restores capacity as soon as the balloon settles. Select `--policy pulse` for an 832 MiB cap after three seconds of declared idle. The final eight-session check saved **5.46%** over native reporting with **68.2 ms build p99** versus 73.1 ms for native. The initial eight-session pair missed the relative latency target and the longer comparison was interrupted. Neither policy cleared M5's fixed 62.3 ms density threshold in the final check. Native reporting remains the default.

In the [first M5 WSL2 screen](m5.md), all three configurations completed eight concurrent sessions within an 8 GiB fleet cap. PageRoost saved **5.0%** mean memory over native free-page reporting and **15.0%** over stock Firecracker. Its build p99 reached **179.9 ms**, versus 56.6 ms for native reporting and 55.4 ms for stock. Both baselines passed the 62.3 ms budget at eight. Adaptive reclamation showed no density gain. A repeat stopped on vsock errors during the native trial, so capacity remains unconfirmed.

The [M4 pilot](m4.md) compares smaller balloon targets and longer idle intervals against the [M3 controller](m3-results.md). The selected opt-in preset caps inflation at **832 MiB after 5 seconds**. On the cache-heavy trace it cut median time to the next build from 314.5 to 208.7 ms, while using 161 MiB more host memory in late idle. Native reporting remains the default.

```bash
bash scripts/m3-build.sh
bash scripts/m4-session.sh m1
```

In the [WSL2 pilot](m2-results.md), reporting reduced mean host charge by **0.08% for coding alone** and **34.74% with a temporary 768 MiB allocation**. Peak charge barely changed.

## Earlier foreground coding profile

Follow the [M2 build, command and benchmark guide](m2.md). Use the coding image to edit, compile and test a C project, search a 256 MiB corpus and measure host memory. The original M1 smoke test below uses the smaller lifecycle-only image.

```bash
bash scripts/m2-build.sh
sudo "${CARGO_TARGET_DIR:-target}/release/pageroost" create --profile offline-coding-v1 \
  --cache "${PAGEROOST_M2_CACHE:-$HOME/.cache/pageroost-m2}" --mode reporting
```

## Boot one guest

See the [M1 build and operations guide](m1.md) for Linux prerequisites and WSL instructions. Run these commands from a trusted checkout. Only the jailer supervisor step needs elevated privileges.

```bash
rustup target add x86_64-unknown-linux-musl
bash scripts/firecracker.sh
bash guest/build.sh
cargo build --release --locked -p pageroost
sudo "${CARGO_TARGET_DIR:-target}/release/pageroost" smoke --cache "${PAGEROOST_CACHE:-$HOME/.cache/pageroost-m1}"
```

The smoke command boots one network-free guest, validates PID 1 and both disks, confirms the balloon reporting feature and requests a clean poweroff. Use `create`, `inspect` and `destroy` for an interactive lifecycle.

## Run M0

From the repository root with Rustup and a native linker installed, verify the workspace and replay a four-second fixture.

```sh
cargo test --workspace --locked
cargo run --locked -p pr-bench -- summary tests/golden/regular
```

The fixture should yield **5 GiB·s** and a **1.25 GiB** mean. On Linux with a systemd user manager and delegated cgroup v2 memory and CPU controllers, run the live checks independently.

```sh
sh scripts/delegated.sh smoke
sh scripts/delegated.sh doctor --json
```

See the [M0 runbook](m0.md) for host requirements, diagnostics, and replay instructions. A successful smoke test verifies local accounting. Full benchmark readiness also requires KVM, more resources and the pinned VMM tools.

**Decision to make** — Can the same host run more independent sessions if we reclaim guest memory while tools are idle and give capacity back before the next command? The hard case is a second build that needs the cache we just evicted. Count the time to get that cache back.

## Design and experiments

| Document | Use it to |
| --- | --- |
| [M6 results and runbook](m6.md) | Compare pulse reclamation with fresh native controls and the M5 latency budget |
| [M5 results and runbook](m5.md) | Compare concurrent sessions under a fixed memory cap and replay the evidence |
| [M4 results and runbook](m4.md) | Compare memory, build latency and restoration across adaptive settings |
| [M3 runbook](m3.md) | Exercise the controller, repeat the baseline comparisons and inspect recovery |
| [M2 operator guide](m2.md) | Run the coding workload, paired controls, timeline and fault suite |
| [Implementation sequence](implementation.md) | Assign milestones, build the Cargo workspace and check each merge gate |
| [Runtime design](architecture.md) | Implement the VM lifecycle, guest protocol and memory policy |
| [Benchmark contract](benchmark.md) | Reproduce the comparison, calculate capacity and interpret failures |
| [Experiment settings](../bench/mvp.toml) | Review exact starting values, replay order and acceptance criteria |

M2 through M4 tested pairs of VMs. M5 supports up to eight concurrent sessions in a single fleet. The full capacity protocol requires a dedicated reference machine.

## Original research goals

1. **Build the measurement path first.** Compare untouched allocation behavior (A) with native free-page reporting (B) on the same upstream Firecracker binary. Validate the idle signal using a deterministic, offline replay.
2. **Test the controller.** Add bounded balloon inflation during declared waits (C). Compare it with B and with a timer-only policy (D). Keep the same guest alive through all transitions.
3. **Publish a capacity curve.** Seek at least 25% lower mean charged memory than B at equal load, followed by at least 25% higher tested session capacity at the latency budget. Doubling capacity is a stretch goal. If a timer works just as well, ship the simpler policy. If B wins, publish the harness and findings.

## Original experiment boundaries

These boundaries describe the initial research plan. The [current preview](../README.md) now includes optional same-boot checkpoints.

One x86-64 Linux host, trusted benchmark fixtures, no guest network, one command at a time per VM. Keep unmodified Firecracker and a supported Linux guest. The host runs the agent loop or trace player. The VM keeps the repository, processes and cache alive. Host cgroups bound resource use.

Snapshots, live cloning, custom kernel patches, GPU access, distributed placement, untrusted public workloads and SDKs wait until the experiment justifies them. A concurrency result alone establishes neither production isolation nor multi-tenant readiness.

## Four Python sessions on v0.1.3

The README animation replays samples from the public v0.1.3 Linux archive on Ubuntu 24.04.4 under WSL2. It holds the opening, parked and final frames for readability. The clock shows elapsed time since all builds returned. Session labels are aliases. This is a terminal-style rendering of measurements, not a CLI command.

| Seconds | State | Four sessions combined |
| ---: | --- | ---: |
| 0.008 | Four Python builds passed | 864.6 MiB |
| 5.908 | Suspended | 347.7 MiB |
| 11.374 | Checkpointed | 44.1 MiB |
| 11.921 | All four tests passed after wake | 477.7 MiB |

To repeat, start the [local API](install.md#add-runtimes-and-connect-an-agent) with the examples directory as the workspace root on an empty host. Create four Python sessions with workspace `python`, `ttl_s=150`, `idle_ms=5000` and `snapshot_ms=10000`. Build concurrently with job ID 1. Poll session stats and read `/sys/fs/cgroup/system.slice/pageroost-mN.service/memory.current` for slots 1 through 4 about every 150 ms. Sum the bytes and divide by 1,048,576. After all four park, wait 600 ms and run test ID 2 concurrently. Check each exit code and boot identity, then destroy the sessions.

This sum includes charged file cache. It excludes disk space and host work outside the four session cgroups. These are point samples from a single run with no control arm. The M23 study used a separate measurement setup.
