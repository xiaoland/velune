# Cohub SDK 与测试依赖

## 准备测试依赖

### 远端 Linux

按[远端构建说明](../deployment/development.md#准备主机)准备 Node，然后直接运行 [Rust 验证](validation.md#rust-验证)。远端执行器在 `test` 和 `nextest` 前比对 [npm 锁](../../packages/agent-runtime/runtime-support/package-lock.json)，缺少或过期时自动安装，安装失败会中止测试。不要在发起端导出 `VELUNE_TEST_*`，这会使 [Cargo 改走本机](../deployment/development.md#cargo-路由)。

### 本机

首次跑全量测试、切换工作树或更新 npm 锁后执行一次。在专用终端把 [Node 24](../../.node-version) 放到 PATH 最前，先用 `node -v` 核对版本。安装脚本会运行 SDK 契约检查。接着在同一终端运行 [Rust 验证](validation.md#rust-验证)，用完关闭终端，避免影响后续远端命令。

```sh
export VELUNE_COHUB_NODE24="$(node -p 'process.execPath')"
bash scripts/install-runtime-support.sh
export VELUNE_TEST_NODE="$VELUNE_COHUB_NODE24"
export VELUNE_TEST_RUNTIME_MODULES="$PWD/build-output/runtime-support/node_modules"
```

## 更新内置 Cohub SDK

在 [runtime-support](../../packages/agent-runtime/runtime-support/) 中更新 `@neta-art/cohub` 的精确版本及 npm 锁，核对发行包的 LICENSE、NOTICE 和直接依赖的许可声明，并更新 [第三方声明](../../packages/agent-runtime/runtime-support/THIRD_PARTY_NOTICES.md)。升级时检查新版本的根导出仍从 `dist/index.js` 加载。安装脚本裁去 SDK 的 sourcemap、类型声明和说明文档，Mac 和 Windows 使用同一份暂存依赖。

按上面的本机步骤重新暂存依赖。在同一终端检查桥接脚本与应用回环，核对历史、实时事件、重连以及[分叉和交接](rust-interfaces.md#执行归属和分叉)后跨页合并的失败结果和子会话内容。

```sh
"$VELUNE_COHUB_NODE24" --test packages/agent-runtime/tests/scripts/cohub-*.test.mjs
scripts/admit cargo test --locked -p velune-application --test runtime_resolution e1_
scripts/admit cargo test --locked -p velune-agent-runtime --lib cohub::
scripts/admit cargo test --locked -p velune-application --test runtime_contract -- cohub
```

[PR 原生客户端检查](../../.github/workflows/pr-native-consumers.yml)的 SDK 契约作业使用 Node 24。正式应用需要在 Cohub 设置中指向可用的外部 Node 24+。
