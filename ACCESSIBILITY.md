# Accessibility in PageRoost

Our goal is to make installation, session management and the documentation usable with a keyboard, magnification or a screen reader. The main interfaces are terminal commands, Markdown guides and a local API. The [quickstart](README.md#60-second-quickstart-after-installation) targets x86-64 Ubuntu with KVM. The [MacBook plan](docs/macos-e2e.md) covers portable checks and remote guest testing.

## Using the project

- Run `./pageroost --help` from a reviewed source checkout to read the command list. Use `./pageroost list --json` on a configured Linux host for structured session data.
- Run setup and examples one command at a time so you can review output and respond to sudo prompts.
- In brief, a warm guest is running, suspension pauses execution and a checkpoint saves state to disk and stops the VM. The next tool call wakes the guest.

Wide results tables, diagrams, lengthy logs and terminal prompts can be difficult to navigate at high zoom or with a screen reader. Actual behavior depends on the terminal, browser and assistive technology. We have not completed a formal accessibility audit.

## Checks for contributors

Navigate the changed guide or workflow using only a keyboard. Check the heading order, descriptive links, visible focus and readable text at increased zoom. With a screen reader, listen to the command, result and any error and confirm the next action is clear. Include a text summary of charts and avoid relying on color or symbols alone. Report which checks you ran.

## Report a barrier

[Open a bug report](https://github.com/tamurtariq/pageroost/issues/new?template=bug.md) with the command or page, the step that blocked you and the result you needed. Terminal, browser and assistive technology details are optional. You do not need to disclose a disability, identity, private project or screenshot. For sensitive security concerns use [private reporting](SECURITY.md).
