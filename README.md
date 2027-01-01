# PageRoost

[![Rust checks](https://github.com/tamurtariq/pageroost/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/tamurtariq/pageroost/actions/workflows/check.yml) [![Developer preview v0.2.0](docs/assets/preview.svg)](https://github.com/tamurtariq/pageroost/releases/tag/v0.2.0) [![MIT license](docs/assets/license.svg)](LICENSE)

**Keep a coding agent’s workspace alive between tool calls.** PageRoost runs trusted projects in local Firecracker microVMs. An agent can build a project, wait for a model response or human review, then run tests against the same files without starting over.

[Install v0.2.0](docs/install.md) · [Agent API](docs/m21.md) · [Benchmarks](docs/benchmarks.md) · [Release notes](docs/release-v0.2.0.md) · [Project page on tools.foviq.com](https://tools.foviq.com/open-source/pageroost/)

The host runs the model and orchestrator. Each offline Linux guest runs a Rust PID 1 and one [runtime profile](docs/m20.md) for C, C++, Python or shell/Make. Choose how much memory to keep while the agent waits.

```text
Warm -- idle_ms --> Suspend -- snapshot_ms --> Checkpoint
  ^                    |                            |
  +----- next build, test or explicit resume --------+
```

![Four Python sessions use 864.6 MiB after build, 44.1 MiB when checkpointed and 477.7 MiB after all four tests pass.](docs/assets/agent-lifecycle.gif)

[Static results and measurement details](docs/benchmarks.md#four-python-sessions-on-v013) · 20-second replay of one v0.1.3 WSL2 run. The total includes file cache across all four session cgroups.

| Agent API policy | What happens between calls | When to use it |
| --- | --- | --- |
| Warm, the default | Firecracker stays running with native free-page reporting. | Frequent tool calls |
| [Suspend](docs/m22.md) | Pause the vCPU and release some file cache. Keep guest RAM resident. | Short pauses where wake latency matters |
| [Checkpoint](docs/m23.md) | Save RAM and device state to local disk and stop Firecracker. Restore takes longer. | Long waits where memory matters more than response time |

Both thresholds count from the last tool completion or explicit wake. For example, `idle_ms=5000`, `snapshot_ms=120000` and `ttl_s=600` request suspension after five seconds and a checkpoint after two minutes. A parked session still occupies one of eight slots.

**New in [v0.2.0](docs/release-v0.2.0.md)** — Edit the private workspace, [export a patch or artifact](docs/m32.md) and connect the optional MCP adapter. [CPU placement stays off](docs/m41.md). Allow 2,128 MiB and 64 free inodes per concurrent save under `/srv`. Keep some space free for wake.

## 60-second quickstart after installation

Use **trusted projects only** on x86-64 Ubuntu 24.04 or 26.04 with KVM, systemd, cgroup v2 and sudo. WSL2 needs nested virtualization. Run these commands inside Ubuntu as your normal user.

**Install once.** The [versioned installer](docs/install.md#review-the-installer-before-running-it) downloads the prebuilt kernel and tools, prepares the C guest and checks your host. Setup time depends on downloads and missing packages.

```bash
curl -fsSL https://github.com/tamurtariq/pageroost/releases/download/v0.2.0/get-pageroost.sh | bash
```

**Build and test a sample.** Expect `PASS vector length`. Destroying the session discards the private workspace.

```bash
export PATH="$HOME/.local/bin:$PATH"
pageroost create demo --workspace "$HOME/.local/share/pageroost/0.2.0/examples/vector"
pageroost build demo
pageroost test demo
pageroost stats demo
pageroost destroy demo
pageroost list
```

Replace the example path with your [own project](docs/m15.md). With a Makefile, PageRoost runs the default target and `make test`. For plain C, it compiles the top-level C files and runs the resulting program. Omit `--workspace` for the [bundled exercise](docs/m14.md). From a [source checkout](docs/install.md#build-from-source-instead), use `./pageroost` and `./examples/vector`.

## Try a long-running Python agent

Start the local API in one terminal. Prepare only the runtimes you use.

```bash
pageroost init --runtime python
pageroost serve --workspace-root "$HOME/.local/share/pageroost/0.2.0/examples"
```

Run the [checkpoint example](examples/agent/checkpoint.py) as the same user in a second terminal. It builds a project, waits for a checkpoint, verifies the guest identity and job history after restore, runs the test and destroys the session.

```bash
python3 "$HOME/.local/share/pageroost/0.2.0/examples/agent/checkpoint.py"
```

Try `adaptive.py` in the same directory to see the optional timing policy. Stop the API with Ctrl+C. Adapt the [standard-library Python client](examples/agent/client.py) to create sessions, renew leases, cancel jobs and handle retries. See the [local API contract](docs/m21.md).

### Connect Claude Code with MCP

After installation, run the [standalone PageRoost MCP adapter](https://github.com/tamurtariq/pageroost-mcp). It lets an agent edit the guest copy, run tests, reconnect after a checkpoint and return a patch for review. The adapter runs as your normal Linux user and adds nothing to the guest. Use the [Linux or Windows with WSL2 configs](https://github.com/tamurtariq/pageroost-mcp/tree/main/examples/mcp). See the [MCP setup guide](docs/m33.md) for installed paths.

## Security and trust boundaries

For suspected vulnerabilities, follow the [security policy](SECURITY.md) and [report privately](https://github.com/tamurtariq/pageroost/security/advisories/new).

| Boundary | What v0.2.0 supports | What you need to do |
| --- | --- | --- |
| Code and users | One trusted local account. Firecracker runs through its jailer. No hostile-code or multi-tenant isolation guarantee. | Review source, generated changes and build recipes before running them. |
| Workspace | Import copies a project once into a private 64 MiB disk. No live sync. Review exported patches and artifacts before using them. | Use a clean directory within the [import limits](docs/m15.md#snapshot-and-limits). Keep credentials out. |
| Network and tools | Offline guest. The local Unix socket API runs bounded build and test jobs. | Keep model access and secrets on the host. Supply dependencies before boot. |
| Storage and recovery | Checkpoints can contain plaintext RAM and project data. Recovery requires the same Linux boot and a live lease. | Protect local storage, budget disk space and destroy sessions when finished. |

### Recover after a crash

Inspect an abandoned session with `pageroost recover demo`. For a [parked, unexpired checkpoint](docs/m23.md#storage-and-recovery), run `pageroost recover demo --resume` in a separate terminal. Use `pageroost recover demo --discard` only if you accept losing the private disk. Destroy leased sessions through the API. Read the [recovery guide](docs/m16.md) before handling an unverified session.

## Other installation options

The Dockerfile and [GHCR image](https://github.com/tamurtariq/pageroost/pkgs/container/pageroost) provide the **v0.1.1 one-shot C runner**. See [Docker permissions](docs/m19.md#one-disposable-build-with-docker) before running it on a dedicated development host. The helper needs `--device /dev/kvm`, `SYS_ADMIN`, a scoped seccomp profile and a read-only project mount. Load the supplied AppArmor profile first on AppArmor hosts.

```bash
docker build -t pageroost:local .
PAGEROOST_IMAGE=pageroost:local bash scripts/run-container.sh ./examples/vector
```

The [distribution guide](docs/m19.md) covers `nix build`, `nix develop` and the Cargo dry run. Nix and Cargo build the host CLI. Use the Ubuntu installer for persistent sessions.

## How much memory does a waiting agent use?

In the [v0.1.2 four-session WSL2 study](docs/m23.md#wsl2-ac-benchmark-december-31-2026), median idle memory for the fleet fell from 539.9 MiB with suspension to 75.1 MiB with checkpoints. P99 resume rose from 9.4 to 674.4 ms. All 928 restores passed. These numbers describe one host and workload.

See [benchmark results and reproduction guides](docs/benchmarks.md) for the full history. Since v0.1.3, opt-in [M28 adaptive timing](docs/m28.md) can briefly defer a checkpoint when another tool call is likely and enough memory is available.

When several parked agents return together, [M29 restore scheduling](docs/m29.md) spreads out concurrent snapshot loads. See the study for eight-session latency, memory and I/O measurements.

[M30 Python startup](docs/m30.md) measures the time from a scheduled return through a verified test. It covers simultaneous restores and agents that return independently.

## Reviewing from a MacBook

Use the [MacBook test plan](docs/macos-e2e.md) for native policy checks and remote guest tests on x86-64 Linux with KVM. The [Claude review brief and report template](docs/claude-macbook-review.md) lists the evidence to return.

## Contributing

See the [M32 workspace round trip](docs/m32.md), [M33 Claude Code test](docs/m33.md) and [v0.2 plan](docs/v0.2-plan.md). The source benchmarks cover [large project imports](docs/m34.md), [four agents resuming together](docs/m35.md), [MCP routing overhead](docs/m36.md), [Python read-ahead](docs/m37.md), [adaptive prefetch](docs/m38.md), [guest CPU and first-test latency](docs/m39.md) and [mixed workloads with CPU placement on and off](docs/m40.md).

Start with the [contribution guide](CONTRIBUTING.md) and [code of conduct](CODE_OF_CONDUCT.md). Use the [issue templates](https://github.com/tamurtariq/pageroost/issues/new/choose) for bugs, ideas and performance reports. See [accessibility](ACCESSIBILITY.md) for help reporting a barrier.
