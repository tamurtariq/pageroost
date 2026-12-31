# PageRoost host CLI

Build and test trusted C, C++, Python and shell workspaces in Firecracker microVMs on x86-64 Linux.
This developer preview contains the host supervisor only. It needs the matching
guest disks, kernel, Firecracker and jailer, plus KVM, sudo and systemd for named sessions.
For a complete installation, follow the [Ubuntu guide](https://github.com/tamurtariq/pageroost/blob/v0.1.2/docs/install.md).

The Ubuntu installer manages its own launcher at `~/.local/bin/pageroost`.
Use an isolated Cargo installation prefix to avoid shadowing it. With the matching
v0.1.2 cache already prepared, run these commands from the Cargo installation prefix.

```sh
cache="$HOME/.cache/pageroost/v0.1.2"
sudo ./bin/pageroost doctor --cache "$cache"
sudo ./bin/pageroost create demo --cache "$cache" --workspace /path/to/project
sudo ./bin/pageroost build demo
sudo ./bin/pageroost test demo
sudo ./bin/pageroost destroy demo
```

Import takes a snapshot. Destroy discards changes. Use trusted projects only.
