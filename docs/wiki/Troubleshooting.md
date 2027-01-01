# Find the first failing step

v0.2.0 developer preview · [Home](README.md)

| Symptom | Next check |
| --- | --- |
| Command missing | Run `export PATH="$HOME/.local/bin:$PATH"` in the current Linux terminal. |
| Doctor fails | Check KVM, systemd and the [install requirements](https://github.com/tamurtariq/pageroost/blob/main/docs/install.md). For Python run `pageroost doctor --runtime python` after runtime setup. |
| Session stays warm | Check that the agent requested checkpointing. Inspect `pageroost stats NAME --json` for a deferral reason. |
| Restore fails | Check free space and inodes under /srv. Inspect `pageroost recover NAME` before considering `--resume`. |

A concurrent save needs 2,128 MiB and 64 free inodes for admission. Budget up to 4 GiB per session for overlapping snapshots. A full volume can prevent wake. Never delete backing files by hand. See [checkpoint recovery](https://github.com/tamurtariq/pageroost/blob/main/docs/m23.md). Confirm the expected job history before sending another edit.

[Share feedback](https://github.com/tamurtariq/pageroost/issues/1) · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md)
