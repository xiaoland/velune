# 用 [Xuanwo/xurl](https://github.com/Xuanwo/xurl/tree/24eedb2ff2b141b025efa1a1658fd7f3e88cdd01) 访问原生会话

先用 `velune_find` 查询 `kind: "runtimes"`，逐实例定位。只在同机且有 `xurl` 时调用返回的绝对路径，逐项引用 `xurl.environment`，仅传给本次进程。不要沿用调用者的配置、跨机器复用路径或修改全局环境。远端、独立 Pi sessionDir 或缺少 CLI 时用 Velune MCP。不要自动安装或读取凭据。

下例的 `xurl` 代表该路径。查询得到的地址可继续读取，`-I` 查看元数据和子会话。跨代理搜索限于当前环境的配置根。

```sh
xurl 'agents://codex?q=refactor&limit=5'
xurl 'agents://codex/019c871c-b1f9-7f60-9c4f-87ed09f13592'
xurl -I 'agents://codex/019c871c-b1f9-7f60-9c4f-87ed09f13592'
xurl 'agents://.?q=refactor&providers=codex,claude'
```

给用户可点击的会话链接，例如 `[查看会话](agents://codex/019c871c-b1f9-7f60-9c4f-87ed09f13592)`。续接 Velune 会话时，用 `velune_read` 解析原生地址，唯一匹配后将规范引用交给 `velune_submit` 的 `target.conversation_ref`。

仅在用户明确要求独立原生执行、目标空闲且原生认证可用时使用 `xurl 'agents://codex/<id>' -d '消息'`。向集合写入会新建会话。独立 CLI 使用原生认证，不沿用 Velune 的路由、审批、取消或协作来源。不直接续接原生子代理。超时或结果未知时先重读核对，禁止自动重发。
