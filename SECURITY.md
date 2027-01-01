# PageRoost security policy

## Report a vulnerability privately

Sign in to GitHub and [report a vulnerability](https://github.com/tamurtariq/pageroost/security/advisories/new) to the repository maintainers. You can also use **Security → Report a vulnerability** on the [security page](https://github.com/tamurtariq/pageroost/security). Keep the report and any proposed fix private during triage. Do not open a public issue or pull request with vulnerability details.

Include the following if available.

- The release tag or full commit, installation method, host distribution, kernel, architecture and affected runtime.
- What you expected, what happened, the impact and which permissions were required.
- A minimal reproduction using synthetic data on a system you control. Describe any workaround you have verified.

Remove tokens, names, host paths, private code and service addresses. Never attach guest RAM, checkpoint files, private images, credentials or complete host logs. If disclosure could expose someone else's data, describe the risk without accessing or collecting that data. Follow up in the same private report for coordination.

## Versions and scope

| Version | Reporting guidance |
| --- | --- |
| Main and the latest developer preview, currently v0.2.0 | Report suspected security problems with the exact revision. Fixes may ship in a subsequent preview. |
| Earlier previews, including the v0.1.1 container | Include the affected version and whether the current source also exhibits the problem. No backport commitment. |

PageRoost is a developer preview for one trusted local account and reviewed, offline projects. It runs privileged setup and supervision on Linux, uses the Firecracker jailer and exposes a local Unix socket API. It does not provide a multi-tenant service or a guarantee for hostile code. Treat AI-generated changes and build scripts as untrusted until reviewed.

Report unexpected host access, cross-session data exposure, unsafe workspace imports, incorrect socket or lease authorization, update integrity failures and disclosure of checkpoint contents. Protect local storage because checkpoints may contain plaintext data. See [trust boundaries](README.md#security-and-trust-boundaries) and [checkpoint recovery](docs/m23.md#storage-and-recovery).

For conduct concerns see the [code of conduct](CODE_OF_CONDUCT.md). Use public [bug reports](https://github.com/tamurtariq/pageroost/issues/new/choose) only for non-sensitive problems.
