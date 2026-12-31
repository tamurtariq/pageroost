# PageRoost M27 · Claude review brief and return report

**For the reviewer on the MacBook.** Please review the [PageRoost repository](https://github.com/tamurtariq/pageroost) at the M27 results commit `c2ab93ccb6d4b53cb8092e0f33b6aca449c33b69`. In a fresh clone, run `git checkout --detach c2ab93ccb6d4b53cb8092e0f33b6aca449c33b69` before recording the SHA. Current main includes [M28 timing changes](m28.md). Start with an independent review of the changes since M26 (`2c38414`). Follow the [MacBook end-to-end plan](macos-e2e.md). Return this report with results, concise evidence, prioritized findings and a recommendation for the next developer preview. Keep the checkout unchanged. Do not push, publish or send credentials or private data.

## Context

Record the review scope with `git log --oneline 2c38414..HEAD` and `git diff --stat 2c38414..HEAD`. The M27 implementation is `7a60d01`. Confirm it is present with `git merge-base --is-ancestor 7a60d01 HEAD`. Use the full SHA of the reviewed documentation and results commit for the two-machine test.

PageRoost hosts trusted, offline coding projects in Linux Firecracker microVMs. The model and orchestrator stay on the host. The product goal is inexpensive waiting between tool calls with correct state and predictable time to the next verified result.

- The v0.1.2 download uses M23. This review targets **M27 source**. Do not use the release installer as the M27 executable.
- M24 changed checkpoint restore. M25 bounded simultaneous writers. M26 refined RAM read-ahead. M27 adds opt-in adaptive timing while preserving the fixed path.
- The only verified VM target for this exercise is x86-64 Ubuntu with KVM. Record portable Mac results separately. If no authorized Linux target exists, complete the Mac checks and source review, and mark guest execution blocked.
- Do not run unreviewed projects, use real credentials, expose the local API over a network or discard another user's sessions. Keep raw memory, private disks, sensitive logs and host identifiers out of the response.

## Independent review questions

1. **Decision correctness.** Read [portable policy](../crates/policy/src/lifecycle.rs), [Linux pressure signals](../crates/cli/src/vm/api/lifecycle.rs), [lease timer](../crates/cli/src/vm/api/lease.rs) and [writer admission](../crates/cli/src/vm/api/writers.rs). What happens on the first pause, rapid returns, a slow build, simultaneous pressure signals, missing telemetry and a long idle period? Can a deferred save block a returning tool or bypass admission?
2. **State safety.** Inspect [API requests](../crates/cli/src/vm/api.rs) and [checkpoint handling](../crates/cli/src/vm/api/snapshot.rs). Check old lease deserialization, omission of false in existing bindings, new configuration identity, correct expiration, duplicate job replay and recovery after supervisor loss. Distinguish queued work from a save already in progress.
3. **Developer experience.** Time the first successful build after setup. Note unclear instructions and missing dependencies. Report which steps actually ran locally, which ran on Linux and which failed. Confirm clean teardown.
4. **Evidence.** After the independent pass, compare your findings with [M27 results](m27.md), [pooled measurements](../bench/results/m27-summary.csv), [per-pass results](../bench/results/m27-trials.csv) and [wait intervals](../bench/results/m27-intervals.csv). Check attribution of storage traffic, differences between suspended and checkpointed returns, scheduling delay and tail sample size. The private lab harness and raw traces are outside this repository. Do not claim a benchmark reproduction based on CSV inspection or the smoke demo.
5. **Product recommendation.** Which workloads benefit, which should stay on fixed thresholds, and what single experiment would change your recommendation? Identify missing evidence before recommending a default.

## Return report

Copy the following sections into your response. Use PASS, FAIL, BLOCKED or NOT RUN and explain skipped items.

### Environment

| Item | Result |
| --- | --- |
| Review date and commit SHA on Mac | |
| Mac architecture, macOS, Xcode CLI, Rust and Python versions | |
| Linux target type, distribution, kernel, architecture and matching SHA | |
| KVM, cgroup v2, systemd, local storage, CPU and power constraints | |

### Test evidence

| Check | Machine | Status | Command, observed output and duration |
| --- | --- | --- | --- |
| Formatting, Clippy, locked Rust tests and policy tests | Mac | | |
| M0 replay and native Linux-only refusal | Mac | | |
| Doctor and workspace import tests | Linux | | |
| C build, test and destruction | Linux | | |
| Warm, suspension and fixed checkpoint examples | Linux | | |
| Adaptive example, intermediate state, resume time and duplicate replay | Linux | | |
| Slot cleanup, API shutdown and clean checkout | Both | | |
| M27 measurement and limitations review | Mac | | |

### Findings in priority order

For each finding include severity, user impact, commit and file with line number, minimal reproduction, expected and actual outcome, confidence and a regression test. Separate confirmed defects from hypotheses. Include a short list of coverage gaps even if no defects are found.

### Decision

- Recommendation for the next preview and conditions for release
- Whether adaptive timing should remain opt-in
- Most important blocker and the next measurable experiment
- Redacted evidence needed from the PageRoost maintainer
