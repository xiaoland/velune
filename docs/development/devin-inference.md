# Devin 订阅直连调研

2026-12-30 · 暂缓。现有[订阅提供商](../manual/devin-provider.md)继续通过 Devin CLI 推理。将来如果接入直连，新增独立提供商，允许两条通道分别配置、验证和停用。此处没有启用直连接口，也没有用真实账号验证直连。

## 三条路径

| 场景 | 谁拥有工作区和工具 | 实现入口 |
| --- | --- | --- |
| Devin 作为代理 | Devin 在指定工作区运行。ACP 会话处理模型、权限和插话。acpsub 的适配经验适用于这一层。 | [代理选择](../../packages/agent-runtime/src/acp_adapter.rs)、[Devin 协商](../../packages/agent-runtime/src/devin.rs) |
| Devin 作为现有订阅提供商 | 发起请求的代理执行工具。Velune 在临时目录启动 Devin，限制内置工具，经 MCP 转交调用方函数。 | [启动配置与工具归属说明](../../packages/application/src/devin_cli.rs)、[ACP 订阅适配器](../../packages/ai-provider/src/acp_cli/mod.rs) |
| 未来的直连提供商 | 发起请求的代理仍执行工具。直连适配器负责推理协议、工具声明、调用及结果映射。可以省去临时 CLI 会话和 MCP 转接。 | [请求准备与返回值](../../packages/ai-provider/src/translation/mod.rs)、[网关调度](../../packages/gateway/src/runtime/attempts.rs) |

提供商适配器在协议转换前判断请求，返回可执行的请求、降级记录或拒绝原因。现有 ACP 和 Claude Code 订阅共用[调用方工具规则](../../packages/ai-provider/src/cli_tools/incoming.rs)。新提供商自行决定支持哪些工具。网关保留原始请求，按路由策略选择下一成员，记录诊断，避免重复投递。回归见[同协议下不同适配器的行为](../../packages/ai-provider/tests/request_preparation.rs)和[跨成员回退](../../packages/gateway/tests/dispatch/codex_subscription.rs)。

## Magpie 参考实现

- [主仓库的迁移说明](https://github.com/yetone/magpie/blob/3c6f0fc239ba54f9781af7a1476802aabe4d2623/internal/provider/devin.go#L3-L12)指向独立的 [Devin 插件](https://github.com/magpie-community/plugins/tree/5ecd00641d54a20567df5581b16bea2c19ef336f/packages/devin)。排查推理请求应从插件开始。
- [插件的请求说明](https://github.com/magpie-community/plugins/blob/5ecd00641d54a20567df5581b16bea2c19ef336f/packages/devin/README.md#requests)记录了 Windsurf 后端的 `GetChatMessage`。它使用 Connect RPC 和 Protobuf，处理模型变体、工具定义、调用 ID、图片、流式增量和用量。接入时需重新核对认证方式、允许用途及计费归属。
- [Magpie 的搜索执行逻辑](https://github.com/yetone/magpie/blob/3c6f0fc239ba54f9781af7a1476802aabe4d2623/internal/gateway/search.go#L28-L36)可以借助其他模型或搜索服务。直连推理本身不能证明提供商会执行托管搜索。
- [插件问题 #2670](https://github.com/magpie-community/plugins/issues/2670)报告模型目录请求 `GetCliModelConfigs` 返回 400。模型发现、推理和额度是三个独立的验证点。Velune 已用 [GetUserStatus](../../packages/application/src/devin_quota.rs) 查询额度，这无法验证推理权限。

## 账户风险与证据边界

[Devin 公开 API 文档](https://docs.devin.ai/api-reference/overview)中未查到面向订阅的通用 `GetChatMessage` 推理契约。重新评估时优先核对公开接口、订阅权益、[平台条款第 2.3、2.4 节](https://cognition.com/legal/platform-terms-of-service)和[可接受使用政策](https://cognition.com/legal/acceptable-use-policy)。当前条款涉及逆向工程限制和暂停服务的条件。

[社区讨论](https://linux.do/t/topic/3138320)第 12 楼自述使用 Magpie 后被封，第 15、18 楼则称未使用反代也受限。楼主转述的客服回复只提到账户级自动防护。[另一篇标题带有“警告”的帖子](https://linux.do/t/topic/2904333)实际在询问风险。没有足够材料把封号归因于特定客户端、估计概率或确认针对 Magpie 的官方滥用警告。

## 重启调研时先验证什么

1. 重新确认接口支持范围。区分现有订阅登录和服务用户密钥，验证模型目录、推理账单及日周额度分别归属哪个账户。
2. 用隔离请求对照模型 ID 和推理强度、取消、流式终止、用量缺失、限额及鉴权失败。保留上游错误码和可诊断原因，日志不记录凭据或完整会话。
3. 跑通真实调用方的多轮工具链。覆盖同名本地函数与托管搜索、强制搜索、跨成员保留原请求和工具结果续接。确认只有明确未提交的请求才会因启动失败而切换成员。
