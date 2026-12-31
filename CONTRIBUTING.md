# Contributing to PageRoost

A useful first contribution might be a smaller reproduction of an import bug, a clearer setup step or a test for an idle transition. PageRoost aims to keep agent workspaces cheap to hold and quick to resume, with their state intact.

Read the [code of conduct](CODE_OF_CONDUCT.md). Use [private reporting](SECURITY.md) for potential vulnerabilities. For other problems, search [existing issues](https://github.com/tamurtariq/pageroost/issues) and [choose a template](https://github.com/tamurtariq/pageroost/issues/new/choose). See [accessibility feedback](ACCESSIBILITY.md) for reporting barriers.

## Make a focused change

Fork the repository, clone your fork and create a branch from current main. Discuss changes to the public API, privilege model, guest dependencies or checkpoint format before a large implementation. Use the Rust toolchain pinned in this checkout. Keep Cargo.lock changes intentional.

| Area | Where to start |
| --- | --- |
| Portable policy and task protocol | [policy](crates/policy/src), [protocol](crates/protocol/src) |
| Linux supervisor, workspace import and leases | [CLI](crates/cli/src/vm), [agent API](docs/m21.md) |
| Guest PID 1 and language profiles | [guest code](crates/guest/src), [image scripts](guest), [runtime guide](docs/m20.md) |
| Memory measurements | [benchmark tools](crates/bench), [studies](docs/benchmarks.md) |

## Check your work

With Rustup and Python 3, run the following from the repository root. On Windows use your Python 3 launcher. See the [MacBook plan](docs/macos-e2e.md) for native and remote checks.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run --locked -p pr-bench -- summary tests/golden/regular
python3 -B -m unittest discover -s examples/python
```

For Linux changes run the relevant suites under [tests](tests), for example `python3 -B -m unittest discover -s tests/m15` for workspace import. Real guests require an authorized x86-64 Linux KVM machine. Review the code and [source prerequisites](docs/install.md#build-from-source-instead) before using sudo. Only use trusted, disposable fixtures. On an empty development host with an unused session name, try the following.

```bash
./pageroost init
./pageroost doctor
./pageroost create pr-check --workspace ./examples/vector
./pageroost build pr-check
./pageroost test pr-check
./pageroost destroy pr-check
./pageroost list --json
```

Expect `PASS vector length` and no leftover session. If a command fails, inspect the session before [recovery](docs/m16.md). Only remove sessions you own. For lifecycle changes, exercise the relevant [agent examples](examples/agent) and check identity, retry behavior and teardown.

## Submit a pull request

- Explain the problem and the expected behavior. Include a regression test where practical and update affected docs and examples.
- List the exact commands run, platforms and any checks you could not run. Portable tests alone do not exercise KVM.
- For performance claims, compare the same workload and guest images with the same resource limits. Include a baseline, repetitions, sample counts, failures and the latency measurement boundaries. Distinguish current charge, peak charge and configured RAM. Separate whole-fleet writes from checkpoint-only measurements.
- Check the diff for unrelated files and secrets. Keep private workspaces, VM memory, disks, sockets, credentials and raw host traces out of Git and GitHub. Use redacted summaries.
