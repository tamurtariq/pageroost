# Claude Code walkthrough for fixing two failing tests across a checkpoint

[Wiki](README.md) / [Tested hosts](Host-requirements.md) / [WSL2 troubleshooting](WSL2-troubleshooting.md)

This exercise gives Claude Code a disposable Python project. You will close the client, let the VM checkpoint, reconnect and bring a reviewed patch back to Linux. The model runs outside the guest. Use only the public fixture. Tool results can reach your model provider.

**Test scope.** We ran Claude Code on Windows with Ubuntu 24.04 under WSL2. Ubuntu 26.04 passed the guest and API checks only. The Claude test started the installed API binary directly with the test account identity. The installation checks exercised `pageroost serve` separately with the bundled API examples. The complete interactive launcher sequence below was not tested as one run.

## 1. Prepare Ubuntu

Complete the [v0.2.0 install and first build](../install.md#one-command). Use an ordinary sudo-enabled Linux user, Git, Python 3.10+ and local ext4. Allow 2,128 MiB and 64 free inodes per concurrent save under /srv, with up to 4 GiB per session for overlapping snapshots. Install and sign in to Claude Code separately on Windows or Linux.

Start in Ubuntu. Use fresh paths and stop on any error. If you already have these directories, choose new ones and update the client config too.

```bash
(
set -e
export PATH="$HOME/.local/bin:$PATH"
pageroost init --runtime python
pageroost doctor --runtime python
mkdir -p "$HOME/src"
git clone https://github.com/tamurtariq/pageroost-mcp.git "$HOME/src/pageroost-mcp"
cd "$HOME/src/pageroost-mcp"
git checkout --detach d93aa314a06ba5d039b3043cb6b0af7f2d5e6375
demo="$HOME/pageroost-demo"
mkdir -m 700 "$demo" "$demo/projects" "$demo/exports"
cp -r examples/projects/totals "$demo/projects/"
(cd "$demo/projects/totals" && sha256sum *.py) > "$demo/before.sha256"
whoami
echo "$HOME"
pageroost serve --workspace-root "$demo/projects"
)
```

If setup stops, inspect the first error and any directories already created before retrying. Leave this terminal running when the API starts. The API owns the session across clients. If an old unit blocks creation, follow [slot recovery](WSL2-troubleshooting.md#3-handle-a-slot-that-is-still-shutting-down). The adapter's optional live stress test is separate and can hit this race.

## 2. Configure the client

Save the pinned [Windows with WSL2 JSON](https://github.com/tamurtariq/pageroost-mcp/blob/b2cefc1381451f838d041927a3fdee0816445cdf/examples/mcp/windows-wsl.json) or [Linux JSON](https://github.com/tamurtariq/pageroost-mcp/blob/b2cefc1381451f838d041927a3fdee0816445cdf/examples/mcp/linux.json) as `my-pageroost.json` in a private, empty client directory outside the project. We exercised the Windows template after substituting the distro, username and home paths. We reviewed the Linux template without running Claude Code on Linux. The older JSON in the pinned checkout expects a source build.

- For PowerShell use the registered distro from `wsl.exe -l -v` after `-d` and the Ubuntu username after `-u`.
- In either config replace every `/home/developer` with the absolute Linux home printed earlier. JSON does not expand `$HOME`. Check the adapter script path, projects root, exports directory and installed `0.2.0/libexec/pageroost`.
- Keep project `totals`, runtime `python` and allowed artifact `totals.py`. Keep export and destroy approvals enabled.

From the client directory in PowerShell or Linux, launch Claude Code. It starts the stdio adapter. Use only PageRoost tools for this fixture. The strict flag selects MCP servers and does not disable built-in tools. Decline unrelated tool requests.

```text
claude --strict-mcp-config --mcp-config ./my-pageroost.json
```

## 3. Reproduce the bug and stop after the build

If you just destroyed the first-build demo, allow its transient service to unload before creating another session.

> Use only PageRoost MCP tools. Create a Python session labelled demo with ttl_s 900, idle_ms 1000 and snapshot_ms 4000. Read totals.py and test_totals.py. Run test job 1 and report the failures. Fix total to ignore negative values using the original SHA-256 in edit job 2. Change only totals.py. Build job 3 and report the handle. Leave the session alive without exporting or destroying it.

Both original tests should fail. The mixed input sums to 41 instead of 42, and the negative-only input returns -3 instead of zero. Confirm the edit and build succeeded. Save the handle, exit Claude and leave the Ubuntu API running.

## 4. Reconnect and export

Wait at least four seconds. Saving can take longer. Open a new Claude process with the same command before the 900-second lease expires, on the same Linux boot.

> Use only PageRoost. Find demo with sessions and match the handle I saved. Check stats before waking it. Stop if it is not checkpointed. Resume the same generation and verify latest is 3. Run test job 4. If both tests pass, ask before exporting fix.patch and totals.py as fixed.py. Report skipped paths. Keep the session alive.

Give Claude your saved handle. If still warm, inspect the [deferral reason](WSL2-troubleshooting.md#4-diagnose-a-reconnect) before retrying. After a lost response reconcile the job ID before issuing another mutation. Expect two passing tests. Approve only those two new filenames. In our run the patch was partial because it skipped two generated bytecode files. Review every skip.

## 5. Verify the patch outside the VM

Open a second Ubuntu shell under the same account. Inspect both files first. Stop if the patch does anything beyond filtering negative numbers in totals.py. Run only trusted, reviewed code on the host.

```bash
demo="$HOME/pageroost-demo"
cat "$demo/exports/fix.patch"
cat "$demo/exports/fixed.py"
```

After review run this block. It checks a fresh copy and leaves the original project alone.

```bash
(
  set -e
  demo="$HOME/pageroost-demo"
  check=$(mktemp -d "$demo/review.XXXXXXXX")
  cp -r "$demo/projects/totals/." "$check/"
  cd "$check"
  git apply --check "$demo/exports/fix.patch"
  git apply "$demo/exports/fix.patch"
  cmp totals.py "$demo/exports/fixed.py"
  python3 -B -m unittest discover -v
  cd "$demo/projects/totals"
  sha256sum -c "$demo/before.sha256"
)
```

Expect two passing tests, silent `cmp` and both original files marked OK. Ask Claude to destroy only the verified demo handle and confirm that it has disappeared from sessions. Stop the API with Ctrl+C. Run `"$HOME/.local/bin/pageroost" list --json` in Ubuntu. An otherwise idle host should show `[]`. Exports and the review copy remain on disk.

[Report friction](https://github.com/tamurtariq/pageroost/issues/3) with sanitized versions and the first failing step. [See the test record](Host-requirements.md).
