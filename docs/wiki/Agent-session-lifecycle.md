# Choose what stays in memory

v0.2.0 developer preview · [Home](README.md)

The default is warm. Opt into suspend for short pauses or checkpoint for longer waits using the [agent API](https://github.com/tamurtariq/pageroost/blob/main/docs/m21.md).

```text
Trusted Linux account
  Orchestrator or optional MCP adapter
          | local API
  PageRoost host supervisor ---- host storage
          | vsock                private disk + checkpoint
  --------|---- Firecracker VM boundary ------------------
  Rust PID 1 -> offline build and test -> private workspace
```

The host owns the original project. The VM sees a copy. The client can send tool results to a model provider, even when the guest is offline.

Warm -> Suspend -> Checkpoint is an optional policy. Suspend pauses the vCPU with RAM resident. Checkpoint saves state to disk and stops Firecracker. Run the [two-terminal exercise](https://github.com/tamurtariq/pageroost/blob/main/docs/install.md) to check that a restored session keeps its guest identity and job history. Recovery requires the same Linux boot and a valid lease. Keep secrets out of plaintext disks and snapshots.

[Share feedback](https://github.com/tamurtariq/pageroost/issues/4) · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md)
