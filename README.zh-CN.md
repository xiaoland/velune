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

电脑负责运行 Agent 并保存原生会话历史。请单独安装需要的 Agent，使用自己的账户或 API 提供商。公开 Alpha 提供 **macOS 和 Android** 安装包。[查看各平台的获取方式](#平台)

![Velune macOS 分屏会话与共享输入区](assets/screenshots/macos-split-workspace.png)

*Velune 的 macOS 工作区，使用合成会话和模型信息。*

<details>
<summary>单会话界面</summary>

![Velune 单会话工作区](assets/screenshots/macos-workspace.png)

</details>

## 在 Velune 里可以做什么

- **集中管理会话。** 查看不同运行时的消息、工作过程与状态，按项目或运行时整理，在 Tab、分屏和独立窗口间工作。
- **携带上下文接续。** 把支持的上下文交给另一运行时，在新原生会话中继续。原生工具操作与审批留在原会话，无法可靠迁移的内容会明确报错。
- **选择模型连接。** 沿用 Harness 的原生提供商，或配置 Velune 管理的提供商、模型与路由。不同订阅的额度仍分别管理。
- **让 Agent 协作。** 跟进原生子 Agent 的工作，也让独立会话通过 Velune 的协作工具相互联系。
- **按来源管理资源。** 整理指令、技能、MCP 服务与子 Agent 定义，按各运行时的能力管理和同步。
- **从手机控制工作区。** 从手机控制桌面上的会话，桌面继续持有运行任务和原生历史。

参阅[安装指南](https://velune.run/zh/get-started/)、[移动设备配对](https://velune.run/zh/mobile/)或[用户手册](docs/manual/index.md)。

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

开发默认使用 `develop`，`main` 通过 PR 接收发布相关变更。构建入口与各平台工具链见[开发说明](docs/deployment/development.md)和[贡献指南](CONTRIBUTING.md)。

报告问题时，提供应用版本、平台、相关运行时版本和尽可能小的复现。偶发问题也欢迎反馈。不公开原始会话、凭据或未经脱敏的诊断。安全漏洞通过[私下报告](https://github.com/xiaoland/velune/security/advisories/new)提交。

## 文档

- [用户手册](docs/manual/index.md)
- [开发说明](docs/deployment/development.md)
- [产品需求规范](docs/prd/index.md)
- [开发与验证](docs/development/index.md)
- [完整文档索引](docs/index.md)

## 许可

Velune 采用 AGPL-3.0-only。桌面端包含基于 New API 的 RelayKit，随包组件保留各自的许可证与声明。每次二进制发布同时提供对应源码和构建材料。[项目许可证](LICENSE) · [RelayKit 声明](app/mac/Licenses/RelayKit/NOTICE.md)
