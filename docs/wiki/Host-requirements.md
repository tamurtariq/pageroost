# Check the Linux host before installing

v0.2.0 developer preview · [Home](README.md)

Use x86-64 Ubuntu 24.04 or 26.04. On Windows, run these checks inside Ubuntu on WSL2 with nested virtualization. Native macOS cannot host this Linux KVM guest.

```bash
uname -m
ls -l /dev/kvm
ps -p 1 -o comm=
stat -fc %T /sys/fs/cgroup
df -hT /srv
df -i /srv
```

Expect x86_64, a KVM device, systemd and cgroup2fs. These checks alone do not establish that a VM can boot. Run [installation and doctor](https://github.com/tamurtariq/pageroost/blob/main/docs/install.md), then the first build. Launch requires 768 MiB free under `/srv`. For checkpoints use local ext4 with 2,128 MiB and 64 free inodes per concurrent save. Budget up to 4 GiB per session for overlapping snapshots.

[Share feedback](https://github.com/tamurtariq/pageroost/issues/1) · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md)
