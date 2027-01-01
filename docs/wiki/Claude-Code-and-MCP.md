# Reconnect to a workspace from Claude Code

v0.2.0 developer preview · [Home](README.md)

Install PageRoost v0.2.0 and prepare Python. Follow [Try the failing test](https://github.com/tamurtariq/pageroost-mcp#try-the-failing-test) to clone the standalone adapter and set up its fixture in a new directory on ext4. The model and adapter stay outside the guest.

Follow the [installed path guide](https://github.com/tamurtariq/pageroost/blob/main/docs/m33.md). In the [client config](https://github.com/tamurtariq/pageroost-mcp/tree/main/examples/mcp), replace the sample paths with absolute Linux paths. Set `--cli` to the expanded value of `$HOME/.local/share/pageroost/0.2.0/libexec/pageroost`. Leave `pageroost serve` running. Claude Code launches the adapter under the same Linux account. Check [Troubleshooting](Troubleshooting.md) for disk requirements and inspect `checkpoint_deferred_reason` if the session stays warm. Keep export and destroy approvals enabled.

Use the [two prompts](https://github.com/tamurtariq/pageroost-mcp#connect-claude-code) with the same configuration. Expect two failures, a guest edit and a build. After reconnecting, expect both tests to pass on the same session. Review the exported patch, then destroy the session and check `pageroost list`.

[Share feedback](https://github.com/tamurtariq/pageroost/issues/3) · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md)
