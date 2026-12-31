---
name: Performance report
about: Compare memory, writeback, session density or latency against a baseline
title: "[Performance] "
---

<!-- This issue is public. Report vulnerabilities privately at https://github.com/tamurtariq/pageroost/security/advisories/new
Remove secrets, private code, identifying paths and host details. Never attach VM memory, disks, checkpoints or raw logs. -->

## Comparison

Give both tags or commits, runtime profiles, guest versions, idle settings, workload, number of concurrent sessions and arrival schedule.

## Host and limits

Include CPU, Linux kernel, WSL2 or native, power state, storage type, memory limit, swap and any competing load.

## Measurements

Give units, sample counts, repetitions, order, warmup treatment and failures. Explain what starts and ends each latency measurement. Include mean and peak memory, writes and p99 where relevant. Specify whether I/O includes other work.

## Reproduction

Provide minimal safe commands or a public fixture. What changed, and how consistently?
