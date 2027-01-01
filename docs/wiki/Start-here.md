# Run a first test without importing your code

v0.2.0 developer preview · [Home](README.md)

Use the [v0.2.0 installer](https://github.com/tamurtariq/pageroost/blob/v0.2.0/docs/install.md) in Ubuntu as a normal sudo-enabled user. Follow **First build** in the same terminal. The example creates a private copy of the vector project, builds it, tests it and destroys the session.

Look for `PASS vector length`. On a fresh host, `pageroost list --json` should then be empty. If a step fails, stop and inspect `pageroost list` before repeating it. Export any work you need before destroying a session.

Next, try the bundled Python example under **Add runtimes and connect an agent**. The installer prepares C only.

[Share feedback](https://github.com/tamurtariq/pageroost/issues/1) · [Developer handbook](https://github.com/tamurtariq/pageroost/blob/main/docs/README.md)
