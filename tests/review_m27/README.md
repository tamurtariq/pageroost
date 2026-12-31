# MacBook review follow-up · findings 1–3

Review input [34b831c](https://github.com/tamurtariq/pageroost/tree/34b831cc0d4f5bce0acb45bcb570ec786f99eabb/docs/reviews). The baseline was current main at `4d7b451`. Tests used an Intel i5-10310U with VMX, WSL2 Ubuntu, Linux 6.18.33.2, KVM API 12 and Firecracker. These are injected correctness faults. They do not measure failure rates or latency.

## Before the fixes

The unchanged M30 executable reported `pageroost 0.1.2` even when supplied to the source launcher from a shared cache. Its SHA-256 was `45b269e1ff572da7b0bf84350c3fdfda89cef15ccf67154e943bbc6205bc5e71`.

* Removing the guest vsock during restore on ext4 changed the workspace mtime. The first request returned `restore_failed`. Both retries logged `snapshot integrity mismatch` while stats still reported a good checkpoint.
* Reducing space before capture set `snapshot_failed` permanently. A later test job succeeded but the guest never parked again during the observation window.
* Reducing space after Firecracker created the state file returned ENOSPC and left 8,372,224 allocated bytes of `save-memory` and 16,384 bytes of `save-state`. The next test still passed.

## Post-fix KVM results

On 2026-12-31 the staged x86-64 musl CLI and Python guest from [144ed69](https://github.com/tamurtariq/pageroost/commit/144ed69bdae3b58f797b85778997cf43d6edc061) passed the original seven checks on WSL2 Ubuntu, kernel `6.18.33.2-microsoft-standard-WSL2`, KVM API 12 and Firecracker 1.19.0. We ran the unprivileged staging and privileged KVM steps separately. No sessions remained. Doctor and the embedded revision also matched for C, C++, shell and benchmark guests.

* On the approved baseline (`bd388c3`), filling the private ext4 volume during the four-second check made a verified rollback terminal. After the fix, both manifest and ownership writes hit ENOSPC. Stats reported `manifest_publication`. Freeing space and retrying preserved the original build, returned `PASS 1` and allowed another checkpoint. Corrupting device state still caused `restore_unrecoverable`.
* The small guest reported a 336 MiB admission estimate. Both stats interfaces showed `insufficient_space` on the constrained volume. Growing the volume to 896 MiB let the suspended guest checkpoint without another job. A missing API socket deferred preparation. A mid-capture ENOSPC cleaned up partial files and the guest still ran its test.
* Both doctor and create rejected the stale Python fixture. The staged CLI SHA-256 was `9ffd90767b6da77878b82d2122ccc9798c7ff0b9cca28a97f9f0acffddd6056c`. The Python rootfs SHA-256 was `208c07da19fec03b424b5676fa4aaf5bab45670f1cd0accf018b9b987c9988e0`.

The [release packager](../../docs/m18.md#package-and-check) requires a fresh run against each candidate and writes its own `KVM-RESULTS.txt`.

## Run the regression tests

Use a disposable x86-64 Ubuntu KVM host, a trusted checkout accessible to UID 1000, an empty PageRoost fleet, local ext4 under `/var/tmp`, and the usual [source prerequisites](../../docs/install.md#build-from-source-instead). The KVM test uses util-linux, mount and PID namespaces, and system tools from the host. Run it as the normal UID 1000 user with sudo available.

```bash
python3 -IB -m unittest discover -s tests/review_m27
cargo test --workspace --locked
./pageroost init --runtime python
./pageroost --version
./pageroost doctor --runtime python --json
cache="$HOME/.cache/pageroost/m20"
sudo bash tests/review_m27/kvm.sh "$cache/target/release/pageroost" "$cache"
```

Install `strace` for the post-commit tests. Use one active PageRoost distribution per WSL utility VM because systemd cgroups can be shared across distributions. The script creates its own counter project disk with the unprivileged importer. Each fault case runs the real supervisor and API with a private `/run` and `/srv`. It bypasses systemd service creation so the supervisor shares the test mount namespace. Capture pressure cases resize only a private tmpfs. Restore cases use ext4. The manifest test fills a disposable 3 GiB loop-mounted ext4 volume after checking its backing file and size. Ensure at least 4 GiB free under `/var/tmp` and a spare loop device. See the [storage guide](../../docs/m23.md).

| Case | Required result |
| --- | --- |
| `revision` | Check doctor and the embedded guest revision. Both doctor and create must reject a different revision with valid checksums. |
| `restore` | Miss the check after a disk write, retry with the same boot ID, replay the original build and test, checkpoint again and verify job history. |
| `terminal` | Also damage the device state after the write. Refuse retry, surface the final state through list and stats, allow destroy. |
| `manifest` | Exhaust the private volume during wake, free space and leave partial checkpoint and owner staging files. Require live retry, intact history and another checkpoint. |
| `restart` | Leave both partial files and kill the supervisor during deferred publication. Reject tampered state before touching either file, then reattach and verify history. |
| `committed` | Fill ext4 immediately after the manifest barrier, verify the owner transition and resume. |
| `dirsync` | Inject EIO at the manifest directory barrier and verify session continuity and job replay. This does not test power-loss durability. |
| `burst` | Touch and free 1,344 MiB, wait for free-page reporting, defer on a 1,152 MiB volume and retry after growth. |
| `low` | Defer on a 384 MiB volume, report the reason via CLI and API, then park without another job after growing to 3 GiB. |
| `before` | Hide the API socket before capture, restore it, then checkpoint and test successfully. |
| `full` | Observe ENOSPC during capture, remove partials, keep the guest usable and leave incremental saves disabled. |

The revision check always runs. Append fault case names to run a subset. A missed injection fails the test. The Rust tests also exercise sparse rollback, rejection of a replaced disk and disk budgeting across simultaneous writers.

The launcher test makes two real Git commits and supplies controlled version replies. It checks that an older commit and the old version-only format both stop before dispatch. For a real build, compare `git rev-parse HEAD` with the version and doctor results. After changing HEAD, the launcher must reject the previous executable until rebuilt. Rebuild explicitly for uncommitted changes.
