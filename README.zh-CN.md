<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/velune-large-dark.svg">
    <img src="assets/brand/velune-large-graphite.svg" width="112" alt="Velune 标志">
  </picture>
</p>

<h1 align="center">Velune</h1>

<p align="center"><strong>在同一个原生工作区使用 Codex、Claude Code、Pi 和 ACP Agent。</strong></p>

<p align="center"><a href="README.md">English</a> · 简体中文</p>

<p align="center">
  <a href="https://velune.run/zh/">官网</a> ·
  <a href="https://velune.run/zh/get-started/">开始使用</a> ·
  <a href="https://velune.run/zh/mobile/">移动端配对</a> ·
  <a href="https://github.com/xiaoland/velune/releases">预览版下载</a> ·
  <a href="docs/index.md">文档</a> ·
  <a href="https://github.com/xiaoland/velune/discussions">讨论</a> ·
  <a href="https://github.com/xiaoland/velune/issues">问题反馈</a>
</p>

**Velune 是一款开源的编程 Agent 桌面工作区。** 用标签页或分屏同时跟进多个项目，找出等待你答复的会话。离开电脑后，可以用手机或 iPad 继续同一段对话。

电脑负责运行 Agent 并保存原生会话历史。请单独安装需要的 Agent，使用自己的账户或 API 提供商。公开 Alpha 提供 **macOS 和 Android** 安装包。

![Mac 上从单会话切换到分屏的 Velune 动图](assets/screenshots/workspace.apng)

*Mac 示例会话 · 静态原图 [单会话](assets/screenshots/macos-workspace.png) / [分屏](assets/screenshots/macos-split-workspace.png)*

## 在 Velune 里可以做什么

- **集中管理会话。** 查看不同运行时的消息、工作过程与状态，按项目或运行时整理，在 Tab、分屏和独立窗口间工作。
- **携带上下文接续。** 把支持的上下文交给另一运行时，在新原生会话中继续。原生工具操作与审批留在原会话，无法可靠迁移的内容会明确报错。
- **配置模型反向代理。** 可沿用代理原生连接，也可以让 Velune 在多个账号之间分配请求、预留额度并按需切换到后备模型。
- **分析耗时和费用。** 从项目用量追到单次请求，查看估算费用、缓存命中、首字延迟和每次重试。
- **让 Agent 协作。** 跟进原生子 Agent 的工作，也让独立会话通过 Velune 的协作工具相互联系。
- **管理资源库。** 整理指令、技能、MCP 服务与子 Agent 定义，按各运行时的能力管理和同步。
- **从手机控制工作区。** 从手机控制桌面上的会话，桌面继续持有运行任务和原生历史。

参阅[安装指南](https://velune.run/zh/get-started/)、[移动设备配对](https://velune.run/zh/mobile/)或[用户手册](https://velune.run/zh/guides/)。

## 和其他编程 Agent 工具怎么选

按 2027 年 1 月 2 日的公开文档和源码核对。点击表头或表内链接可查原文。**—** 表示未查到该操作的明确依据。具体能力取决于代理和平台。Velune 按本仓库源码列出，下载版请看[发行说明](https://github.com/xiaoland/velune/releases)。

### 资源库

| 操作 | [Velune][cmp-v-resource-library] | [T3 Code][cmp-t-tools] | [HAPI][cmp-h-agents] | [Lody][cmp-l-skills] | [Orca][cmp-o-cli-skills] |
| --- | --- | --- | --- | --- | --- |
| 复用指令 | 库内指令与路径规则 | [插入可编辑的技能正文][cmp-t-composer] | [CLI 斜杠命令][cmp-h-composer] | [限定范围的提示词快捷指令][cmp-l-prompt-shortcuts] | — |
| 使用与管理技能 | 创建、编辑、同步 | 按项目启停 | [用 `$` 选用][cmp-h-composer] | 只读浏览和调用 | 安装、删除、分享 |
| 复用代理定义 | 子代理定义 | — | — | [含模型和权限的角色][cmp-l-agent-roles] | — |
| 添加 MCP 服务 | 命令、URL 或 JSON | 从已有代理复制 | 读取 Codex 等原生配置 | [目录、命令或 HTTP][cmp-l-mcp] | [目录或粘贴配置][cmp-o-agents-mcp-servers] |
| 限定 MCP 生效范围 | 代理、项目、提供商、模型 | 环境或项目 | 如 Antigravity 项目配置 | [工作区到单轮][cmp-l-mcp] | [主机、代理、工作区][cmp-o-agents-mcp-servers] |
| 写入代理原生文件 | 仅复制或接管同步 | 保留原生 MCP 文件 | — | 技能只读 | 安装到代理目录 |
| 跨设备分发 | [副本跟随来源，可处理冲突][cmp-v-docs-prd-working-with-agents-md] | — | — | [共享 MCP 定义，密钥留在本机][cmp-l-mcp] | [技能分享链接、复制 MCP 配置][cmp-o-agents-mcp-servers] |
| 核对资源更新 | 对照 Git 上游与本地修改 | — | — | — | 逐目录预览内置技能更新 |
| 发送前检查资源 | 命中规则与代理能力限制 | — | — | [各机器的 MCP 就绪状态][cmp-l-mcp] | [首条消息前查看 MCP 列表][cmp-o-agents-native-chat] |

### 用量、上下文与性能分析

| 操作 | [Velune][cmp-v-docs-prd-models-and-usage-md] | [T3 Code][cmp-t-usage] | [HAPI][cmp-h-usage-and-quotas] | [Lody][cmp-l-usage-and-quota] | [Orca][cmp-o-agents-usage-tracking] |
| --- | --- | --- | --- | --- | --- |
| 拆分 Token 用量 | 设备、项目、会话、轮次、模型 | [提供商、模型][cmp-t-apps-web-src-components-usage-usagepage-tsx] | 代理、模型，限 Hub 所有者 | 模型、成员 | [Codex 按模型、项目][cmp-o-src-renderer-src-components-stats-codexusagedetails-tsx] |
| 核对费用 | [请求估价与官方费用报告][cmp-v-app-mac-analytics-usage-providerreportscontroller-swift] | 自定价格与模型别名 | 用量面板不显示费用 | 已知价格部分的小计 | 本地价目表估算 |
| 查缓存利用率 | [逐请求看缓存读占比][cmp-v-app-mac-analytics-evidence-requestdetailcontroller-swift] | [命中率、读写量][cmp-t-apps-web-src-components-usage-usagebreakdown-ts] | 命中率、读写量 | — | [Claude 缓存复用率][cmp-o-src-renderer-src-components-stats-claudeusagedetails-tsx] |
| 监控额度窗口 | 各账号、各窗口 | 跨主机合并同一账号 | 按机器和账号 | 倒计时和小组件 | 倒计时和点数余额 |
| 分析上下文占用 | [固定输入、增量、提示词分类大小][cmp-v-app-mac-analytics-context-harnessmetrics-swift] | [窗口用量][cmp-t-packages-client-runtime-src-state-contextwindow-ts] | [已用、剩余、缓存][cmp-h-composer] | 上下文占用表盘 | [代理上报时可按类别查看][cmp-o-agents-supported] |
| 查看上下文压缩 | 区分上报和推断事件 | [手动 `/compact`][cmp-t-composer] | [Codex 实时状态][cmp-h-codex-shared-sessions] | 会话内进度与完成状态 | [手动 `/compact`][cmp-o-agents-native-chat] |
| 对比执行耗时 | [按代理、模型或推理强度看 P50/P95][cmp-v-app-mac-analytics-quality-executioncomparisoncontroller-swift] | — | 会话工时扣除审批与提问等待 | — | — |
| 看请求延迟 | [首输出和总耗时][cmp-v-app-mac-analytics-evidence-requestdetailcontroller-swift] | — | — | — | — |
| 对比输出速度 | [含等待与纯生成的 Token/s][cmp-v-app-mac-analytics-quality-outputratecontroller-swift] | — | — | — | — |
| 追查重试 | [每次尝试和最终结果][cmp-v-app-mac-analytics-evidence-requestdetailcontroller-swift] | — | — | — | — |
| 分享用量数据 | [筛选后的 JSON 明细][cmp-v-app-mac-analytics-evidence-exportcontroller-swift] | CLI 用量 JSON | 轮次和等待时间 JSON | 用量卡片 | [用量卡片][cmp-o-src-renderer-src-components-stats-shareusagecard-tsx] |

### 模型反向代理与路由

| 操作 | [Velune][cmp-v-model-routing] | [T3 Code][cmp-t-providers-codex] | [HAPI][cmp-h-usage-and-quotas] | [Lody][cmp-l-ai-providers] | [Orca][cmp-o-agents-codex-hot-swap] |
| --- | --- | --- | --- | --- | --- |
| 选择推理账号 | 按模型选提供商 | 切换兼容的 Codex 实例 | 沿用机器上的 CLI 登录 | 隔离账号配置 | 切换 Codex 或 Claude |
| 额度耗尽后怎么办 | 跳过耗尽的路由成员 | [使用可用的重置次数][cmp-t-usage] | 查看重置时间 | [预约 Claude 重置后续跑][cmp-l-scheduled-tasks] | 符合条件时自动换号 |
| 通过代理连接模型 | [内置模型网关][cmp-v-packages-gateway-src-runtime-ingress-rs] | [外接 CLIProxyAPI][cmp-t-providers-claude] | — | MiniMax CLI 兼容代理 | — |
| 为代理提供推理接口 | [Chat Completions, Responses, Messages, Gemini][cmp-v-packages-gateway-src-runtime-ingress-rs] | — | — | — | — |
| 跨协议转发 | [按上游模型转换][cmp-v-packages-gateway-tests-dispatch-translation-rs] | — | — | — | — |
| 跨代理使用 CLI 订阅 | [如用 Devin 提供推理][cmp-v-devin-provider] | — | — | — | — |

**Velune 如何选择上游**

在[模型路由](docs/manual/model-routing.md)里，可以把多个模型放在同一个名字下。例如，让两个账号分摊请求，第三个只在需要时接手。保存前可以试算下一次会选谁。

| 路由决策 | 可以设置或检查什么 |
| --- | --- |
| 分摊请求 | 按顺序、轮询或权重分配。账号可嵌套分组，每组单独设置份额。 |
| 优先选哪个模型 | 按价格、实测速率与首字延迟、负载、免费资格或距额度重置的时间排序。 |
| 同一会话沿用模型 | 每层路由可分别设置会话保持。 |
| 预留额度 | 设每日上限、按额度周期均匀使用，或保留最低美元余额。 |
| 故障时切换 | 可指定仅作后备的成员。无法确认请求是否已提交时，网关停止自动重试，避免重复执行。 |
| 试算草稿 | 看候选顺序和跳过原因，不向模型发请求，也不推进轮询。 |

### 会话与协作

| 操作 | [Velune][cmp-v-conversations] | [T3 Code][cmp-t-composer] | [HAPI][cmp-h-composer] | [Lody][cmp-l-session] | [Orca][cmp-o-agents-native-chat] |
| --- | --- | --- | --- | --- | --- |
| 修改队列 | 编辑、排序、撤回 | 编辑、移除 | 编辑、取消 | [编辑、排序、删除][cmp-l-mobile] | 拖动排序、编辑、删除 |
| 向当前轮追加指令 | 沿用本轮设置插入 | 立即发送 | 远程控制期间 | [从队列插入][cmp-l-mobile] | 将排队消息插入本轮 |
| 临时追问 | [临时侧聊，跨端接续][cmp-v-docs-prd-conversations-md] | [可带回主对话][cmp-t-thread-sidebar] | — | 同目录侧聊 | 并排打开分叉 |
| 从历史分叉 | [从已结束的轮次][cmp-v-docs-prd-conversations-md] | 最近完成的回复 | [部分代理可指定消息][cmp-h-conversation-history] | Claude、Codex 可选早期回复 | 任一已结束轮次 |
| 换代理接续 | 支持的上下文转入新原生会话 | 选取历史，文件需重附 | [跨代理建分支][cmp-h-conversation-history] | 原线程内有限回放 | [从终端生成交接提示][cmp-o-agents-codex] |
| 派发子任务 | [MCP 派工与跟踪][cmp-v-local-mcp] | [关联机器或工作树][cmp-t-subagents] | [查找、联系、启动同伴会话][cmp-h-peer-sessions] | [按角色派工][cmp-l-agent-roles] | [受监督的任务与决策点][cmp-o-cli-orchestration] |
| 定时执行 | [按时区预览，离线跳过][cmp-v-docs-prd-collaboration-and-schedules-md] | [单次、周期、Webhook][cmp-t-project-settings] | 定时消息 | [周期或单次][cmp-l-scheduled-tasks] | [Cron 或 RRULE、运行前检查][cmp-o-cli-automations] |

### 执行环境与远程控制

| 操作 | [Velune][cmp-v-environments] | [T3 Code][cmp-t-remote-access] | [HAPI][cmp-h-how-it-works] | [Lody][cmp-l-machines] | [Orca][cmp-o-ssh] |
| --- | --- | --- | --- | --- | --- |
| 连接执行主机 | 节点或 SSH，按环境归组 | 服务器或托管 SSH | Runner 与 Hub | 机器上的守护进程 | 通过 SSH 管理服务器 |
| 隔离并行修改 | [指定已有工作树路径][cmp-v-local-mcp] | [派工时新建工作树][cmp-t-subagents] | [启动时选工作树模式][cmp-h-peer-sessions] | [分叉到工作树][cmp-l-session] | 远端工作树 |
| 用手机接手 | [与桌面配对][cmp-v-mobile] | 应用或浏览器 | PWA 或原生应用 | [移动应用][cmp-l-mobile] | [配对桌面或服务器][cmp-o-mobile] |
| 远程看文件 | [按链接定位行范围][cmp-v-linked-files] | [文件与差异面板][cmp-t-thread-sidebar] | 文件浏览与 Git 差异 | [文件树与差异评论][cmp-l-mobile] | [编辑文件、审阅差异][cmp-o-mobile] |
| 预览本地网站 | [转发端口到手机][cmp-v-port-forwarding] | 在本设备打开 localhost | — | [Quick Tunnel][cmp-l-preview] | SSH 端口转发 |

[cmp-v-resource-library]: docs/manual/resource-library.md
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
[cmp-v-model-routing]: docs/manual/model-routing.md
[cmp-t-providers-codex]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/providers-codex.md
[cmp-l-ai-providers]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28reference%29/%28agents-and-extensions%29/ai-providers.mdx
[cmp-o-agents-codex-hot-swap]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/agents/codex-hot-swap.mdx
[cmp-l-scheduled-tasks]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28guides%29/scheduled-tasks.mdx
[cmp-v-packages-gateway-src-runtime-ingress-rs]: packages/gateway/src/runtime/ingress.rs
[cmp-t-providers-claude]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/providers-claude.md
[cmp-v-packages-gateway-tests-dispatch-translation-rs]: packages/gateway/tests/dispatch/translation.rs
[cmp-v-devin-provider]: docs/manual/devin-provider.md
[cmp-v-conversations]: docs/manual/conversations.md
[cmp-l-session]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28core-concepts%29/session.mdx
[cmp-l-mobile]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28guides%29/mobile.mdx
[cmp-v-docs-prd-conversations-md]: docs/prd/conversations.md
[cmp-t-thread-sidebar]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/thread-sidebar.md
[cmp-h-conversation-history]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/conversation-history.md
[cmp-o-agents-codex]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/agents/codex.mdx
[cmp-v-local-mcp]: docs/manual/local-mcp.md
[cmp-t-subagents]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/subagents.md
[cmp-h-peer-sessions]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/peer-sessions.md
[cmp-o-cli-orchestration]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/cli/orchestration.mdx
[cmp-v-docs-prd-collaboration-and-schedules-md]: docs/prd/collaboration-and-schedules.md
[cmp-t-project-settings]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/project-settings.md
[cmp-o-cli-automations]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/cli/automations.mdx
[cmp-v-environments]: docs/manual/environments.md
[cmp-t-remote-access]: https://github.com/pingdotgg/t3code/blob/7b2cb0d5180f1561d199142cdef55ce383b77f72/docs/user/remote-access.md
[cmp-h-how-it-works]: https://github.com/tiann/hapi/blob/571fb9e9e41c4179008dedfc897e2b8512e61510/docs/guide/how-it-works.md
[cmp-l-machines]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28core-concepts%29/machines.mdx
[cmp-o-ssh]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/ssh.mdx
[cmp-v-mobile]: docs/manual/mobile.md
[cmp-o-mobile]: https://github.com/stablyai/orca/blob/529de5e1ee87f1b0662984da4c7190d7560ca628/docs/site/content/docs/mobile.mdx
[cmp-v-linked-files]: docs/manual/linked-files.md
[cmp-v-port-forwarding]: docs/manual/port-forwarding.md
[cmp-l-preview]: https://github.com/LodyAI/Lody/blob/243235fe58fb3d9f8f96dd21d3b138d1a7c4be21/site-docs/content/docs/en/%28workspace-tools%29/preview.mdx

## 平台

| 平台 | 角色 | 获取方式 |
| --- | --- | --- |
| macOS | 桌面完整端，本机执行与远程控制 | [发布资产](https://github.com/xiaoland/velune/releases)／源码构建 |
| Windows | 桌面完整端，本机执行与远程控制 | 源码构建 |
| Android | 远程控制端 | [发布的签名 APK](https://github.com/xiaoland/velune/releases)／源码构建 |
| iPad | 远程控制端 | 从 Mac 应用使用自己的签名安装 |
| iPhone | 远程控制端 | 源码构建 |

公开预览版提供 macOS 15+（Apple Silicon／Intel）和 Android 9+ arm64 安装包。macOS 包采用 ad-hoc 签名且尚未公证。Windows 安装器待依赖许可问题解决后发布。可下载资产见[发布页](https://github.com/xiaoland/velune/releases)，平台获取方式与安装说明见[用户指南](https://velune.run/zh/get-started/)。

## 开始使用公开预览版

### 桌面端

1. 从 [Releases](https://github.com/xiaoland/velune/releases) 获取已发布的对应平台构建。尚无适用资产时，按[开发说明](docs/deployment/development.md)从源码构建。
2. 安装 Codex、Claude Code、Pi 或支持 Agent Client Protocol（ACP）的 Agent。在 Velune 的“设置 → Agent 运行时”中导入。
3. 打开已有会话或新建会话，选择原生模型连接，或配置自己的提供商。

首次配置见[添加运行时](https://velune.run/zh/get-started/)。

### 手机与 iPad

保持电脑上的 Velune 运行。在“设置 → 设备”中生成邀请，用移动端扫码。核对两端的核对码，一致后在电脑上批准连接。具体操作见[移动端配对与连接设置](https://velune.run/zh/mobile/)。

iPad 可以在 Mac 应用的“设置 → 设备 → 安装到 iPad…”中，使用自己的 Apple 签名团队一键构建、签名和安装。首次准备 Xcode、Rust 工具链及对应版本的 Velune 源码，选择签名团队和已连接的 iPad，并在 iPad 上信任此 Mac、开启开发者模式。详见 [iPad 安装步骤](https://velune.run/zh/mobile/)。

## 构建与贡献

开发默认使用 `develop`，经评审的源码快照通过 PR 进入 `main`，版本发布另行处理。构建入口与各平台工具链见[开发说明](docs/deployment/development.md)和[贡献指南](CONTRIBUTING.md)。

报告问题时，提供应用版本、平台、相关运行时版本和尽可能小的复现。偶发问题也欢迎反馈。不公开原始会话、凭据或未经脱敏的诊断。安全漏洞通过[私下报告](https://github.com/xiaoland/velune/security/advisories/new)提交。

## 文档

- [用户手册](docs/manual/index.md)
- [开发说明](docs/deployment/development.md)
- [产品需求规范](docs/prd/index.md)
- [开发与验证](docs/development/index.md)
- [完整文档索引](docs/index.md)

## 许可

Velune 采用 AGPL-3.0-only。桌面端包含基于 New API 的 RelayKit，随包组件保留各自的许可证与声明。每次二进制发布同时提供对应源码和构建材料。[项目许可证](LICENSE) · [RelayKit 声明](app/mac/Licenses/RelayKit/NOTICE.md)
