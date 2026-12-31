# PageRoost

**v0.1.2 developer preview** · [Download](https://github.com/tamurtariq/pageroost/releases/tag/v0.1.2) · [Installation](docs/install.md) · [Release notes](docs/release-v0.1.2.md) · [MIT license](LICENSE)

PageRoost gives a developer or AI agent a local Firecracker microVM for a trusted project. Choose a C, C++, Python or shell guest, import a directory and run build and test commands. Each session keeps its own working files, build outputs and job history. The model and orchestrator stay on the host.

Each [runtime image](docs/m20.md) carries one toolchain and a Rust PID 1. The [local agent API](docs/m21.md) supports bounded jobs, cancellation and renewable leases. For long waits between tool calls, choose how much memory to retain.

| Session policy | API create options | What happens while idle |
| --- | --- | --- |
| Warm (default) | Omit both thresholds | Firecracker stays running with native free-page reporting. |
| [Suspend](docs/m22.md) | `idle_ms=5000` | Pause the vCPU and trim private file cache for quick resume. |
| [Checkpoint](docs/m23.md) | `idle_ms=5000, snapshot_ms=120000` with a longer lease | Save RAM and device state to disk, then stop Firecracker. Wake takes longer. Recovery requires the same Linux boot. |

## Try a local coding session

Use x86-64 Ubuntu 24.04 or 26.04 with KVM, systemd and sudo. WSL2 requires nested virtualization. Run this as a normal user in Ubuntu. It downloads and runs the versioned release installer, installs missing C tools and checks the host. See the [manual verification option](docs/install.md#review-the-installer-before-running-it) to inspect it first.

```bash
curl -fsSL https://github.com/tamurtariq/pageroost/releases/download/v0.1.2/get-pageroost.sh | bash
```

The package includes a prebuilt guest kernel and Rust tools. After installation, run the example.

```bash
export PATH="$HOME/.local/bin:$PATH"
pageroost create demo --workspace "$HOME/.local/share/pageroost/0.1.2/examples/vector"
pageroost build demo
pageroost test demo
pageroost stats demo
pageroost list
pageroost destroy demo
```

Expect `PASS vector length`. Substitute your own project directory for the example path. With a Makefile, PageRoost runs the default target and `make test` inside the guest. Without one, it compiles the top-level C files together and runs the resulting program. See [workspace limits and examples](docs/m15.md). If you [build from source](docs/install.md#build-from-source-instead), use `./pageroost` and `./examples/vector` from the checkout.

Use **trusted projects only**. Recipes execute in the guest. Import takes a one-time copy, so changes stay in the guest until destroy discards the writable disk. Native free-page reporting is the default. Omit `--workspace` for the [bundled coding exercise](docs/m14.md).

## Try an agent session

The installer prepares C. Add Python and start the API as the same user.

```bash
pageroost init --runtime python
pageroost serve --workspace-root "$HOME/.local/share/pageroost/0.1.2/examples"
```

In a second terminal, run the example below. It builds the Python project, waits for a checkpoint, restores the guest, checks job history and runs the tests.

```bash
python3 "$HOME/.local/share/pageroost/0.1.2/examples/agent/checkpoint.py"
```

Stop the server with Ctrl+C. Use only trusted local code. Checkpoints can contain secrets in plaintext. Destroying a session discards its private disk and saved state.

## Docker, Nix and Cargo

The Dockerfile and GHCR image still use the **v0.1.1 C runner**. For one disposable build on x86-64 Linux, see the [Docker setup and permissions](docs/m19.md#one-disposable-build-with-docker). The helper supplies `--device /dev/kvm`, `SYS_ADMIN`, a scoped seccomp profile and a read-only project mount. Review and load the supplied AppArmor profile on AppArmor hosts first. Use only trusted code on a dedicated development host.

```bash
docker build -t pageroost:local .
PAGEROOST_IMAGE=pageroost:local bash scripts/run-container.sh ./examples/vector
```

The [distribution guide](docs/m19.md) covers the [public GHCR image](https://github.com/tamurtariq/pageroost/pkgs/container/pageroost), `nix build`, `nix develop` and the crates.io dry run. Nix and Cargo build the host CLI. The Ubuntu installer provides the guest files needed for persistent sessions.

## Recover after a crash

Use `pageroost list` to check the slot. Inspect abandoned sessions with `pageroost recover demo`. For a [parked, unexpired checkpoint](docs/m23.md#storage-and-recovery), use `pageroost recover demo --resume` in a separate terminal. If you accept losing the private disk, `pageroost recover demo --discard` can reclaim a verified orphan and release its slot. Use the agent API to destroy leased sessions. See [recovery, limits and test evidence](docs/m16.md) before handling an unavailable or unverified session.

## Research milestones

The [M24 WSL2 comparison](docs/m24.md) measured 81% less CPU per round and 43% less average memory than M23 at eight sessions. P99 resume improved at four sessions but rose from 661 to 760 ms at eight. All three versions completed the eight-slot limit. Keep in-place suspension for interactive work and opt into checkpoints for long waits. The published v0.1.2 package uses M23.

The [M23 one-hour WSL2 comparison](docs/m23.md#wsl2-ac-benchmark-december-31-2026) measured 75.1 MiB across four checkpointed sessions versus 539.9 MiB with M22 suspension. Mean memory fell 43.0% across the workload. P99 client resume increased from 9.4 to 674.4 ms. All 928 restores passed. Use checkpoints when long idle periods justify the extra disk I/O, CPU time and wake latency.

The [M22 eight-session AC pilot](docs/m22.md#final-implementation) measured 1,065 MiB idle with suspension versus 1,792 MiB on M21. Almost all of the savings came from file cache and kernel memory. P99 readiness rose from 19.3 to 32.5 ms. P99 time to the first verified project test fell from 689 to 134 ms with the revised host and Python guest. Suspension remains opt-in.

The [M20 C workspace pilot](docs/m20.md#sustained-c-workspace-comparison) exercised 6,064 scheduled rebuilds. Four idle sessions used 1,118 MiB of host cgroup memory versus 2,601 MiB on v0.1.1, mostly from smaller private disk copies. M20 ran eight sessions under 3 GiB without hitting the cap. Both versions completed eight. Per-trial latency varied enough that a repeatable p99 improvement remains unproven.

**v0.1 keeps native free-page reporting, unrestricted CPU placement and no build gate by default.** The [M13 AC comparison](docs/m13.md) covered 48 WSL2 fleets and 9,216 timed builds. M13 saved 6.02–7.39% mean memory versus native, with less than 0.2% difference from either M12 or M8. Its p99 stayed within 10% of native or faster in five of twelve rounds. All four policies ran eight sessions, but none met the fixed density budget in every round at any tested size. Adaptive admission remains opt-in.

The [M12 AC study](docs/m12.md) compared 40 WSL2 fleets and 7,168 incremental builds. M12 kept at most three builds in flight and saved **5.95–7.44%** mean memory versus native reporting. M8's static sibling masks alone had lower median p99 at all three sizes. Four and six sessions completed four counterbalanced rounds each. Eight sessions has two matched rounds after AC interruptions. The new `--limit-builds` flag remains opt-in.

The [M11 counterbalanced AC study](docs/m11.md) measured 9,216 incremental builds across 48 WSL2 fleets. M11 saved **6.03–7.39%** mean memory versus native reporting. At eight sessions the median trial p99 was **179.2 ms** for M11, 337.0 ms for M10, 101.3 ms for M8 and 128.6 ms for native. The new `--contention-aware` option reduced use of wide affinity. M8 had lower median p99 at all three sizes with almost identical memory use. M11 remains experimental.

The [M10 WSL2 pilot](docs/m10.md) profiled **72 cold and 2,304 incremental builds** across 12 fleets. M10 saved **6.15–7.48%** of mean fleet memory versus native free-page reporting. Its p99 was lowest at four sessions and highest at eight, where all eight guests slowed together during one build. The new `--isolate-cold-start` option kept the first build out of CPU feedback in every M10 session. Placement widened again on almost all subsequent builds. Scheduling defaults remain unchanged.

The [M9 counterbalanced WSL2 study](docs/m9.md) completed 7,488 builds in 27 matched fleets, with two additional M8 warmup failures retained. M9 saved **6.10–7.36%** in mean memory versus native reporting. At eight sessions the median trial p99 was **75.7 ms for M9**, 61.3 ms for M8's sibling masks and 74.9 ms for native. M9 missed the fixed 62.3 ms density budget in every trial. Adaptive placement is available through `--adaptive-cpu` for experiments. The scheduling default remains unrestricted.

The [M8 WSL2 pilot](docs/m8.md) tested core-first vCPU placement on the M7 guest. With `--spread-vcpus`, p99 was **50.0 ms at four sessions** and **59.3 ms at six**. Mean memory savings versus native reporting were 6.15–7.57% across the primary matrix. At eight sessions, single-thread affinity missed the latency budget twice, including a 1.22 s p99 in the repeat. A separate `--spread-vcpus --allow-siblings` trial reached **57.0 ms** at eight by allowing both threads of each assigned core. Scheduling remains unrestricted by default. No increase in sustainable session density has been established.

The [M7 WSL2 pilot](docs/m7.md) completed 2,496 measured builds across nine fleets. M7 used **18 supervisor streams** across 4, 6 and 8 sessions, compared with 5,367 connections for the M6 control. Both finished without retries. At eight sessions M7 saved **6.43%** mean memory versus native reporting and recorded **98.4 ms p99**, versus 99.0 ms for M6 and 120.1 ms for native. M7 missed the fixed 62.3 ms density threshold at every level. Persistent transport remains opt-in with `--persistent-vsock` on an M7 guest.

The [M6 pulse policy](docs/m6.md) restores capacity as soon as the balloon settles. Select `--policy pulse` for an 832 MiB cap after three seconds of declared idle. The final eight-session check saved **5.46%** over native reporting with **68.2 ms build p99** versus 73.1 ms for native. The initial eight-session pair missed the relative latency target and the longer comparison was interrupted. Neither policy cleared M5's fixed 62.3 ms density threshold in the final check. Native reporting remains the default.

In the [first M5 WSL2 screen](docs/m5.md), all three configurations completed eight concurrent sessions within an 8 GiB fleet cap. PageRoost saved **5.0%** mean memory over native free-page reporting and **15.0%** over stock Firecracker. Its build p99 reached **179.9 ms**, versus 56.6 ms for native reporting and 55.4 ms for stock. Both baselines passed the 62.3 ms budget at eight. Adaptive reclamation showed no density gain. A repeat stopped on vsock errors during the native trial, so capacity remains unconfirmed.

The [M4 pilot](docs/m4.md) compares smaller balloon targets and longer idle intervals against the [M3 controller](docs/m3-results.md). The selected opt-in preset caps inflation at **832 MiB after 5 seconds**. On the cache-heavy trace it cut median time to the next build from 314.5 to 208.7 ms, while using 161 MiB more host memory in late idle. Native reporting remains the default.

```bash
bash scripts/m3-build.sh
bash scripts/m4-session.sh m1
```

In the [WSL2 pilot](docs/m2-results.md), reporting reduced mean host charge by **0.08% for coding alone** and **34.74% with a temporary 768 MiB allocation**. Peak charge barely changed.

## Earlier foreground coding profile

Follow the [M2 build, command and benchmark guide](docs/m2.md). Use the coding image to edit, compile and test a C project, search a 256 MiB corpus and measure host memory. The original M1 smoke test below uses the smaller lifecycle-only image.

```bash
bash scripts/m2-build.sh
sudo "${CARGO_TARGET_DIR:-target}/release/pageroost" create --profile offline-coding-v1 \
  --cache "${PAGEROOST_M2_CACHE:-$HOME/.cache/pageroost-m2}" --mode reporting
```

## Boot one guest

See the [M1 build and operations guide](docs/m1.md) for Linux prerequisites and WSL instructions. Run these commands from a trusted checkout. Only the jailer supervisor step needs elevated privileges.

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

See the [M0 runbook](docs/m0.md) for host requirements, diagnostics, and replay instructions. A successful smoke test verifies local accounting. Full benchmark readiness also requires KVM, more resources and the pinned VMM tools.

**Decision to make** — Can the same host run more independent sessions if we reclaim guest memory while tools are idle and give capacity back before the next command? The hard case is a second build that needs the cache we just evicted. Count the time to get that cache back.

## Design and experiments

| Document | Use it to |
| --- | --- |
| [M6 results and runbook](docs/m6.md) | Compare pulse reclamation with fresh native controls and the M5 latency budget |
| [M5 results and runbook](docs/m5.md) | Compare concurrent sessions under a fixed memory cap and replay the evidence |
| [M4 results and runbook](docs/m4.md) | Compare memory, build latency and restoration across adaptive settings |
| [M3 runbook](docs/m3.md) | Exercise the controller, repeat the baseline comparisons and inspect recovery |
| [M2 operator guide](docs/m2.md) | Run the coding workload, paired controls, timeline and fault suite |
| [Implementation sequence](docs/implementation.md) | Assign milestones, build the Cargo workspace and check each merge gate |
| [Runtime design](docs/architecture.md) | Implement the VM lifecycle, guest protocol and memory policy |
| [Benchmark contract](docs/benchmark.md) | Reproduce the comparison, calculate capacity and interpret failures |
| [Experiment settings](bench/mvp.toml) | Review exact starting values, replay order and acceptance criteria |

M2 through M4 tested pairs of VMs. M5 supports up to eight concurrent sessions in a single fleet. The full capacity protocol requires a dedicated reference machine.

## Original research goals

1. **Build the measurement path first.** Compare untouched allocation behavior (A) with native free-page reporting (B) on the same upstream Firecracker binary. Validate the idle signal using a deterministic, offline replay.
2. **Test the controller.** Add bounded balloon inflation during declared waits (C). Compare it with B and with a timer-only policy (D). Keep the same guest alive through all transitions.
3. **Publish a capacity curve.** Seek at least 25% lower mean charged memory than B at equal load, followed by at least 25% higher tested session capacity at the latency budget. Doubling capacity is a stretch goal. If a timer works just as well, ship the simpler policy. If B wins, publish the harness and findings.

## Boundaries

One x86-64 Linux host, trusted benchmark fixtures, no guest network, one command at a time per VM. Keep unmodified Firecracker and a supported Linux guest. The host runs the agent loop or trace player. The VM keeps the repository, processes and cache alive. Host cgroups bound resource use.

Snapshots, live cloning, custom kernel patches, GPU access, distributed placement, untrusted public workloads and SDKs wait until the experiment justifies them. A concurrency result alone establishes neither production isolation nor multi-tenant readiness.
