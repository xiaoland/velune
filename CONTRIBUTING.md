# 参与贡献

## 分支与评审

从 `develop` 开始。审查后的源码快照可通过 PR 进入 `main`，不要求每次同步都发版。版本与安装包通过独立的发布流程管理。热修复从 `main` 提交 PR，发行后把变更回流 `develop`。一次 PR 聚焦一个用户或维护问题，说明改动、证据覆盖范围与待决定事项。

涉及真实账户或历史时遵守[数据与凭据约定](docs/development/validation.md#数据与凭据)。

个人任务通过 SVC 的项目本地设置管理。先用 `svc local show --json` 查看绑定，再用 `svc local add --json` 从标准输入追加声明。配套脚本放在返回的配置目录中，任务参数用 `@local/` 引用。关联工作树共用配置，任务默认在所选工作树运行。用 `svc run --list --json` 查看任务，自动化使用列表中的 `local:` 全名。

项目规则应当适用于其他贡献者与电脑。个人路径、设备、主机和授权写入被忽略的 `.svc.env.local` 或 `AGENTS.local.md`。根目录的 `tasks/`、`.work/` 和 `tmp/` 仅供本地使用。需要共享的结论写入对应文档，可复用的回归检查放入测试目录。

提交前可运行 `python3 -B scripts/check-personal-config.py`。该检查在 PR 中自动运行，扫描当前工作树，不能替代对暂存差异的审阅。

## 更新文档

按读者的问题选择目录。一个主题可以有多个入口，同一条规则只在一处维护。

| 读者想知道 | 放在哪里 |
| --- | --- |
| 怎样使用功能、填写配置或解决操作问题 | [用户手册](docs/manual/index.md) |
| 产品在什么条件下应当怎样做，权限和限制是什么 | [产品需求](docs/prd/index.md) |
| 怎样构建、部署、诊断运行实例或恢复数据 | [部署与维护](docs/deployment/index.md) |
| 怎样安排布局、交互和视觉层级 | [界面设计](DESIGN.md)与[评审方法](docs/design/interface-review.md) |
| 从哪段代码读起，如何复现和验证 | [开发与验证](docs/development/index.md) |

例如，怎样试算模型路由见[操作示例](docs/manual/model-routing.md#用-worker-分配日常任务)，试算会不会推进轮询见[选择依据](docs/prd/models-and-usage.md#选择依据)。新增页面时更新对应目录，暂存后运行 `python3 -B scripts/check-doc-links.py` 检查相对链接和标题锚点。

## 客户端翻译

macOS、iOS、Android 和 Windows 共用 [英文](app/i18n/Velune-en.json) 和 [繁体中文（台湾）](app/i18n/Velune-zh-Hant-TW.json) 词表。[界面语言](docs/prd/interaction.md#界面语言)选项使用各语言的自称。简体中文原文既是查找键，也是缺少译文时的回退文本。

在界面上用 `L10n.text("添加设备")`，C# 用 `L10n.Text("添加设备")`，WinUI XAML 用 `{local:Translate Source='添加设备'}`。翻译完整句子。单个动态值用 `L10n.text("启用 {value}", name)`，多个用 `L10n.text("{0}（{1}）", title, count)`。译文可以调换参数顺序，参数里的花括号按原文显示。

用户内容、设备和模型名称、协议值、持久化标识及搜索别名保持原样。不要用译文判断操作状态。

核心传来的内置诊断只在显示时调用 `L10n.diagnostic`，C# 用 `L10n.Diagnostic`。固定消息按原文查找，含参数的消息在词表中使用 `@diagnostic:无法读取图片 {0}：{1}` 这样的完整模板。未匹配的消息和参数保留原文。

修改文案时同步更新两份词表，运行 `python3 -B scripts/check-client-i18n.py` 检查客户端源码、两份词表的键、空译文和占位符。Mac 的 `appkit-bootstrap` 验收会在隔离实例中切换语言，重新启动并验证菜单与恢复跟随系统的行为。

## 公开问题

报告用户场景、影响和复现条件。偶发问题也可记录已观察到的事实与缺失证据。建议先说明需求和现有做法。关闭问题前，说明处置结果或仍可用的追踪入口。发布版回归注明影响范围和可核实的修复版本。

[提交公开问题](https://github.com/xiaoland/velune/issues) · [私下通报漏洞](SECURITY.md)
