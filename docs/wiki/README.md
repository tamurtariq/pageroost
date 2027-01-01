# PageRoost developer guide

Keep a trusted project in a private Linux microVM while an AI coding agent works. When the agent pauses, you can checkpoint the session to release memory and restore it later on the same host boot.

**[Start here](Start-here.md)** · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md) · [v0.2.0 developer preview](https://github.com/tamurtariq/pageroost/releases/tag/v0.2.0)

| I want to… | Guide |
| --- | --- |
| Compare verified hosts | [Compatibility matrix](Host-requirements.md) |
| Fix KVM, PATH or a busy slot | [WSL2 troubleshooting](WSL2-troubleshooting.md) |
| Understand what runs on the host and in the guest | [Agent session lifecycle](Agent-session-lifecycle.md) |
| Give an AI coding agent a workspace | [Claude Code and MCP](Claude-Code-and-MCP.md) |
| Bring back a patch or binary | [Workspace export](Workspace-export.md) |
| Diagnose setup and restore problems | [Troubleshooting](Troubleshooting.md) |
| Compare idle memory and first-test latency | [Performance studies](Performance-studies.md) |
| Test a build or share feedback | [Contributor lab](Contributor-lab.md) |

**Before you start** — Use trusted code and one local account. Keep credentials on the host. Guest storage and checkpoints may contain plaintext code. [Read the security boundaries](https://github.com/tamurtariq/pageroost#security-and-trust-boundaries).

The handbook tracks the code. These pages help you find the right exercise. See the [Foviq Tools demo](https://tools.foviq.com/open-source/pageroost/#demo) for a measured session lifecycle.
