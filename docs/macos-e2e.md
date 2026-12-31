# Review PageRoost from a MacBook

Use this plan for **M27 or M28 source**. For the historical M27 review, pin the [review commit](claude-macbook-review.md) immediately after cloning. For M28 use a matching revision of main on both machines. The v0.1.2 installer predates adaptive timing. A Mac can test the portable policy, protocol and benchmark tooling. Run real guest boots and restores on an authorized x86-64 Ubuntu KVM machine, controlled from the Mac via SSH.

| Environment | What a pass establishes |
| --- | --- |
| Apple silicon or Intel Mac, native macOS | Portable code builds, policy and replay tests work, Linux-only operations are clearly rejected |
| Mac terminal connected over SSH to x86-64 Ubuntu with KVM | Real Firecracker boot, guest execution, vsock, suspension, checkpointing, restore, cleanup |
| Intel Mac with an existing x86-64 Ubuntu VM | The same guest tests only if nested KVM and all Linux preflight checks pass |
| Apple silicon Linux ARM VM or an x86 emulator | Outside the current x86-64 guest and host build. Record full VM testing as blocked unless a suitable Linux target is available. |

[Rust supports both Mac architectures](https://doc.rust-lang.org/rustc/platform-support/apple-darwin.html). [Firecracker's KVM path requires Linux](https://github.com/firecracker-microvm/firecracker/blob/v1.19.0/docs/getting-started.md). PageRoost's launcher, guest kernel, toolchain setup and pinned VMM currently target Linux x86-64. Docker Desktop alone is insufficient evidence of a working KVM target.

## 1. Pin a revision and check the Mac

The [macOS CI job](../.github/workflows/check.yml) checks portable components and the CLI refusal on a hosted runner. Record your own MacBook results separately, including the machine architecture.

Use a fresh clone, Rustup, the Xcode command line tools and Python 3. Run as an ordinary user. Review the checkout before executing its commands. Do not run the Ubuntu installer or use sudo on the Mac. The first Rust invocation can download the pinned toolchain.

```bash
git clone https://github.com/tamurtariq/pageroost.git pageroost-review
cd pageroost-review
git rev-parse HEAD
git status --short
sw_vers
uname -m
xcode-select -p
rustup show active-toolchain
cargo --version
python3 --version
```

Save the full SHA in the [review report](claude-macbook-review.md). Use the same SHA for the Linux checks. Do not update a checkout with local changes.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --locked -p pageroost-policy lifecycle
cargo run --locked -p pr-bench -- summary tests/golden/regular
python3 -B -m unittest discover -s examples/python
```

Expect the replay to report 5 GiB·s, a mean of 1,342,177,280 bytes and zero failed commands. The Python test here runs on the Mac itself. Mac test counts differ from Linux because Linux-only supervisor modules are conditionally compiled.

Run the following negative check separately. Expect a nonzero exit and the Linux KVM requirement. A missing compiler or build failure does not count as the expected refusal.

```bash
cargo run --locked -p pageroost -- --help
```

## 2. Confirm a Linux target before setup

Use an existing authorized SSH alias. Run the commands below in the **remote Ubuntu shell**. Record the OS, architecture and availability of the required features. Stop this track if KVM is absent or the host is shared with unrelated active sessions. Never copy private keys, forward the agent socket or expose the PageRoost API on a network port.

```bash
uname -sm
cat /etc/os-release
test "$(uname -sm)" = "Linux x86_64"
test -c /dev/kvm
test -d /run/systemd/system
test -r /sys/fs/cgroup/cgroup.controllers
systemd-run --help | grep -- --expand-environment
df -Th /srv
```

Use Ubuntu 24.04 or 26.04, local ext4 under /srv, Rustup, the [source build prerequisites](install.md#build-from-source-instead) and sufficient disk for the kernel, cache and private disks. Follow the source prerequisites only. The install guide pins v0.1.3. Use the historical revision for a milestone comparison. In a fresh remote checkout substitute the Mac SHA below.

```bash
git clone https://github.com/tamurtariq/pageroost.git pageroost-review
cd pageroost-review
review_sha=REPLACE_WITH_MAC_SHA
git checkout --detach "$review_sha"
test "$(git rev-parse HEAD)" = "$review_sha"
cargo test --workspace --locked
python3 -m unittest discover -s tests/m15
JOBS=4 ./pageroost init
./pageroost doctor
./pageroost list --json
```

Expect KVM and guest verification to pass and an empty slot list on the disposable target. Stop if the revision or preflight fails. Use the ordinary sudo-enabled Linux user. Do not grant broad passwordless access.

## 3. Run a real guest and check state

Use both terminals on the same Linux target under the same account. Start in the repository root. Pick an unused name and only destroy the session you created.

```bash
./pageroost create mac-review --workspace ./examples/vector
./pageroost build mac-review
./pageroost test mac-review
./pageroost stats mac-review
./pageroost destroy mac-review
./pageroost list --json
```

Expect `PASS vector length`, healthy stats and removal of the session. On failure inspect its status before cleanup. Do not discard any unrelated or unverified slot.

Prepare the Python guest and start the local API in terminal A. The root should contain only reviewed fixtures.

```bash
./pageroost init --runtime python
./pageroost doctor --runtime python
./pageroost serve --workspace-root ./examples
```

In terminal B, enter the same remote checkout and verify the SHA. Run the examples individually.

```bash
python3 examples/agent/client.py
python3 examples/agent/idle.py
python3 examples/agent/checkpoint.py
python3 examples/agent/adaptive.py
./pageroost list --json
git status --short
```

| Check | Expected evidence |
| --- | --- |
| Warm | Build and test succeed inside one guest |
| Suspension | Resume verifies boot ID and existing job history |
| Fixed checkpoint | Explicit checkpoint, verified restore and successful test |
| Adaptive | Invalid configuration rejected, short return served, eventual checkpoint, passive heartbeat, matching boot and latest job, duplicate replay, `PASS adaptive lifecycle` |
| Teardown | No new slots remain and tracked source files are unchanged |

A checkpoint at the adaptive example's intermediate observation is permitted under memory pressure. Capture the observed state. Stop the API in A with Ctrl+C. In B verify the socket is gone with `test ! -S "/run/pageroost-api-$(id -u)/v1.sock"`. If a session remains, record its name and generation privately. Follow the [recovery guide](m23.md#storage-and-recovery) before taking any destructive action.

## 4. Assess results

Use the [Claude checklist and return template](claude-macbook-review.md). Label each command with the machine and revision where it actually ran. A blocked Linux track is a partial review. Report wall-clock example timings as smoke checks. Reproducing the [M27](m27.md) or [M28](m28.md) WSL2 benchmarks requires the independent lab harness, matched controls and repeated workloads.
