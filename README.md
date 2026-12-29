# PageRoost

**M1 · Boot and measure a Linux microVM**

PageRoost studies memory use in stateful coding sessions on one Linux/KVM server. It boots a minimal Linux guest with a Rust PID 1, probes it over virtio-vsock and shuts it down. The adaptive controller is planned for a later milestone.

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

## Next VM experiment

Boot two stock Firecracker guests with the same image. In each, read a large fixture, touch a temporary allocation, free it and wait. Enable automatic free-page reporting in just one guest. Plot host memory against tool timings, then repeat with the configurations reversed. If the reporting guest shows no evidence of returning pages, diagnose the kernel and the measurement setup before writing a scheduler.

| Document | Use it to |
| --- | --- |
| [Implementation sequence](docs/implementation.md) | Assign milestones, build the Cargo workspace and check each merge gate |
| [Runtime design](docs/architecture.md) | Implement the VM lifecycle, guest protocol and memory policy |
| [Benchmark contract](docs/benchmark.md) | Reproduce the comparison, calculate capacity and interpret failures |
| [Experiment settings](bench/mvp.toml) | Review exact starting values, replay order and acceptance criteria |

The memory comparison is provisional. A successful guest boot establishes the control path. Measuring savings requires later workload and baseline trials.

## Release decision

1. **Build the measurement path first.** Compare untouched allocation behavior (A) with native free-page reporting (B) on the same upstream Firecracker binary. Validate the idle signal using a deterministic, offline replay.
2. **Test the controller.** Add bounded balloon inflation during declared waits (C). Compare it with B and with a timer-only policy (D). Keep the same guest alive through all transitions.
3. **Publish a capacity curve.** Seek at least 25% lower mean charged memory than B at equal load, followed by at least 25% higher tested session capacity at the latency budget. Doubling capacity is a stretch goal. If a timer works just as well, ship the simpler policy. If B wins, publish the harness and findings.

## Boundaries

One x86-64 Linux host, trusted benchmark fixtures, no guest network, one command at a time per VM. Keep unmodified Firecracker and a supported Linux guest. The host runs the agent loop or trace player. The VM keeps the repository, processes and cache alive. Host cgroups bound resource use.

Snapshots, live cloning, custom kernel patches, GPU access, distributed placement, untrusted public workloads and SDKs wait until the experiment justifies them. A concurrency result alone establishes neither production isolation nor multi-tenant readiness.
