<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/velune-large-dark.svg">
    <img src="assets/brand/velune-large-graphite.svg" width="112" alt="Velune">
  </picture>
</p>

<h1 align="center">Velune</h1>

<p align="center"><strong>A native workspace for Codex, Claude Code, Pi and ACP agents.</strong></p>

<p align="center">English · <a href="README.zh-CN.md">简体中文</a></p>

<p align="center">
  <a href="https://velune.run/">Website</a> ·
  <a href="https://velune.run/get-started/">Get started</a> ·
  <a href="https://velune.run/mobile/">Mobile pairing</a> ·
  <a href="https://github.com/xiaoland/velune/releases">Preview downloads</a> ·
  <a href="docs/index.md">Documentation</a> ·
  <a href="https://github.com/xiaoland/velune/discussions">Discussions</a> ·
  <a href="https://github.com/xiaoland/velune/issues">Report an issue</a>
</p>

**Velune is an open-source desktop workspace for coding agents.** Follow multiple projects in tabs or split views, see which sessions need a reply, and continue the same conversations from your phone or iPad.

Your computer runs the agents and keeps their native session history. Install your preferred agents separately and use your own accounts or API providers. The public alpha includes **macOS and Android** downloads.

![Velune on Mac switching between a single session and split view](assets/screenshots/workspace.apng)

*Sample sessions on macOS · Still images [Single session](assets/screenshots/macos-workspace.png) / [Split view](assets/screenshots/macos-split-workspace.png)*

## What you can do in Velune

- **Keep your sessions together.** Browse and organize conversations across agents, with execution status, unread markers, tabs, split views and separate windows.
- **Continue with another runtime.** Carry supported context into a new native session. Tool execution and approvals stay with the original session, and unsupported context produces an explicit error.
- **Choose your model connection.** Use a runtime's own provider or configure Velune-managed providers, models and routing. Subscription quotas remain specific to each provider.
- **Coordinate agents.** Follow native sub-agents and let independent sessions collaborate through Velune's tools.
- **Manage shared resources.** Organize instructions, skills, MCP services and sub-agent definitions through each runtime's supported capabilities.
- **Take control from your phone.** Connect a mobile client to a desktop host. That host keeps running the agents and holding their native histories.

See the [setup guide](https://velune.run/get-started/) or [pair a mobile device](https://velune.run/mobile/). Explore the [user guide](https://velune.run/guides/) in English or [简体中文](https://velune.run/zh/guides/).

## How Velune compares

These are workflows documented by each project. Follow a project name for its source. Velune describes the current source tree. Check [release notes](https://github.com/xiaoland/velune/releases) for the downloadable preview.

| Project | Parallel work | Away from your desk | Agent and model controls |
| --- | --- | --- | --- |
| [Velune](docs/manual/en/index.md) | Native sessions, tabs, split views and side questions | Pair a phone or iPad to read files, reply and preview local sites | Continue across agents, route models, set usage limits and dispatch via MCP |
| [T3 Code](https://github.com/pingdotgg/t3code/blob/main/README.md) | Project threads on a computer or server | Desktop, browser and mobile clients connect to the server | Configure each provider CLI and its environment, including WSL |
| [HAPI](https://github.com/tiann/hapi) | CLI sessions managed through a hub | Web, PWA, Telegram Mini App, iOS and Android | Hand a running session between the terminal and a remote client |
| [Lody](https://github.com/LodyAI/Lody) | Separate Git worktrees with optional team sharing | Sync across desktop, web and mobile | Hand off a thread and uncommitted files, delegate to reusable roles |
| [Orca](https://github.com/stablyai/orca) | Chat or terminal in separate worktrees | Mobile access to remote runtimes, SSH hosts and cloud VMs | Run different CLIs in terminals and choose a runtime per worktree |

## Platforms

| Platform | Role | Availability |
| --- | --- | --- |
| macOS | Desktop host and remote client | macOS 15+, Apple Silicon / Intel |
| Windows | Desktop host and remote client | Source builds |
| Android | Remote client | Android 9+, arm64 signed APK |
| iPad | Remote client | Sign and install from the Mac app |
| iPhone | Remote client | Build from source |

Public preview builds are available for macOS and Android. macOS builds use ad-hoc signing and have no Apple notarization. Windows installer publication is deferred while dependency licensing is resolved. Follow the installation steps and available assets on the release page. [Releases](https://github.com/xiaoland/velune/releases)

Feature coverage differs by platform. See [platform availability and installation](https://velune.run/get-started/).

## Get started with the public preview

### On your desktop

1. Download a build for your operating system from [Releases](https://github.com/xiaoland/velune/releases), when available. For source builds, follow the [development guide](docs/deployment/development.md).
2. Install Codex, Claude Code, Pi or an agent that supports the Agent Client Protocol (ACP). In Velune, open Settings → Agent Runtimes and import it.
3. Open an existing session or create a new one. Use the runtime's native model connection or configure a provider in Velune.

Follow the [runtime setup steps](https://velune.run/get-started/) to get started.

### On your phone or iPad

Keep Velune running on the desktop. Under **Settings → Devices**, create an invitation. Scan it with your mobile client, compare the codes on both screens and approve the connection on the desktop. See [mobile pairing and connection settings](https://velune.run/mobile/).

For iPad, the Mac app's **Settings → Devices → Install on iPad…** builds, signs and installs with your own Apple signing team in one action after setup. Prepare Xcode, the Rust toolchain and the matching Velune source version, then select your team and connected iPad. Device trust and Developer Mode must be enabled. [iPad installation](https://velune.run/mobile/)

## Build and contribute

Development targets `develop`. Reviewed snapshots reach `main` through pull requests. Version PRs and releases are separate. Start with the development and contribution guides. [Development](docs/deployment/development.md) · [Contributing](CONTRIBUTING.md)

For bugs, include the app version, operating system, runtime version and a small reproduction when possible. Remove credentials and private conversation data from diagnostics. Use private vulnerability reporting for security issues. [Report a bug](https://github.com/xiaoland/velune/issues/new/choose) · [Report a vulnerability](https://github.com/xiaoland/velune/security/advisories/new)

## Documentation

- [User guide](docs/manual/en/index.md)
- [Developer guide](docs/deployment/development.md)
- [Product requirements](docs/prd/index.md)
- [Development and testing](docs/development/index.md)
- [Full documentation index](docs/index.md)

## License

Velune is licensed under AGPL-3.0-only. Desktop builds include RelayKit, based on New API. Bundled dependencies retain their respective licenses and notices. Binary releases include corresponding source and build materials. [License](LICENSE) · [RelayKit notices](app/mac/Licenses/RelayKit/NOTICE.md)
