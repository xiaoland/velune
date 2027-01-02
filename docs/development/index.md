# 开发与验证

[文档首页](../index.md) · [准备开发环境](../deployment/development.md) · [提交变更](../../CONTRIBUTING.md)

## 验证改动

| 要验证什么 | 入口 |
| --- | --- |
| 文档、源码规模和翻译 | [按改动选择检查](validation.md) |
| Rust 全量或单个用例 | [准备本机或远端依赖](cohub-sdk.md#准备测试依赖) · [测试命令](validation.md#rust-验证) · [依赖治理](validation.md#依赖治理) |
| 发送、排队、分叉与恢复 | [跨运行时执行契约](validation.md#执行边界) · [Pi 回环测试](validation.md#pi-回环测试) |
| 原生界面 | [三端场景与复现步骤](native-clients.md) · [界面状态](validation.md#界面状态) · [图标对齐](validation.md#图标对齐) |
| 移动端实机操作 | [移动端安装与选设备](../deployment/development.md#移动端安装与设备选择) · [iPad 与 iPhone 真机验收](validation.md#ipad-与-iphone-真机验收) |

## 按平台查接口

每页按设计问题列出调用点和回归检查。

- [Mac](mac-interfaces.md) · [控件与焦点](mac-interfaces.md#控件布局与焦点) · [会话恢复](mac-interfaces.md#会话身份与恢复) · [提交与回执](mac-interfaces.md#提交回执与历史编辑)
- [iPad](ipad-interfaces.md) · [消息操作](native-clients.md#检查-ipad-消息操作) · [会话列表与标签栏](native-clients.md#检查-ipad-会话列表和标签栏)
- [Android](android-interfaces.md) · [草稿与回执](android-interfaces.md#草稿发送与回执) · [调试画廊](native-clients.md#检查-android-列表和发送)
- [Rust](rust-interfaces.md) · [执行归属和分叉](rust-interfaces.md#执行归属和分叉) · [会话目录与摘要](rust-interfaces.md#会话目录和摘要的边界) · [资源隔离](rust-interfaces.md#执行期资源隔离)

## 集成与维护

- [接入 MCP 客户端扩展](mcp.md) · [更新内置 Cohub SDK](cohub-sdk.md#更新内置-cohub-sdk) · [Cage 客机连接](cage.md)
- [构建缓存对照记录](build-cache.md) · [Devin 订阅直连调研（暂缓）](devin-inference.md)
