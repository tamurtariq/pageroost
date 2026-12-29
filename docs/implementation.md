# Implementation plan · first release

[Overview](../README.md) · [Runtime design](architecture.md) · [Benchmark contract](benchmark.md)

**Deliverable** — A local Rust CLI and daemon, a bootable guest, and a reproducible experiment that compares upstream Firecracker memory behavior with two controller policies. The benchmark and its raw results are the main release artifacts. A negative outcome is publishable.

Estimate **6–8 engineering weeks for one experienced Rust/Linux engineer**, assuming a dedicated KVM machine is already available. Reserve additional machine time for repeated capacity trials. Re-estimate after the first working image and pilot. Production sandbox security, distribution packages and a public service are outside this estimate.

## Proposed repository

The [M0 runbook](m0.md) describes the current workspace. Create additional implementation directories as their first tests land.

```text
pageroost/
├── README.md
├── Cargo.toml                   # virtual workspace, shared dependencies and profiles
├── Cargo.lock
├── rust-toolchain.toml
├── justfile                     # stable commands for build, smoke, replay and report
├── crates/
│   ├── protocol/src/            # versioned messages, framing, validation, errors
│   ├── policy/src/              # deterministic state reducer and simulated clock
│   ├── firecracker/src/         # Unix HTTP client, vsock bridge and process handles
│   ├── host/src/                # pageroostd, VM actors, registry, cgroups and metrics
│   ├── launcher/src/            # narrow launcher, jail setup and verified cleanup
│   ├── guest/src/               # pr-init, mounts, child reaper, tool groups, probes
│   ├── cli/src/                 # pageroost local client
│   └── bench/src/               # pr-bench, doctor, replay, watchdog and sampling
├── guest/
│   ├── kernel/                  # pinned base config plus required kernel fragment
│   ├── rootfs/                  # Buildroot defconfig, overlay, locked tool inputs
│   ├── build.sh                 # build guest artifacts on Linux
│   └── manifest.lock            # hashes, sources and build metadata
├── bench/
│   ├── mvp.toml                 # proposed v1 inputs
│   ├── fixtures/                # generator, memory helper, test oracle, digests
│   ├── traces/                  # coding-v1 and diagnostic schedule definitions
│   ├── schemas/                 # versioned manifest, event, sample and result formats
│   └── analysis/                # offline Python CLI, locked deps and report tests
├── tests/
│   ├── fake-vmm/                # scripted HTTP/vsock replies, stalls and reordering
│   ├── kvm/                     # real guest lifecycle and balloon checks
│   └── golden/                  # tiny hand-computable event logs and expected report
├── docs/
│   ├── architecture.md
│   ├── implementation.md
│   └── benchmark.md
├── .github/workflows/           # ordinary CI plus separately gated KVM tests
└── runs/                        # ignored raw artifacts and reports
```

### Dependency and build decisions

- Use stable Rust with a committed toolchain and lockfile. Keep `policy` synchronous and independent. Share only protocol types and codecs between guest and host. Use Tokio for host I/O, Serde for versioned records and a Unix-socket HTTP client for the Firecracker API. Validate only the subset of the upstream schema used here.
- Build the guest supervisor separately for `x86_64-unknown-linux-musl`. Use a pinned Linux 6.12.y guest as the initial candidate and record the exact patch, config and compiler in the image lock. Start from a working Firecracker-compatible configuration. Trim drivers only after a passing boot and memory smoke test.
- Use Buildroot for the base filesystem and a pinned, relocatable offline compiler/tool bundle for the benchmark profile. Buildroot's normal cross-build does not supply a full native development environment. Plan the compiler, libc headers, linker, make, search tool, runtime libraries and fixture explicitly. Verify them in-guest with networking absent. Avoid shrinking the OS and changing the workload in the same experiment.
- Build an uncompressed kernel ELF, read-only ext4 root image, private work-disk template and signed or checksum-verified input manifest. Store large files outside Git. Use fixed source versions, a fixed build epoch and deterministic fixture generation. Compare independent build manifests and document any non-reproducible image metadata.
- Linux is required for KVM trials. Policy, protocol, trace generation and offline report tests should run on a normal workstation without KVM, including Windows where practical. Use a dedicated Linux worker for host integration. Never give an unreviewed pull request access to a privileged self-hosted runner.

## Delivery sequence

### M0 · Environment and observation contract — days 1–3

1. Create the workspace, pin compiler and VMM, add formatting, linting and unit tests. Define a TOML schema with unknown-field rejection and validate all units and bounds.
2. Implement `pr-bench doctor`. Check x86-64 KVM access with a test VM creation, delegated cgroup v2 CPU/memory/I/O controllers, PSI, process accounting, host RAM, storage space, matching jailer/VMM versions and the ability to create and clean an isolated group.
3. Define the run manifest, immutable attempt IDs, monotonic event format and experiment fingerprint. Implement the fleet sampler, watchdog and offline summary before writing any policy. Test them against a bounded local memory helper in a disposable cgroup.
4. Prepare golden logs covering a regular interval, irregular sample spacing, boundary clipping, missing sample, failed command and zero denominator. Example — 2 GiB for 1 s followed by 1 GiB for 3 s must yield 5 GiB·s and a 1.25 GiB mean.

**Exit** — A second operator can run preflight, inspect precise failures and regenerate the same golden summary without KVM. The helper's allocation is visible in its parent and is counted exactly once.

### M1 · Boot and manage a single VM — days 4–8

1. Build the kernel, root disk and writable volume. Verify built-in KVM guest support, virtio MMIO discovery, block, ext4, console, devtmpfs, proc, sysfs, tmpfs, cgroups, memory accounting, vsock and balloon drivers. Check the resolved config for `CONFIG_ACPI`, `CONFIG_PCI`, `CONFIG_VIRTIO_MMIO`, `CONFIG_VIRTIO_BLK`, `CONFIG_VSOCKETS`, `CONFIG_VIRTIO_VSOCKETS`, `CONFIG_VIRTIO_BALLOON`, `CONFIG_MEMORY_BALLOON` and `CONFIG_PAGE_REPORTING`. Use ACPI discovery and disable the deprecated MMIO command-line device mechanism. Boot-test all capabilities.
2. Implement the jailed launcher with a profile allowlist. Add a temporary foreground guest init for boot diagnostics, then replace it with `pr-init`. Implement handshake, probe and graceful stop.
3. Implement the Firecracker API subset and vsock handshake from the [boot sequence](architecture.md). Add per-step deadlines and rollback. Test invalid image, stale socket, CID collision, boot timeout and VMM death.
4. Implement `pageroost create`, `inspect` and `destroy`. Repeat the boot/stop cycle 50 times, measuring API-ready and guest-ready times separately.

**Exit** — Zero leaked VMM processes, sockets, private disks or populated cgroups after 50 normal cycles and injected startup failures. Guest identity and config match the manifest.

### M2 · Stateful commands and controls — days 9–13

1. Implement bounded Exec, Cancel, WaitBegin and WaitEnd. Track actual tool cgroups, reap descendants and report exit, truncation and timeout. Exercise retry, partial frames, stale generations, duplicate IDs and a crashed client.
2. Generate the offline fixture and expected outputs. Add tool IDs for edit, search, build, test, verify and burst. Confirm file continuity across commands, independent writes across VMs, and failed writes to the root volume.
3. Add multi-VM actor scheduling, fixed open-loop replay, startup staggering and deterministic phases. Implement modes A and B first. Run the two-guest smoke test and the reporting and actuation controls.
4. Merge an initial memory timeline with an explanation of the observed gap between configured RAM, guest MemAvailable, PSS and charged memory.

**Exit** — Two VMs complete the same workload with matching outputs, independent mutable state and verified reporting in B. Replaying any given seed produces byte-identical planned requests across modes after excluding run IDs. If A and B cannot be explained, hold policy work here.

### M3 · Reclaim and restore — days 14–19

1. Implement the [policy reducer](architecture.md) over recorded inputs. Add table-driven tests for the 704 MiB example, small guests, stale probes, cooldown boundaries, wait expiry, worker veto, saturating arithmetic and limit rounding.
2. Add C and D using the same reducer with different eligibility predicates. Start in log-only mode, then enable actuation in test guests. Serialize absolute target updates, check actual size and record decision-to-settlement time.
3. Simulate incoming work during a delayed positive PATCH, repeated wait messages, unexpected deflation, stalled inflation, lost API replies, expired epochs, cancellation and daemon restart. Require no stale inflation after wake and no duplicate tool execution.
4. Repeat the state-retention, no-label and synchronized-wake checks. Inspect host and guest OOM counters and recovery logs.

**Exit** — A session survives 100 alternating idle/work cycles with correct outputs and unchanged boot identity. Fault injection must result in explicit recovery or quarantine. Neither A nor B issues a post-boot inflation request.

### M4 · Pilot, freeze and validate — days 20–25

1. Implement the staged CLI, measured windows, observer-overhead check, missing-data checks and capacity search. Make the watchdog independent of the daemon.
2. Build offline analysis and validate percentiles, pairing, bootstrap, censorship at the test ceiling, order balance, missing trials and failed-attempt handling. Pin the Python environment and RNG implementation.
3. Run two pilot seeds. Inspect memory reclaimed at the cost of cache refaults, latency by tool, CPU cost and unexpected worker activity. Adjust the starting thresholds only here. Preserve pilot data in a separate namespace.
4. Freeze a fresh copy of all inputs and hashes, and review the pass/fail rules before accessing holdout results.

**Exit** — A clean Linux host can replay a pilot from the manifest. A deliberate build mismatch or missing block prevents an unqualified report.

### M5 · Evidence and release — days 26–35, plus machine time

1. Run the fixed-load holdout blocks and produce the paired report. Budget at least 12 measured host-hours plus overhead, with another reservation for the capacity sweep. Start with B and C for the capacity pilot if machine time is scarce. Complete the four arms before publishing a four-way comparison.
2. Confirm the capacity boundary. Publish any failed configurations and resource limits alongside successes. Inspect first-command tail latency and repeated-build behavior even if pooled results pass.
3. Generate release instructions, environment manifest, machine-readable measurements, figures, limitations and a decision memo. Run one independent reproduction from the frozen package.
4. If timing-only D is sufficient, remove the lifecycle dependency from the default mode. If native B wins, ship the benchmark and upstream configuration guide. Consider a custom guest kernel change only after identifying a bottleneck that cannot be addressed by the existing interfaces.

**Exit** — Publishable evidence matches the [decision rules](benchmark.md). Every reported number is traceable to raw files and exact input hashes. No unmeasured performance claims.

## Planned developer workflow

```sh
just check                 # format, lint, unit tests and golden report
just guest                 # build and verify guest artifacts on Linux
just smoke                 # boot, run, wait, wake and clean up on KVM
just controls              # confirm accounting and native reporting
just pilot                 # short experiments with development seeds
```

Expose `pageroost create --profile offline-coding-v1`, `pageroost exec <id> --tool test`, `pageroost wait <id> --reason model`, `pageroost inspect <id>` and `pageroost destroy <id>` as the manual equivalent of the demo. The CLI resolves the current generation before issuing a command. The [experiment CLI](benchmark.md) owns paired trials and reports.

## Merge and release checks

| Check | Frequency | Block on |
| --- | --- | --- |
| Portable unit tests and analysis | Every change | Protocol drift, invalid TOML, incorrect metrics, failing policy transitions |
| Linux fake VMM integration | Every change | Lifecycle leaks, broken deadlines, unexpected retries |
| Trusted KVM smoke | Reviewed host/guest changes | Driver mismatch, broken guest, missing reclamation evidence |
| KVM fault and soak suite | Before freeze | Lost state, late balloon writes, cleanup or watchdog failure |
| Frozen benchmark | Release candidate | Missing provenance, unsafe runs hidden from results, unsupported claims |

Keep the first pull request small. Commit the workspace, config parser, preflight report, cgroup sampler and golden memory calculation. A reliable instrument is the prerequisite for judging every subsequent optimization.
