# Interpret the numbers before comparing hosts

v0.2.0 developer preview · [Home](README.md)

The [measured demo](https://tools.foviq.com/open-source/pageroost/#demo) shows four Python sessions in one v0.1.3 WSL2 run. Total session cgroup memory fell from 864.6 MiB after building to 44.1 MiB when parked. This includes cache and excludes the storage budget. Your workload will differ.

Measure time to resume separately from time through the first test. Compare the same fixture and session count across runs. Record power, boot, kernel, KVM type and sample count. See [studies and methods](https://github.com/tamurtariq/pageroost/blob/main/docs/benchmarks.md) and [v0.2.0 defaults](https://github.com/tamurtariq/pageroost/blob/main/docs/m41.md).

**Source only** — [M46](https://github.com/tamurtariq/pageroost/blob/main/docs/m46.md) keeps the lean Python experiment opt-in. Do not assume the released installer enables it.

[Share feedback](https://github.com/tamurtariq/pageroost/issues/4) · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md)
