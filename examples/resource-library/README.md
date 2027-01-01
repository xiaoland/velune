# Velune 资源库样例

这是一个可以独立放入 Git 仓库的样例。将本目录下的 `velune/` 放在仓库顶层并提交。在 Mac 的「资源库 → 来源 → Git 仓库…」里选择该仓库根目录。

试着先收录 `review-policy`，在「启用范围」点目标代理旁的「设置…」，选择「按条件启用」，填入项目路径并应用。再打开右上角的「… → 会话资源… → 启动预览」，选中该路径、切换项目，对照命中的条件。

[`check-tool`](velune/v1/hooks/check-tool.json) 演示如何在调用工具前执行命令。`echo {}` 只返回空对象，没有拦截或检查作用。收录后默认停用，启用前请核对目标代理的工具名和命令。

[`rust-tests`](velune/v1/rules/rust-tests.json) 仅匹配 Rust 文件。[`concise`](velune/v1/output-styles/concise.md) 是保留编程指令的 Claude 输出风格。[`example`](velune/v1/policies/example.rules) 演示如何禁止示例命令。更换来源或更新命令审批规则时请重新审阅。

`docs` 是用于查看字段的占位 MCP，地址不可用。使用前需要换成自己信任的服务地址。不要把令牌或其他凭据提交到仓库。
