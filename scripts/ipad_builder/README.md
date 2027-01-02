# 用 iPad 编译 Swift

Mac 通过 `xcrun devicectl` 把源码送入已配对 iPad 的构建应用。应用在自己的进程内调用 Swift 前端和 Mach-O 链接器。目标 SDK、Swift 标准库和预编译依赖需要提前部署到应用容器。整个过程不需要在 iPad 上编辑代码。

## 先验证一个独立模块

将 [swift.example.json](swift.example.json) 复制到仓库外。填入构建应用的 Bundle ID、设备标识和已安装工具链对应的参数。`targets` 的键由使用者命名，`frontend` 和 `linker` 是参数数组，`$ROOT` 由设备替换为应用的 Documents 目录。示例使用 arm64，版本和目录仅供参考。多个入口操作同一个容器时必须共用一个锁文件，锁路径相对于配置文件。

```sh
printf 'print(6 * 7)\n' > main.swift
python3 -B scripts/ipad-swift.py --config "$HOME/.config/ipad-swift.json" \
  --target macos --module Demo --emit executable -o demo main.swift
./demo
```

可用 `--device` 单次覆盖设备。支持多个文件名互异的 Swift 文件。默认输出单个目标文件，`--emit dylib` 生成动态库，两者都按库解析。`--emit executable` 使用 main.swift 入口。仅传入可信配置和源码。输出由调用者负责签名、打包与安装。依赖模块和宏需与设备工具链兼容。这个入口不解析 Package.swift、Xcode 工程或构建阶段。

## 设备端

[worker](worker) 包含 UIKit 入口和 C++ 驱动。构建开发签名的真机应用时启用 ARC，链接 UIKit、zlib 和面向设备编译的 Swift Frontend、LLVM、LLD Mach-O 及其依赖。头文件与库必须来自同一套构建。仓库不分发这些库、SDK、描述文件或已签名应用。仅安装普通 Xcode 和复制配置文件无法完成设备初始化。

每次启动读取一个 `job.json` 参数数组，工具限于 `prepare`、`swift-frontend` 和 `ld64.lld`。输入以 `payload.gz` 传输，每项依次写入小端 uint32 路径字节数、UTF-8 相对路径、小端 uint32 文件长度和内容，路径长度为零表示结束。设备输出 `LAB_DONE`，主机核对 `status.txt` 并取回 `diagnostics.txt`。每次任务会重新启动指定的构建应用。同一容器仅供受信任的开发者使用。

## 接入 Velune

按照[外部构建器约定](../../docs/deployment/development.md#apple-外部构建器)将 `velune.appleBuilder` 指向可执行启动脚本。启动脚本设置 `VELUNE_IPAD_KIT` 为受信任的绝对目录，保留当前工作目录，执行 `python3 -B /项目路径/scripts/build-ipad.py "$@"`。旧工作树也可调用主检出里的入口。

项目负责请求 Linux 原生库、回放链接参数、生成绑定、按当前工作树收集 Swift 源码、分批编译、校验目标平台和缓存。主机通过 Python 导入配置目录中的 `kit.py`，它有当前用户的执行权限。独立模块入口不加载这个适配器。

| 适配器成员 | 约定 |
| --- | --- |
| `device_id(repo)`、`app`、`lock` | 设备标识、构建应用标识、共享锁 Path |
| `bindgen`、`inputs` | 绑定生成器 Path 和参与缓存摘要的全部适配器、工具、版本记录及配置文件路径 |
| `verify(repo, mac)`、`prepare_ios(device, extra)` | 检查预置依赖、资源和签名条件，不能满足时抛出异常 |
| `expanded(path)` | 返回与当前编译器兼容的临时源码，返回 None 表示原样编译 |
| `plan(name, profile, repo)` | 按 mac 或 ios 和 dev 或 release 返回下述计划 |
| `publish(build, extra)` | 用 build 的 mac、profile、purpose、work、native 和 toolchain 生成已验签包及外部构建器要求的回执 |

计划中的 `modules` 按依赖顺序映射模块名到无源码的前端命令，每项有 `-o $WORK/lib/模块名.o`。Mac 的 VeluneBindings 还需 `-emit-module-path`。`link` 是含这些目标文件及原生库的最终链接命令，输出为 `$WORK/Velune`。`$WORK/` 指向当前平台在设备上的工作目录。`batch_size` 为正整数，`extra_flags` 可按模块追加参数，`generated` 可引用预置的 iOS 生成文件。Mac 另提供带 `-syslibroot` 的 `linker` 和用于退出助手的 `quit_frontend`。设备 SDK 或模块更新时同步更新 inputs 中的版本记录。

Velune 入口只覆盖现有模块布局。新增目标、资源类型、宏或工程构建阶段时需要核对适配器和编译计划。未配置构建器时项目原有行为不变。
