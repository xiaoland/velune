# iroh 1.3.0 运行源码补丁

此目录固定供应 iroh 1.3.0 单个 crate，来源为 crates.io 发布包。精确 archive URL、SHA-256、上游提交和许可证文本来源见 [SOURCE.json](SOURCE.json)。运行源文件、build.rs、规范化 Cargo.toml 和原包 LICENSE-BSD3 来自该发布包；MIT、Apache-2.0 双许可证文本取自同一上游提交的仓库根目录。Velune 单独固定了 [iroh-relay](../iroh-relay/SOURCE.json) 的来源和构建产物声明。

[tools/runtime-source.py](tools/runtime-source.py) 验证原包 SHA-256 后重建运行源码基线。它删除 tests、examples、benches、test-utils 模块与 feature、仅其使用的可选依赖、dev-dependencies 和 cfg(test) 项，关闭 doctest，再使用 SOURCE.json 记录的 rustfmt 格式化。Velune 通过 Rust 库使用 iroh，基线只保留 `lib` 产物，平台绑定库由 `velune-bindings` 生成。运行逻辑变更单独保存在 [runtime.patch](runtime.patch)，不混入上述供应裁剪。

在仓库根目录以本地可信原包和新的临时目标目录重放：

```sh
python3 third-party/iroh/tools/runtime-source.py /path/to/iroh-1.3.0.crate /tmp/iroh-runtime-baseline
patch -d /tmp/iroh-runtime-baseline -p1 < third-party/iroh/runtime.patch
diff -r /tmp/iroh-runtime-baseline/src third-party/iroh/src
diff /tmp/iroh-runtime-baseline/Cargo.toml third-party/iroh/Cargo.toml
```

## 功能边界

`endpoint::Builder::relay_auth_tokens` 接收 `(RelayUrl, String)` 迭代器，替换本 Endpoint 私有且不可变的认证表。重复完整 URL 的最后一项生效。表不增加 RelayMap 条目、不改变 home relay 选择、路径选择或 relay 协议。现有 relay actor 启动实际连接时按规范化完整 RelayUrl 精确查表，通过原有 ClientBuilder.auth_token 发送认证；不存在域名、路径前缀或默认 token 匹配。

独立表的同 URL 条目优先于旧 RelayConfig.auth_token；无条目时保留上游同 URL 配置的原有语义。Velune 只使用独立表，因此未知 URL 没有可回退的默认 token。表容器 Debug 不显示键和值；同时屏蔽连接选项中的 auth_token 与 actor 中 ClientBuilder 的派生 Debug，避免从内部状态打印认证正文。

本补丁不实现动态 token refresh。Velune 更新认证配置时替换整个网络代际，并等待旧 Endpoint 退出；不能将取消请求或 abort 当成资源已经释放。该退出边界由 packages/remote 管理，不由此补丁另建传输栈。

原生 `Runtime::spawn` 在创建 transport task 的 span 后，同时向任务传播创建它的 tracing Dispatch。绑定范围覆盖取消等待的整个 future，使正常关闭时的取消与子 future 析构仍在同一 subscriber 下执行；只传播 span 会让 registry 在另一个 Dispatch 中释放父 span。此接线不改变任务跟踪、取消和关闭等待的顺序，也不通过关闭遥测来规避问题。

`Socket::close` 等待已关闭连接报告 draining 的时间上限为 5 秒（`CLOSE_DRAIN_LIMIT`）。上游无限等待；对端持续发包时，某个已关闭连接可能一直不报告 draining，使 Endpoint 关闭和应用退出无法完成。超过上限后照常取消 actor，并由 `Runtime::shutdown` 取消并等待全部 transport 与连接驱动任务结束，关闭仍是资源释放边界，只是不再等对端确认关闭帧。

本地可用地址集合变化时，已失效的中继拨号立即重试，正在退避的中继立即唤醒并重置退避。重复地址通知沿用当前尝试。已连接的中继继续使用原有健康检查。

`Connection::set_send_window` 转交给已有的 `noq::Connection::set_send_window`。端口转发按独立连接限制已发送但未确认的字节数，避免网页资源占满共享的中继队列。上游暴露同一接口后可以去掉这段转接。

当上游提供“独立于 home relay 候选的精确 URL 认证”并保持上述 Debug 保密边界，transport task 的 Dispatch 传播边界，以及有界的关闭排空时，升级并验证等价行为后删除本目录及根 Cargo patch。任何后续上游升级均需先重建运行基线再重新审视 runtime.patch，不能直接覆盖供应源码。
