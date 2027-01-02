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
- **Route model requests.** Keep the agent’s own connection or use Velune’s model reverse proxy to split traffic across accounts, reserve quota and configure fallbacks.
- **Analyze a slow or costly turn.** Drill down from project totals to request costs, cache reuse, time to first output and individual retries.
- **Coordinate agents.** Follow native sub-agents and let independent sessions collaborate through Velune's tools.
- **Build a resource library.** Organize instructions, skills, MCP services and sub-agent definitions through each runtime's supported capabilities.
- **Take control from your phone.** Connect a mobile client to a desktop host. That host keeps running the agents and holding their native histories.

See the [setup guide](https://velune.run/get-started/) or [pair a mobile device](https://velune.run/mobile/). Explore the [user guide](https://velune.run/guides/) in English or [简体中文](https://velune.run/zh/guides/).

## How Velune compares

Checked against public docs and source on January 2, 2027. Follow the column headings and linked cells for evidence. **—** means we could not verify that operation in the sources reviewed. Support varies by agent and platform. Velune refers to this source tree. See [release notes](https://github.com/xiaoland/velune/releases) for downloadable builds.

### Resource library

| Action | [Velune][cmp-v-resource-library] | [T3 Code][cmp-t-tools] | [HAPI][cmp-h-agents] | [Lody][cmp-l-skills] | [Orca][cmp-o-cli-skills] |
| --- | --- | --- | --- | --- | --- |
| Reuse instructions | Library and path rules | [Insert editable skill text][cmp-t-composer] | [CLI slash commands][cmp-h-composer] | [Scoped prompt shortcuts][cmp-l-prompt-shortcuts] | — |
| Work with skills | Create, edit, sync | Hide or enable per project | [Pick with `$`][cmp-h-composer] | Browse and invoke, read-only | Install, delete, share |
| Reuse agent definitions | Subagent definitions | — | — | [Roles with model and permissions][cmp-l-agent-roles] | — |
| Add MCP servers | Command, URL or JSON | Copy from installed agents | Read native config, e.g. Codex | [Catalog, command or HTTP][cmp-l-mcp] | [Catalog or pasted config][cmp-o-agents-mcp-servers] |
| Choose where MCP runs | Agent, project, provider, model | Environment or project | Antigravity project config | [Workspace to individual turn][cmp-l-mcp] | [Host, agent, workspace][cmp-o-agents-mcp-servers] |
| Write to agent files | Copy once or take over sync | Leaves native MCP intact | — | Skills are read-only | Install to agent directories |
| Share across hosts | [Linked copies, conflict review][cmp-v-docs-prd-working-with-agents-md] | — | — | [Shared MCP definitions, local secrets][cmp-l-mcp] | [Skill links, MCP config copy][cmp-o-agents-mcp-servers] |
| Review resource updates | Diff Git against local edits | — | — | — | Review bundled skill updates per folder |
| Check before sending | Matched rules and agent limits | — | — | [MCP readiness per machine][cmp-l-mcp] | [MCP list before first message][cmp-o-agents-native-chat] |

### Usage, context and performance analytics

| Action | [Velune][cmp-v-docs-prd-models-and-usage-md] | [T3 Code][cmp-t-usage] | [HAPI][cmp-h-usage-and-quotas] | [Lody][cmp-l-usage-and-quota] | [Orca][cmp-o-agents-usage-tracking] |
| --- | --- | --- | --- | --- | --- |
| Break down tokens | Device, project, session, turn, model | [Provider and model][cmp-t-apps-web-src-components-usage-usagepage-tsx] | Agent and model, Hub owner | Model and member | [Model and project for Codex][cmp-o-src-renderer-src-components-stats-codexusagedetails-tsx] |
| Check spending | [Request estimates and provider reports][cmp-v-app-mac-analytics-usage-providerreportscontroller-swift] | Custom prices and aliases | No cost in dashboard | Priced subtotal | Local price estimates |
| Inspect cache reuse | [Cache reads per request][cmp-v-app-mac-analytics-evidence-requestdetailcontroller-swift] | [Hit rate, reads and writes][cmp-t-apps-web-src-components-usage-usagebreakdown-ts] | Hit rate, reads and writes | — | [Claude reuse rate][cmp-o-src-renderer-src-components-stats-claudeusagedetails-tsx] |
| Monitor quota windows | Per account and window | Deduplicate across hosts | Per machine and account | Countdowns and widgets | Timers and credit balances |
| Inspect context use | [Fixed input, growth, prompt category sizes][cmp-v-app-mac-analytics-context-harnessmetrics-swift] | [Window usage][cmp-t-packages-client-runtime-src-state-contextwindow-ts] | [Used, free and cached][cmp-h-composer] | Context window gauge | [Categories if reported][cmp-o-agents-supported] |
| Inspect compaction | Reported vs inferred events | [Manual `/compact`][cmp-t-composer] | [Live Codex status][cmp-h-codex-shared-sessions] | Inline progress and completion | [Manual `/compact`][cmp-o-agents-native-chat] |
| Compare run times | [P50/P95 by agent, model or effort][cmp-v-app-mac-analytics-quality-executioncomparisoncontroller-swift] | — | Session time minus approval and question waits | — | — |
| Measure latency | [First output and total time][cmp-v-app-mac-analytics-evidence-requestdetailcontroller-swift] | — | — | — | — |
| Compare output speed | [Tokens/s with and without waiting][cmp-v-app-mac-analytics-quality-outputratecontroller-swift] | — | — | — | — |
| Trace a retry | [Each attempt and final outcome][cmp-v-app-mac-analytics-evidence-requestdetailcontroller-swift] | — | — | — | — |
| Share usage data | [Filtered JSON records][cmp-v-app-mac-analytics-evidence-exportcontroller-swift] | CLI usage JSON | Turn and wait times as JSON | Usage card | [Usage card][cmp-o-src-renderer-src-components-stats-shareusagecard-tsx] |

### Model reverse proxy and routing

| Action | [Velune][cmp-v-model-routing] | [T3 Code][cmp-t-providers-codex] | [HAPI][cmp-h-usage-and-quotas] | [Lody][cmp-l-ai-providers] | [Orca][cmp-o-agents-codex-hot-swap] |
| --- | --- | --- | --- | --- | --- |
| Choose an account | Select provider per model | Compatible Codex instances | Uses machine CLI login | Isolated profiles | Switch Codex or Claude |
| Handle quota exhaustion | Skip exhausted route members | [Use eligible reset credits][cmp-t-usage] | Check next reset | [Schedule Claude to resume][cmp-l-scheduled-tasks] | Auto-switch eligible accounts |
| Connect through a proxy | [Built-in model gateway][cmp-v-packages-gateway-src-runtime-ingress-rs] | [External CLIProxyAPI hub][cmp-t-providers-claude] | — | MiniMax CLI adapter | — |
| Serve model APIs to agents | [Chat Completions, Responses, Messages, Gemini][cmp-v-packages-gateway-src-runtime-ingress-rs] | — | — | — | — |
| Translate between APIs | [Per upstream model][cmp-v-packages-gateway-tests-dispatch-translation-rs] | — | — | — | — |
| Share a CLI subscription across agents | [Devin, for example][cmp-v-devin-provider] | — | — | — | — |

**How Velune picks an upstream**

A [route](docs/manual/en/model-routing.md) gives several models one name. For example, split traffic between two accounts, keep a third in reserve and test which one would receive the next request.

| Routing decision | What you can configure or check |
| --- | --- |
| Split requests | Use an ordered list, round robin or weights. Nest accounts in groups to give each group its own share. |
| Prefer a model | Rank by price, measured speed, load, free access or time until quota reset. |
| Keep a conversation on one model | Set session affinity separately at each level. |
| Reserve capacity | Set a daily cap, pace usage across a quota window or protect a minimum dollar balance. |
| Fail over | Reserve fallback members. If the gateway cannot tell whether work was committed, it stops to avoid duplicate work. |
| Test a draft | Inspect candidate order and skip reasons without calling a model or advancing the rotation. |

### Conversations and delegation

| Action | [Velune][cmp-v-conversations] | [T3 Code][cmp-t-composer] | [HAPI][cmp-h-composer] | [Lody][cmp-l-session] | [Orca][cmp-o-agents-native-chat] |
| --- | --- | --- | --- | --- | --- |
| Edit queued messages | Edit, reorder, withdraw | Edit or remove | Edit or cancel | [Edit, reorder, delete][cmp-l-mobile] | Drag, edit, delete |
| Steer a running turn | Insert with active settings | Send now | While remotely controlled | [Steer from queue][cmp-l-mobile] | Steer a queued card |
| Ask a side question | [Temporary, shared across devices][cmp-v-docs-prd-conversations-md] | [Bring results back to chat][cmp-t-thread-sidebar] | — | Side chat in same folder | Fork beside chat |
| Fork a conversation | [From a completed turn][cmp-v-docs-prd-conversations-md] | Latest completed reply | [At a message on supported agents][cmp-h-conversation-history] | Earlier replies in Claude or Codex | Any finished turn |
| Switch agents | New native session with supported context | Selected history, reattach files | [Cross-agent branch][cmp-h-conversation-history] | Bounded replay in same thread | [Terminal handoff prompt][cmp-o-agents-codex] |
| Delegate work | [Submit and track via MCP][cmp-v-local-mcp] | [Linked machine or worktree][cmp-t-subagents] | [Find, message, spawn peers][cmp-h-peer-sessions] | [Delegate by role][cmp-l-agent-roles] | [Supervised workers and gates][cmp-o-cli-orchestration] |
| Schedule work | [Time zone preview, skip missed runs][cmp-v-docs-prd-collaboration-and-schedules-md] | [Once, recurring, webhook][cmp-t-project-settings] | Timed message | [Recurring or one-off][cmp-l-scheduled-tasks] | [Cron or RRULE, prechecks][cmp-o-cli-automations] |

### Execution environments and remote access

| Action | [Velune][cmp-v-environments] | [T3 Code][cmp-t-remote-access] | [HAPI][cmp-h-how-it-works] | [Lody][cmp-l-machines] | [Orca][cmp-o-ssh] |
| --- | --- | --- | --- | --- | --- |
| Connect a host | Node or SSH, grouped by environment | Server or managed SSH | Runner and Hub | Machine daemon | Managed server over SSH |
| Isolate edits | [Target an existing worktree][cmp-v-local-mcp] | [Delegate into a new worktree][cmp-t-subagents] | [Spawn with worktree mode][cmp-h-peer-sessions] | [Fork to worktree][cmp-l-session] | Remote worktrees |
| Continue on a phone | [Pair with desktop][cmp-v-mobile] | Mobile app or browser | PWA or native apps | [Mobile app][cmp-l-mobile] | [Pair with desktop or server][cmp-o-mobile] |
| Inspect remote files | [Open linked line ranges][cmp-v-linked-files] | [Files and diff panels][cmp-t-thread-sidebar] | File browser and Git diff | [File tree and diff comments][cmp-l-mobile] | [Edit files and review diffs][cmp-o-mobile] |
| Preview a local site | [Forward a port to the phone][cmp-v-port-forwarding] | Open localhost on device | — | [Quick Tunnel][cmp-l-preview] | SSH port forwarding |

[cmp-v-resource-library]: docs/manual/en/resource-library.md
[cmp-t-tools]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/tools.md
[cmp-h-agents]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/agents.md
[cmp-l-skills]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28reference%29/%28agents-and-extensions%29/skills.mdx
[cmp-o-cli-skills]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/cli/skills.mdx
[cmp-t-composer]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/composer.md
[cmp-h-composer]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/composer.md
[cmp-l-prompt-shortcuts]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28workspace-tools%29/prompt-shortcuts.mdx
[cmp-l-agent-roles]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28guides%29/agent-roles.mdx
[cmp-l-mcp]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28reference%29/%28agents-and-extensions%29/mcp.mdx
[cmp-o-agents-mcp-servers]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/agents/mcp-servers.mdx
[cmp-v-docs-prd-working-with-agents-md]: docs/prd/working-with-agents.md
[cmp-o-agents-native-chat]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/agents/native-chat.mdx
[cmp-v-docs-prd-models-and-usage-md]: docs/prd/models-and-usage.md
[cmp-t-usage]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/usage.md
[cmp-h-usage-and-quotas]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/usage-and-quotas.md
[cmp-l-usage-and-quota]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28reference%29/%28usage-and-ops%29/usage-and-quota.mdx
[cmp-o-agents-usage-tracking]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/agents/usage-tracking.mdx
[cmp-t-apps-web-src-components-usage-usagepage-tsx]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/apps/web/src/components/usage/UsagePage.tsx
[cmp-o-src-renderer-src-components-stats-codexusagedetails-tsx]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/src/renderer/src/components/stats/CodexUsageDetails.tsx
[cmp-v-app-mac-analytics-usage-providerreportscontroller-swift]: app/mac/Analytics/Usage/ProviderReportsController.swift
[cmp-v-app-mac-analytics-evidence-requestdetailcontroller-swift]: app/mac/Analytics/Evidence/RequestDetailController.swift
[cmp-t-apps-web-src-components-usage-usagebreakdown-ts]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/apps/web/src/components/usage/usageBreakdown.ts
[cmp-o-src-renderer-src-components-stats-claudeusagedetails-tsx]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/src/renderer/src/components/stats/ClaudeUsageDetails.tsx
[cmp-v-app-mac-analytics-context-harnessmetrics-swift]: app/mac/Analytics/Context/HarnessMetrics.swift
[cmp-t-packages-client-runtime-src-state-contextwindow-ts]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/packages/client-runtime/src/state/contextWindow.ts
[cmp-o-agents-supported]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/agents/supported.mdx
[cmp-h-codex-shared-sessions]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/codex-shared-sessions.md
[cmp-v-app-mac-analytics-quality-executioncomparisoncontroller-swift]: app/mac/Analytics/Quality/ExecutionComparisonController.swift
[cmp-v-app-mac-analytics-quality-outputratecontroller-swift]: app/mac/Analytics/Quality/OutputRateController.swift
[cmp-v-app-mac-analytics-evidence-exportcontroller-swift]: app/mac/Analytics/Evidence/ExportController.swift
[cmp-o-src-renderer-src-components-stats-shareusagecard-tsx]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/src/renderer/src/components/stats/ShareUsageCard.tsx
[cmp-v-model-routing]: docs/manual/en/model-routing.md
[cmp-t-providers-codex]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/providers-codex.md
[cmp-l-ai-providers]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28reference%29/%28agents-and-extensions%29/ai-providers.mdx
[cmp-o-agents-codex-hot-swap]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/agents/codex-hot-swap.mdx
[cmp-l-scheduled-tasks]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28guides%29/scheduled-tasks.mdx
[cmp-v-packages-gateway-src-runtime-ingress-rs]: packages/gateway/src/runtime/ingress.rs
[cmp-t-providers-claude]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/providers-claude.md
[cmp-v-packages-gateway-tests-dispatch-translation-rs]: packages/gateway/tests/dispatch/translation.rs
[cmp-v-devin-provider]: docs/manual/en/devin-provider.md
[cmp-v-conversations]: docs/manual/en/conversations.md
[cmp-l-session]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28core-concepts%29/session.mdx
[cmp-l-mobile]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28guides%29/mobile.mdx
[cmp-v-docs-prd-conversations-md]: docs/prd/conversations.md
[cmp-t-thread-sidebar]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/thread-sidebar.md
[cmp-h-conversation-history]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/conversation-history.md
[cmp-o-agents-codex]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/agents/codex.mdx
[cmp-v-local-mcp]: docs/manual/en/local-mcp.md
[cmp-t-subagents]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/subagents.md
[cmp-h-peer-sessions]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/peer-sessions.md
[cmp-o-cli-orchestration]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/cli/orchestration.mdx
[cmp-v-docs-prd-collaboration-and-schedules-md]: docs/prd/collaboration-and-schedules.md
[cmp-t-project-settings]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/project-settings.md
[cmp-o-cli-automations]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/cli/automations.mdx
[cmp-v-environments]: docs/manual/en/environments.md
[cmp-t-remote-access]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/remote-access.md
[cmp-h-how-it-works]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/how-it-works.md
[cmp-l-machines]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28core-concepts%29/machines.mdx
[cmp-o-ssh]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/ssh.mdx
[cmp-v-mobile]: docs/manual/en/mobile.md
[cmp-o-mobile]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/mobile.mdx
[cmp-v-linked-files]: docs/manual/en/linked-files.md
[cmp-v-port-forwarding]: docs/manual/en/port-forwarding.md
[cmp-l-preview]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28workspace-tools%29/preview.mdx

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
