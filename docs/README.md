# PageRoost developer handbook

[Developer wiki](wiki/README.md) | [Project overview](../README.md) · [v0.2.0 release notes](release-v0.2.0.md) · [Report a problem](https://github.com/tamurtariq/pageroost/issues/new/choose) · [Security policy](../SECURITY.md)

PageRoost gives a long-running AI coding agent a private Linux workspace between tool calls. The model runs outside the guest. Use this guide with the **v0.2.0 developer preview** and trusted local projects. Older milestone pages include historical experiments. When commands differ, start with the [installation guide](install.md) for this release.

[Verified hosts](wiki/Host-requirements.md) / [WSL2 diagnostics](wiki/WSL2-troubleshooting.md) / [Claude Code walkthrough](wiki/Claude-Code-and-MCP.md)

## Choose a first exercise

| Goal | Follow this guide | Check your result |
| --- | --- | --- |
| Verify Ubuntu or WSL2 with KVM | [Install and build the C example](install.md#first-build) | The test prints `PASS vector length` and the demo disappears after destroy. |
| Run a project you own | [Select C, C++, Python or shell](m20.md#choose-a-runtime) | Build and test the private copy. The original tree stays unchanged. |
| Give Claude Code a workspace | [Connect the standalone MCP adapter](m33.md) | Fix a failing test, reconnect to the same session and export a patch. |
| Write an agent orchestrator | [Local API](m21.md#transport-and-calls) and [Python client](../examples/agent/client.py) | Check the session generation, job state and exit code before scheduling the next tool. |
| Release memory while waiting | [Checkpoint example](../examples/agent/checkpoint.py) | Verify guest identity and job history after resume. |
| Recover a change | [Review a patch or artifact](m32.md#try-one-edit) | Inspect skipped entries, check the patch and retest in a clean copy before teardown. |

## How the microVM works

```text
Trusted Linux host                 One offline Firecracker microVM per session
CLI or agent -> local API          Rust PID 1 -> bounded tools -> /work/import
                   |                    ^
             supervisor ----- vsock ----+
                   |
           local checkpoint files
```

The CLI also supports standalone sessions. MCP clients use a [separate stdio adapter](https://github.com/tamurtariq/pageroost-mcp) running as the local user. The API uses a Unix socket. The supervisor manages Firecracker and sends tool requests over vsock. PID 1 starts tools in the guest, where the imported project and build output live on a private writable disk. Keep model credentials and private data out of the import. Review the [trust boundaries](../README.md#security-and-trust-boundaries).

### 1. Import and run

The [importer](m15.md#snapshot-and-limits) accepts up to 16 MiB of project input and 2,048 entries. The 64 MiB work disk also holds a baseline for export, so leave room for build output. Prepare dependencies before boot. The Python guest includes the standard library. With a Makefile, the build and test commands are `make -j1` and `make -j1 test`. [Runtime selection](m20.md) is fixed at creation.

### 2. Wait, retry or wake

A warm session can take another job without a restore. [Suspend](m22.md) pauses the vCPU. [Checkpoint](m23.md) saves memory and device state locally and stops Firecracker. Both timers start from the last tool completion or explicit wake. A checkpoint still consumes a slot and disk space, and the lease continues to run. Keep enough time in the lease to finish and export the work.

After a lost reply, reconcile the handle and job history using the [recovery contract](m21.md#recovery-contract). Retry the same request with the same job ID. A cancellation request alone does not establish that a job has stopped. A stale generation can refer to a replaced session. Never send the old edit to a fresh session automatically.

### 3. Export before destroying

Check the [export result](m32.md). A partial patch needs a review of skipped paths. A `no_patch` response creates no file. Use an individual artifact export for binary results. Checkpoint RAM may contain source, edits and tool output in plaintext. Recovery requires the same Linux boot and an unexpired lease. [Crash recovery](m16.md) and [checkpoint storage](m23.md#storage-and-recovery) explain the limits.

## Troubleshooting

| Symptom | First check |
| --- | --- |
| The guest will not start | Run `pageroost doctor` inside Ubuntu. Check KVM, systemd, cgroup v2, the runtime image and available slots. See [setup help](install.md#troubleshooting-and-removal). |
| Python tests need an unavailable package | Check the [offline profile](m20.md). Host virtual environments are excluded. |
| A long build stops or output looks incomplete | Review [timeouts and output limits](m32.md). CLI builds default to 10 seconds. For example, `pageroost build demo --timeout-ms 60000` requests a minute. |
| A session never checkpoints | Check policy timers and lease, inspect stats, and verify free space and inodes under `/srv`. See [checkpoint requirements](m23.md). |
| A Mac cannot run the guest | Run portable tests locally and use an authorized x86-64 Linux KVM host for the [end-to-end checks](macos-e2e.md). |

## Contribute or reproduce a measurement

Start with [source prerequisites](install.md#build-from-source-instead) and [contributor checks](../CONTRIBUTING.md). See the [open testing requests](../README.md#help-test-pageroost) for a task with a concrete expected result.

Read [benchmarks](benchmarks.md) before comparing hosts. Keep active and idle memory separate. Include the number of sessions, host, boot count and calls. Resume ends when the VM is ready. First-test time also includes the test itself. [Workspace imports](m34.md), [concurrent agents](m35.md), [MCP overhead](m36.md) and [guest profiling](m39.md) cover different experiments.
