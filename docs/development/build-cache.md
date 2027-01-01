# 构建缓存对照记录

当前构建入口与回收命令见[构建产物与缓存](../deployment/development.md#构建产物与缓存)。以下为 2026-12-19 的选型依据，耗时仅代表当时的源码、工具链和机器。

## Xcode 27

保留 Clang 缓存和应用的 Swift 增量编译。启用 Swift 依赖缓存可以缩短切换工作树后的整包构建，但单文件改动未见同等收益。

[同机对照](https://github.com/xiaoland/velune/actions/runs/50472551933)使用 Xcode 27.1（27A9275）和 `cfd94d7e0` 的 arm64 iOS 模拟器 Debug 包。先预热两棵工作树的原生依赖，再为每组使用独立的编译缓存和全新的 DerivedData。每组各测一次，时间单位为秒。

| 缓存范围 | 第二棵工作树 | 其中脚本阶段 | 命中 / 可缓存任务 | 改动应用的单个 Swift 文件 |
| --- | ---: | ---: | ---: | ---: |
| Clang 和 Swift 依赖 | 117.66 | 4.98 | 758 / 758 | 42.43 |
| 仅 Clang | 186.73 | 6.28 | 379 / 379 | 36.01 |

两组改动后都只有一个 SwiftCompile 任务，且已确认改动进入产物。Swift 依赖组换工作树快约 37%，单文件改动多用 6.42 秒。[跨运行器对照](https://github.com/xiaoland/velune/actions/runs/50464570710)的脚本阶段耗时差异大，不能单凭缓存命中数推断整包耗时。复测时用[手动工作流](../../.github/workflows/xcode-cache-probe.yml)区分命中数、可缓存任务与实际改动的产物。

## macOS 上的 Go 桥接

[RelayKit 桥接构建](../../packages/ai-provider/build.rs)为 macOS 目标的 Go 子进程设置 `ZERO_AR_DATE=1`，避免静态库的符号表时间戳和 Go 构建标识随构建时间变化。本机跨秒重建相同源码时，两份静态库逐字节相同。这项设置独立于 Rust 构建工具。

## Subrosa 隔离试验

暂不采用 [Subrosa](https://github.com/rebasedinc/subrosa)。在 Rust 1.99.0、Subrosa 0.3.0 和两个并发作业下，对照两棵工作树的独立 Cargo 产物。相较 Cargo 与 mbx，换工作树后 `velune-agent-runtime` 检查从 6.70 秒降至 2.14 秒，`velune-application` 从 15.42 秒增至 18.46 秒（`d57c4f37b`，各一次）。

本机 Go 1.26.2 下，Subrosa 未能追踪桥接构建的全部输入，每次都重跑桥接。固定归档时间戳后，下游 Rust 包可复用。在 `070f002c8` 上修改 Go 返回值会触发 Rust 断言失败，恢复后通过。复测时区分实际执行的用例和直接复用的通过记录。
