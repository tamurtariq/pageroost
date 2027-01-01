# M45 host research build

This is a local x86-64 Linux experiment for the [M45 study](../../docs/m45.md).
Keep it in an isolated build directory and cache. The published PageRoost CLI
and installer use the upstream VMM. There is no new guest dependency.

Use a disposable checkout of [Firecracker 1.19.0](https://github.com/firecracker-microvm/firecracker/tree/2877ca690fcb45557ec9322bd5cca36a5883d941)
and its build prerequisites. Firecracker retains its own license. The script
checks the revision and clean tree, inserts the switch and restore hook and
copies this module and tests. Start again with a clean checkout if interrupted.

```sh
# From the PageRoost root, with the clean checkout in ../firecracker
set -eu
pr=$PWD
cd ../firecracker
python3 "$pr/experiments/m45/apply.py"
target=x86_64-unknown-linux-musl
export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export CARGO_PROFILE_RELEASE_OPT_LEVEL=s CARGO_PROFILE_RELEASE_STRIP=symbols
cargo build --locked --release --target "$target" -p firecracker --bin firecracker
fc=$PWD/target/$target/release/firecracker
sha256sum "$fc"
# Optional with the upstream test dependencies installed
cargo test --locked -p vmm --lib pageroost::tests
cd "$pr"
unset CARGO_PROFILE_RELEASE_LTO CARGO_PROFILE_RELEASE_CODEGEN_UNITS
unset CARGO_PROFILE_RELEASE_OPT_LEVEL CARGO_PROFILE_RELEASE_STRIP
export PAGEROOST_M45_FC_SHA256=$(sha256sum "$fc" | cut -d' ' -f1)
cargo build --locked --release --target "$target" -p pageroost --features kvm-prefault
```

Review the source and binary before trusting that pinned build. Use a separate
PageRoost Python cache built at the same revision as the CLI with the normal
jailer. Replace only `runtimes/python/bin/firecracker` in that research cache
with the exact executable above and run the research CLI's `doctor --runtime
python --cache <cache> --json`. Never replace files in an installed cache.
The feature implies M44 narrow wake. Without a compile-time digest the CLI
retains its upstream pin and will never pass the custom flag.

Start `serve` separately with `PAGEROOST_KVM_PREFAULT=off` and then `on`
in the server environment. Recreate sessions between runs. Only `on` enables
the switch. This affects all eligible restores in those sessions, including
non-Python guests. Use the supervisor's console.log in the lab to check
`PageRoost prefault bytes=`. A switch alone does not demonstrate successful
pre-faulting. No installer, jailer, seccomp rules or guest checks are changed.

The hook runs after restoring the vCPU state, before vCPU threads start. It
requires one vCPU, one zero-based 2 GiB file mapping at offset zero and no
userfaultfd. At most 256 aligned data extents totaling at most 96 MiB qualify.
The hook submits read-ahead hints per extent during the first 50 ms of the budget.
The [Linux KVM API](https://docs.kernel.org/virt/kvm/api.html) allows partial
progress. Each KVM_PRE_FAULT_MEMORY request covers at most 2 MiB. The loop
checks elapsed time before each request and stops after 512 calls, 200 ms,
an error or no progress. This is a soft submission limit. A blocking ioctl
can overrun it. Unsupported kernels keep ordinary demand paging. A populated
translation may still fault on write. This is synchronous restore work and
does not guarantee a faster test.
