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
  <a href="https://velune-run.pages.dev/">Website</a> ·
  <a href="https://velune-run.pages.dev/get-started/">Get started</a> ·
  <a href="https://velune-run.pages.dev/mobile/">Mobile pairing</a> ·
  <a href="https://github.com/xiaoland/velune/releases">Preview downloads</a> ·
  <a href="docs/index.md">Documentation</a> ·
  <a href="https://github.com/xiaoland/velune/discussions">Discussions</a> ·
  <a href="https://github.com/xiaoland/velune/issues">Report an issue</a>
</p>

**Velune is an open-source desktop workspace for coding agents.** Follow multiple projects in tabs or split views, see which sessions need a reply, and continue the same conversations from your phone or iPad.

Your computer runs the agents and keeps their native session history. Install your preferred agents separately and use your own accounts or API providers. The public alpha includes **macOS and Android** downloads. [Check platform support](#platforms)

![Velune on macOS with two conversations and a shared composer](assets/screenshots/macos-split-workspace.png)

*Velune on macOS with sample conversations in Chinese.*

<details>
<summary>Single-session view</summary>

![Velune single-session workspace](assets/screenshots/macos-workspace.png)

</details>

## What you can do in Velune

- **Keep your sessions together.** Browse and organize conversations across agents, with execution status, unread markers, tabs, split views and separate windows.
- **Continue with another runtime.** Carry supported context into a new native session. Tool execution and approvals stay with the original session, and unsupported context produces an explicit error.
- **Choose your model connection.** Use a runtime's own provider or configure Velune-managed providers, models and routing. Subscription quotas remain specific to each provider.
- **Coordinate agents.** Follow native sub-agents and let independent sessions collaborate through Velune's tools.
- **Manage shared resources.** Organize instructions, skills, MCP services and sub-agent definitions through each runtime's supported capabilities.
- **Take control from your phone.** Connect a mobile client to a desktop host. That host keeps running the agents and holding their native histories.

See the [setup guide](https://velune-run.pages.dev/get-started/) or [pair a mobile device](https://velune-run.pages.dev/mobile/). The detailed [user manual](docs/usage.md) is in Chinese.

## Platforms

| Platform | Role | Availability |
| --- | --- | --- |
| macOS | Desktop host and remote client | macOS 15+, Apple Silicon / Intel |
| Windows | Desktop host and remote client | Source builds |
| Android | Remote client | Android 9+, arm64 signed APK |
| iPad | Remote client | Sign and install from the Mac app |
| iPhone | Remote client | Build from source |

Public preview builds are available for macOS and Android. macOS builds use ad-hoc signing and have no Apple notarization. Windows installer publication is deferred while dependency licensing is resolved. Follow the installation steps and available assets on the release page. [Releases](https://github.com/xiaoland/velune/releases)

Feature coverage differs by platform. See [platform availability and installation](docs/usage.md#平台与安装).

## Get started

### On your desktop

1. Download a build for your operating system from [Releases](https://github.com/xiaoland/velune/releases), when available. For source builds, follow the [development guide](docs/development.md).
2. Install Codex, Claude Code, Pi or an agent that supports the Agent Client Protocol (ACP). In Velune, open Settings → Agent Runtimes and import it.
3. Open an existing session or create a new one. Use the runtime's native model connection or configure a provider in Velune.

Follow the [runtime setup steps](docs/usage.md#添加运行时) to get started. Adapter versions and execution contracts are covered in the linked technical reference.

### On your phone or iPad

Keep Velune running on the desktop. Under **Settings → Devices**, create an invitation. Scan it with your mobile client, compare the codes on both screens and approve the connection on the desktop. See [mobile pairing and connection settings](docs/usage.md#手机与-ipad-连接桌面).

For iPad, the Mac app's **Settings → Devices → Install on iPad…** builds, signs and installs with your own Apple signing team in one action after setup. Prepare Xcode, the Rust toolchain and the matching Velune source version, then select your team and connected iPad. Device trust and Developer Mode must be enabled. [iPad installation](docs/usage.md#从-mac-应用安装到-ipad)

## Build and contribute

Development targets `develop`. Pull requests promote release source to `main`, where version PRs and releases are managed. Start with the development and contribution guides. [Development](docs/development.md) · [Contributing](CONTRIBUTING.md)

For bugs, include the app version, operating system, runtime version and a small reproduction when possible. Remove credentials and private conversation data from diagnostics. Use private vulnerability reporting for security issues. [Report a bug](https://github.com/xiaoland/velune/issues/new/choose) · [Report a vulnerability](https://github.com/xiaoland/velune/security/advisories/new)

## Documentation

- [User guide](docs/usage.md)
- [Developer guide](docs/development.md)
- [Product requirements](docs/prd/index.md)
- [Architecture](docs/product-tdd/architecture.md)
- [Full documentation index](docs/index.md)

## License

Velune is licensed under AGPL-3.0-only. Desktop builds include RelayKit, based on New API. Bundled dependencies retain their respective licenses and notices. Binary releases include corresponding source and build materials. [License](LICENSE) · [RelayKit notices](app/mac/Licenses/RelayKit/NOTICE.md)
