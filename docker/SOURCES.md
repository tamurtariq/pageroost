# PageRoost container sources

* [PageRoost v0.1.1 source, Linux 6.12.123 source and checksums](https://github.com/tamurtariq/pageroost/releases/tag/v0.1.1). The guest kernel config is in /opt/cache/image/kernel.config. The matching build script is guest/kernel/build.sh in the PageRoost source.
* [Firecracker and jailer v1.19.0](https://github.com/firecracker-microvm/firecracker/releases/tag/v1.19.0). See /opt/notices/release-v1.19.0-x86_64 for the upstream notices.
* Ubuntu 24.04 packages are identified by source name and version in /opt/notices/guest-packages.tsv and the runtime dpkg database. Ubuntu source archives are available via https://launchpad.net/ubuntu/+source/ followed by the source package name and version. Package notices live under /opt/notices/ubuntu and /usr/share/doc.
* The distribution files are in the [PageRoost repository](https://github.com/tamurtariq/pageroost). The OCI revision label identifies their commit. The bundled release revision is in /opt/notices/REVISION.
