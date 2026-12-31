<!-- For suspected vulnerabilities use https://github.com/tamurtariq/pageroost/security/advisories/new before publishing code or details. -->

## What changed and why

Describe the user-visible behavior and any related issue. Explain compatibility or migration effects for existing sessions, leases and checkpoints.

## Verification

List commands, results and platforms. Distinguish portable checks from Linux KVM tests. Identify skipped checks and why. Include a regression test or explain why one would not apply.

## Resource and safety impact

For performance changes, supply the matched baseline, sample counts, mean and peak memory, I/O and p99 latency. Note changes to guest size, privileges, workspace handling or cleanup.

- [ ] I reviewed the diff for sensitive data and excluded private fixtures, logs, disks and memory.
- [ ] I updated relevant docs and examples, or they are unaffected.
- [ ] I checked that the change preserves session isolation and clean teardown where applicable.
