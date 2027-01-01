# Bring a change back to the host

v0.2.0 developer preview · [Home](README.md)

Use the [workspace example](https://github.com/tamurtariq/pageroost/blob/main/docs/m32.md) with its matching source fixture. The feature ships in v0.2.0. For installed commands replace `./pageroost` with `pageroost`.

1. Inspect the file inventory. Keep the session generation and file digest for edits. Wait for builds to finish.
2. Export a text patch or select a single artifact with `--file`. Use a new path in a private directory outside the project.
3. Check the skipped list. Binary-only changes may produce no patch. Inspect paths and generated files, then use `git apply --check` on a clean copy for a nonempty patch.
4. Retest the clean copy after applying the reviewed change. Destroy the session only after saving the work you want.

The original host project should remain unchanged. Export never merges changes automatically.

[Share feedback](https://github.com/tamurtariq/pageroost/issues/3) · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md)
