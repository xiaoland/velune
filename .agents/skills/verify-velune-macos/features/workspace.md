# 工作区冷开与恢复

## 用户入口

启动 Velune 后从会话列表打开既有会话。在工作区新建和关闭会话标签，重启后查看恢复的窗口、分组及标签。

## 用原生检查复验

工作区持久化和独立进程重开共用一份隔离状态。导航命令、开关标签和 AppKit 响应链使用单独目录。

```sh
python3 scripts/check-macos-composer.py experience --app "$app" --output "$out/workspace"
python3 scripts/check-macos-composer.py navigation --app "$app" --output "$out/navigation"
```

工作区检查读取 `workspace/native.log` 的 `PASS actual window lifecycle` 和 `workspace/reopen.log` 的 `PASS new process`。导航检查读取 `navigation/native.log` 的 `PASS cold open` 和 `PASS window shell`。分别核对两条命令的回执。

这些是后台程序化检查。判断系统键盘、菜单或可见窗口生命周期时，按 [Mac Agent 指引](../../../../app/mac/AGENTS.md) 选择对应证据。
