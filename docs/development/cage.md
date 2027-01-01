# Cage 客机连接

Cage 0.2.6 的 `run --workdir /` 也会检查基础共享。共享断开时，客机磁盘与独立挂载的项目仍能通过 Cage 管理的 SSH 连接访问。Velune 先读 `cage agent call status` 的运行状态和环境标识目录，再从 `cage info <环境标识目录>` 取得 `vm_running`、`ssh_host` 和 `ssh_config`。它用 Cage 生成的 SSH 配置连接客机，并在访问路径位于下载共享时检查挂载。入口随 Cage 重启重新发现。

此方式依赖 Cage 0.2.6 的状态字段及 Lima `info` 输出。旧版和容器后端可继续走原来的命令入口。Cage Agent 的能力表没有客机命令或 SSH 入口发现。`server-entry --json` 签发远程工作台的一次性票据，供已认证的 SSH 主机连接使用。Velune 只在 Cage 报告客机已运行且宿主存储可用时调用 `info`。Cage 的 `info` 底层会检查存储迁移日志，遇到尚未进入状态快照的迁移日志时仍可能尝试恢复。[Cage 0.2.6 的状态实现](https://github.com/Lee-xeo/Claude-Cage/blob/v0.2.6/internal/workbench/server.go) · [命令入口](https://github.com/Lee-xeo/Claude-Cage/blob/v0.2.6/cmd/cage/main.go) · [工作台票据](https://github.com/Lee-xeo/Claude-Cage/blob/v0.2.6/internal/workbench/remote_entry.go) · [客机 SSH 信息](https://github.com/Lee-xeo/Claude-Cage/blob/v0.2.6/internal/cli/info.go)

## 上游接口需求

希望 Cage 提供版本化的只读客机连接发现接口，或支持 `run` 仅连接已运行客机的模式。接口应返回当前 profile 的连接状态、结构化的挂载状态与错误码，支持管道双向传输，并允许从客机磁盘以及仍挂载的项目读取文件。探测应保证零生命周期和迁移操作。需要重启恢复共享时，请提供可单独确认的恢复操作，并明确告知会中断现有会话。
