# PageRoost · Firecracker microVMs for AI coding agents

[![Rust checks](https://github.com/tamurtariq/pageroost/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/tamurtariq/pageroost/actions/workflows/check.yml) [![Developer preview v0.2.0](docs/assets/preview.svg)](https://github.com/tamurtariq/pageroost/releases/tag/v0.2.0) [![MIT license](docs/assets/license.svg)](LICENSE)

**Keep a coding agent’s workspace between tool calls and give memory back to the host while it waits.** PageRoost runs trusted builds and tests in a small, offline Linux microVM. Your model, credentials and agent orchestrator stay on the host.

[Quickstart](#60-second-quickstart-after-installation) · [Developer handbook](docs/README.md) | [Wiki](docs/wiki/README.md) · [WSL2 help](docs/wiki/WSL2-troubleshooting.md) / [Claude Code and MCP](docs/wiki/Claude-Code-and-MCP.md) · [Benchmarks](docs/benchmarks.md) · [Project page](https://tools.foviq.com/open-source/pageroost/)

Suppose an agent fixes a failing Python test, then waits for a developer to review the change. PageRoost can checkpoint the session and stop Firecracker during the wait. When the agent returns, it can rerun tests against the edited files and export a patch. The original project stays untouched. [Try that workflow with Claude Code](https://github.com/tamurtariq/pageroost-mcp#try-the-failing-test).

**v0.2.0 developer preview** · One trusted local user · x86-64 Ubuntu with KVM · C17, C++17, Python standard library and shell/Make. [Check host requirements](docs/install.md) and [trust boundaries](#security-and-trust-boundaries) before running generated code.

## How a long-running agent session works

```text
Warm -- idle_ms --> Suspend -- snapshot_ms --> Checkpoint
  ^                    |                            |
  +----- next build, test or explicit resume --------+
```

![Four Python sessions use 864.6 MiB after build, 44.1 MiB when checkpointed and 477.7 MiB after all four tests pass.](docs/assets/agent-lifecycle.gif)

[Static results and measurement details](docs/benchmarks.md#four-python-sessions-on-v013) · 20-second replay of one v0.1.3 WSL2 run. The total includes file cache across all four session cgroups.

**What does a checkpoint save?** In one [four-session WSL2 study](docs/m23.md), checkpointing reduced median idle memory from 539.9 to 75.1 MiB compared with suspension. The tradeoff was slower p99 resume, from 9.4 to 674.4 ms. These historical measurements compare two PageRoost policies on one workload.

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

## Choose a runtime and interface

| What you want to do | Start here |
| --- | --- |
| Build your own C, C++, Python or shell project | [Runtime profiles](docs/m20.md#choose-a-runtime) and [import limits](docs/m15.md#snapshot-and-limits) |
| Edit a guest file and get a patch or binary back | [Workspace round trip](docs/m32.md) |
| Use an AI agent through the Model Context Protocol (MCP) | [Claude Code setup](docs/m33.md) and [standalone MCP server](https://github.com/tamurtariq/pageroost-mcp) |
| Integrate an agent orchestrator without MCP | [Local API](docs/m21.md), [Python client](examples/agent/client.py) and [checkpoint example](examples/agent/checkpoint.py) |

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

## When should a session checkpoint?

| Agent API policy | What happens between calls | When to use it |
| --- | --- | --- |
| Warm, the default | Firecracker stays running with native free-page reporting. | Frequent tool calls |
| [Suspend](docs/m22.md) | Pause the vCPU and release some file cache. Keep guest RAM resident. | Short pauses where wake latency matters |
| [Checkpoint](docs/m23.md) | Save RAM and device state to local disk and stop Firecracker. Restore takes longer. | Long waits where memory matters more than response time |

Both thresholds count from the last tool completion or explicit wake. For example, `idle_ms=5000`, `snapshot_ms=120000` and `ttl_s=600` request suspension after five seconds and a checkpoint after two minutes. A parked session still occupies one of eight slots.

Launch requires 768 MiB free under `/srv`. Budget up to 4 GiB per session for overlapping snapshots. Allow 2,128 MiB and 64 free inodes per concurrent save under `/srv`. Keep some space free for wake. [Checkpoints](docs/m23.md) are local to one Linux boot and lease. [CPU placement](docs/m41.md) stays off by default.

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

## Performance and design

See [benchmark results and reproduction guides](docs/benchmarks.md) for workload sizes, idle memory, restore time and latency through the first verified test. Start with [adaptive timing](docs/m28.md), [concurrent restores](docs/m29.md) or [Python startup](docs/m30.md). The [v0.2.0 release notes](docs/release-v0.2.0.md) separate shipped features from source experiments.

## Reviewing from a MacBook

Use the [MacBook test plan](docs/macos-e2e.md) for native policy checks and remote guest tests on x86-64 Linux with KVM. The [Claude review brief and report template](docs/claude-macbook-review.md) lists the evidence to return.

## Help test PageRoost

A short report is useful even if the first command fails. Pick a task and comment on the issue. Keep private code, credentials and session identifiers out of reports.

- [Try the quickstart on Ubuntu or WSL2](https://github.com/tamurtariq/pageroost/issues/1) — a good first issue.
- [Verify source build requirements](https://github.com/tamurtariq/pageroost/issues/2).
- [Test an MCP edit, reconnect and patch export](https://github.com/tamurtariq/pageroost/issues/3).
- [Describe a real AI agent workload and its memory budget](https://github.com/tamurtariq/pageroost/issues/4) — no KVM host needed.

## Contributing

Start with the [contribution guide](CONTRIBUTING.md) and [code of conduct](CODE_OF_CONDUCT.md). Use the [issue templates](https://github.com/tamurtariq/pageroost/issues/new/choose) for bugs, ideas and performance reports. See [accessibility](ACCESSIBILITY.md) for help reporting a barrier.

PageRoost and the separate MCP adapter are MIT-licensed. See the [license](LICENSE) and [distribution notes](docs/release-v0.2.0.md) for the preview.
