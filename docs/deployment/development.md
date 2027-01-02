# 开发环境与构建

在工作树根目录运行[项目命令](../../svc.json)。开发版按工作树隔离。重装日常版会更新正在使用的应用，请先核对设备、签名和数据。

| 任务 | 入口 |
| --- | --- |
| 构建或启动 Mac 开发版 | `svc run build-macos` 或 `svc run run-macos-dev`，先确认[签名](#mac-实例与签名) |
| 预览 Mac 读取失败提示 | `svc run preview-macos` 渲染一次，`python3 -B scripts/macos-preview.py --watch` 监听变化，输出到 `build-output/macos-preview/read-recovery.png` |
| 构建移动端开发包 | `svc run build-ios` 或 `svc run build-android` |
| 运行 Rust 测试 | [准备依赖、全量测试和单独复现](../development/validation.md#rust-验证) |
| 配置 Linux 主机 | [远端构建](#linux-远端构建) · [Cargo 路由](#cargo-路由) · [Android](#android) |

## Apple 外部构建器

项目提供可选的 [iPad 构建器](../../scripts/ipad_builder/README.md)。可先用独立 Swift 模块验证设备和 SDK，再将 Velune 的 Swift 编译与链接交给 iPad，Mac 负责打包签名。

`svc run build-macos`、`svc run build-macos-release`、`svc run build-ios-device` 和两个平台的日常版构建可以共用外部构建器。真机入口只构建，不安装。原有 `svc run build-ios` 仍以模拟器为目标。未配置时沿用内置构建流程。

在任一工作树执行 `git config --local velune.appleBuilder /绝对路径/构建器`，此检出的所有关联工作树共享设置。用 `git config --local --unset velune.appleBuilder` 取消。单次覆盖用环境变量 `VELUNE_APPLE_BUILDER`，空值选择内置流程。CI、模拟器、仅原生库和自定义命令不转交。配置错误或外部构建失败会直接报错。

项目在发起请求的工作树根目录执行下列命令，保留构建准入、工作树锁、输入校验和产物回执。外部程序自行负责工具链、缓存校验、编译和签名。个人设备配置、SDK、凭据和缓存留在仓库之外或本机忽略目录。

- `构建器 macos dev|release development|daily [--rebuild]` 按 `macos_identity.app_bundle_path` 输出签名包，使用 `VELUNE_MACOS_SIGNING_SELECTOR` 指定的身份，保留来源清单与二进制摘要。
- `构建器 ios dev|release iphoneos [Xcode 参数…]` 将真机包写入 `VELUNE_IOS_DERIVED_DATA`（默认 `build-output/ios`）内对应的 Products 目录。按 `ios_artifact_identity` 提供静态库，并向 `VELUNE_IOS_XCODE_PRODUCT` 写入以 NUL 分隔的 SDK、可执行文件绝对路径和可选调试库路径（无库时末字段为空）。
- Linux 交叉编译可调用 `python3 -B scripts/remote_apple.py fetch --profile release --target aarch64-apple-ios --destination build-output/apple-native/ios-release`。Mac 目标为 `aarch64-apple-darwin`。每个目标和配置使用独立目录。

## 构建产物与缓存

- **轻量检查**可直接运行 `cargo fmt --all --check`、`rustfmt`、`xcrun swiftc -frontend -parse 文件.swift` 或 `python3 -B scripts/check-client-i18n.py`。Swift 纯解析只传源文件列表。
- 直接启动**本机重型构建**前先[安装构建工具](#安装本机构建工具)，用 `agent-build` 排队。项目脚本通过 [admit](../../scripts/admit) 申请主机资源。不要在 `svc run` 外重复申请主机资源，平台入口会在登记请求、预检和缓存校验后自行准入。
- **远端任务**使用平台入口或 `scripts/admit cargo`。显式向 `scripts/admit` 传入 `--cost` 或 `--label` 时保留本机内存准入。
- 用 `python3 -B scripts/host_admission.py status` **检查占用**。把 `status` 换成 `report` 查看开发数据和内置盘用量，可加 `--json` 或 `--disk-min-free-gib`（默认 20 GiB）。真实数据副本放在获授权的隔离目录。
- **回收前**用 `scripts/reclaim` 预览内置盘可回收数据，用 `scripts/reclaim <工作树路径>` 预览该树的本机和远端资源。确认没有运行实例、构建或验收证据依赖它们后，加 `--apply` 执行。

### 构建卷缓存预算

在 `.svc.env.local` 设置 `VELUNE_BUILD_VOLUME` 为绝对挂载点（可选）。准入在该卷的 `tmp/velune/<工作树>` 下创建临时目录，无此配置时使用系统临时目录。

`scripts/reclaim --build-disk` 只读预览已登记工作树的构建用途域，包含主检出及受保护的混放产物，并检查无主原生构建临时目录。默认全域逻辑预算 100 GiB、构建卷可用空间下限 20 GiB。通过本地配置的 `VELUNE_BUILD_DISK_BUDGET_GIB` 与 `VELUNE_BUILD_DISK_MIN_FREE_GIB` 调整默认值，或用 `python3 -B scripts/build_disk.py --budget-gib 100 --min-free-gib 20` 调整本次预览。总量由 `du -skx` 测量，回收估计只计独占分配块；APFS clone、硬链接、并行作业会影响实际释放空间。执行时重新读取卷的可用空间。外部安装任务需要保护主检出时，在本地设置 `VELUNE_REINSTALL_LOCK_NAMES` 为逗号分隔的 Git 公共目录锁文件名（`reinstall-*.lock`）。

| 构建目录及写入方 | 纳入回收的子目录 | 计入预算、保留 |
| --- | --- | --- |
| Cargo、各平台构建脚本的 `target`、`build-output/cross-rust`、`build-output/build-tools` | 各目标/profile 的 `deps`、`incremental`、`build`、`.fingerprint`、`examples`、`.mbx-build-script-shims` | 根部产物（冷档例外）、未知 profile、`target-legacy` |
| SwiftPM 的 `.build/apple` | `Intermediates.noindex`、`Products`、`ModuleCache.noindex`、`SDKStatCaches.noindex` | `.build/checkouts`、`repositories`（冷档例外）、其余混放目录 |
| `scripts/build-ios.sh` 指定的 `build-output/ios` DerivedData | `Build/Intermediates.noindex`、`Index.noindex`、模块与 SDK stat 缓存、`SourcePackages/artifacts` | `Build/Products`、`SourcePackages`（冷档例外）、未知目录 |
| Gradle/Kotlin 的 `app/android/{build,app/build,bindings/build}` | `intermediates`、`generated`、`tmp`、`kotlin`、`kspCaches` | `outputs`、`.gradle`、`.kotlin`、未知目录 |
| 平台构建和 bindgen 的 `build-output` | `ios-generated`、`android-bindings`、`android-native`、`android-licenses`、`bindings`、`swift-bindings`、`swift-ffi` | 签名包（开发包冷档例外）、`build-state/results` 构建回执、检查和验收数据及其他混合用途 |
| 原生构建脚本的构建卷临时目录 | 无对应登记工作树的 `velune-ios-native.*`、`velune-android-native.*` | 有主临时目录和任务资料保留 |

按内容最近修改/访问时间与工作树最近准入记录的较新者估算近期使用。已合并进本地 develop 且 Git 状态干净的工作树优先回收，编译中间产物保留期 30 分钟；开发中保留 6 小时；低于可用空间下限时分别缩为 0 和 30 分钟。

已合并、干净且工作树及产物均闲置三天后，允许回收开发版 Mac 成品、iOS `Build/Products` 与 `SourcePackages`、SwiftPM `repositories` 与 `checkouts`、Rust `libvelune_bindings.*`、`velune-bindgen`、本机 `remote-source` 和 `native-reuse`。依赖 checkout 需核实 Git 无未提交内容。Mac 开发包的签名槽位登记在用户 Library 中，实例数据与配对由工作树 scope 决定，包重建后继续使用。主检出单独按候选编译目录最近修改/访问时间保留 48 小时，日常成品、`ios-daily` 和验收资料保留；用户优先重装锁或移动端日常重装锁在用时保留。

所有工作树本身、业务源码、Git 已跟踪或未忽略文件、实例数据、配对、签名登记、回执和证据均保留。构建工具、Gradle/Xcode 守护进程和运行实例可保护整棵工作树，SSH mux、MCP 辅助命令等其他进程仅保护其实际打开的候选产物。混有受保护目录、特殊文件、跨卷或其他用户内容时保留。冷档明确归属的产物可包含符号链接，仅移除链接本身且保持链接目标，候选路径自身及其祖先不得是链接。mbx、共享原生与 bindgen、共享依赖和全局工具缓存继续由各自所有者管理。

`VELUNE_BUILD_DISK_RECLAIM` 默认关闭。在主检出的 `.svc.env.local` 设为 1 后对全部关联工作树生效，工作树可单独设为 0。开启后只在入口判断空间和共享节流时间，正常空间最多每六小时、低于下限最多每小时启动一个 `taskpolicy -b`、nice 10 的后台扫描；独立扫描锁防止重叠。小于 64 MiB 的目录在空间低于下限时才回收。准入日志目录的 `build-disk.log` 仅记录摘要和实际回收项，达到 1 MiB 后下一轮重新写入。预算与空间下限可设置 `VELUNE_BUILD_DISK_BUDGET_GIB`、`VELUNE_BUILD_DISK_MIN_FREE_GIB`。首次启用前审阅预览。手动回收需传 `scripts/reclaim --build-disk --apply`。

回收复用工作树和 Cargo/SwiftPM 锁，检查活动构建、打开的路径、准入租约、开发实例 scope 与源包；执行前重新核对 Git、登记列表、进程、卷与内容身份，再移到同卷私有目录、复核、移除。无法核实、锁忙或内容改变时保留。预算过低或保护内容过多时报告剩余超额。后台回收失败不阻断构建。

### Apple 开发构建

Mac 开发包复用前核对成功回执、源码、工具链、运行时、签名和包内容。命中时可在其他工作树编译期间返回。需要安装依赖或重建时，先释放工作树锁，进入主机队列后再核对。`scripts/admit bash scripts/build-macos.sh --profile dev` 也由构建脚本申请资源。

Mac 构建回执 `build-output/build-state/results/macos-<profile>-<purpose>.json` 的 `stages` 记录排队、输入核对、Rust、bindgen、Swift、打包签名和构建后输入复核的秒数、段数及完成/失败状态。构建失败时也保留已经写出的阶段；`rust_cache` 说明 Rust 产物是 `hit`（共享缓存）、`miss`/`disabled`（本次编译）或 `reused-app`（整个已签名包复用），并记录是否启动 Cargo 和缓存发布结果。

平台构建先在所属工作树的 `build-output/build-state/queue` 登记规范化目标和输入指纹，再进入主机队列。指纹来自 Git 已跟踪和未忽略的未跟踪源码，包含未提交改动。多个调用方以相同目标、profile 和输入到达同一工作树时合并到同一请求：等待者得到该请求的真实终态，只有 owner 成功退出才算成功；owner 真正构建失败时共享该失败并指向对应回执；owner 被取消或异常退出而 follower 输入未变时，follower 在队列锁内重新登记且只选出一个新 owner。输入更新的请求只取代仍在排队的同工作树旧请求，旧请求以退出码 3 提前离开主机队列；已经运行的构建、其他工作树和其他仓库的任务不受影响。合并发生在申请主机资源之前。仓库内新版 `agent-build` 与 `admit` 共用准入入口；旧版外层 `agent-build` 已持有独占锁时，内部平台脚本仍可登记并执行。构建运行期间也按同一输入快照每 5 秒做元数据轮询，定期用 Git 全量校正；发现变化会先结束本地 producer 进程树，再以退出码 3 结束并释放准入租约；产物可保留，但不作为当前源码的通过结果。这里没有等待编辑停止的冷却期；资源允许时最新请求会立即尝试，能否得到成功产物仍取决于构建窗口内输入是否稳定。

Mac 平台构建在主机准入前用 `xcrun swiftc -frontend -parse` 纯解析 `app/mac` 的已跟踪和未忽略 Swift 文件。这个检查不做类型检查，也只拦截语法层面必然失败的输入；缺少 `xcrun` 时跳过，正常构建中的完整 Swift 编译仍是权威结果。

`velune-bindgen` 生成器使用由 `VELUNE_BINDGEN_CACHE` 配置的绝对路径跨工作树共享。未显式配置时，已挂载的 `VELUNE_BUILD_VOLUME` 下使用 `.dev-cache/velune-bindgen`；两者均未配置时不使用共享缓存。键覆盖 `tools/bindgen`、workspace Cargo 清单和锁文件、Rust toolchain 与 patch、实际解析到的编译工具、Cargo 配置以及会影响输出的环境。命中时先核验缓存文件摘要再复制使用，不调用 Cargo，也不申请兼容旧入口的共享锁，只保留小型资源准入；未命中或输入无法核验时退回工作树内普通 Cargo 构建。同一键的编译由缓存锁串行化，staging 原子发布，损坏条目不会被使用。发布、安装或容量回收失败只放弃共享缓存优化，已经成功编译的本次生成器仍可继续使用。默认逻辑容量 1 GiB，可用 `VELUNE_BINDGEN_CACHE_BUDGET_GIB` 调整，`VELUNE_BINDGEN_CACHE` 可改变位置；`python3 -B scripts/build-cache.py report` 的 `bindgen` 域报告容量。

跨工作树共享的是签名前的 Mac Rust 产物，不是已签名应用包。由 `VELUNE_MACOS_NATIVE_CACHE` 配置的绝对路径（默认使用已配置并挂载的构建卷下的 `.dev-cache/velune-macos-native`）按 Rust 源码（含未提交和未跟踪文件）、`Cargo.lock`、第三方 patch、实际解析到的 Rust/Go/Clang 与链接器内容及版本、SDK/Xcode 版本、profile、会影响产物的环境和构建脚本寻址，保存动态库、`velune` helper、Swift bindings、生成器和 Rust 许可清单。PATH 字面值、空路径项、`RUST_BACKTRACE`、终端颜色、并行度以及 mbx 的容量/配额/调度设置不参与键；Cargo 配置按生效层级合并后只保留产物相关设置，mbx 配置只保留增量、链接器、输出路径和编译执行类设置。不同的 rustc、Go、Clang 或链接器解析结果必须产生不同键，而只改变 shim 或选择器写法但解析到同一工具链时保持同键。

命中后对应工作树直接使用这些未签名产物并自行签名。Rust、许可清单和 bindings 完成后、Swift 编译前再次计算输入，只有构建前后完全一致的成功产物才入库，因此 Swift 或签名失败后重试可直接命中。条目带完整文件清单、摘要和权限校验，发布经共享锁和原子改名，中断 staging、并发失败产物、损坏或多出来的文件都不会被使用。缓存读取、写入、锁、容量或复制发生故障时退回普通 Cargo 构建或跳过入库，不让 Mac 构建因缓存本身失败。复制用 APFS clone；默认逻辑容量 10 GiB，可按 `VELUNE_MACOS_NATIVE_CACHE_BUDGET_GIB` 调整。淘汰按清单大小和最近使用时间选择条目，不再每次重哈希全部条目；只有即将使用的条目会做完整内容核验。`python3 -B scripts/build-cache.py report` 的 `macos-native` 域报告容量、有效和损坏条目。release 与 daily 也按同一套 profile/purpose 输入键复用签名前产物；签名身份不参与 Rust 键，因为签名始终在命中后的各工作树内完成。

`velune` helper 当前没有嵌入工作树绝对路径；开发版动态库会把构建时的 `packages/application` 绝对路径作为 Cloudflare 模板的工作区回退路径嵌入。正常运行优先使用应用包内的 `Contents/Resources/cloudflare-sandbox`，所以跨工作树复用不改变已打包应用的行为；若应用包资源缺失，回退路径可能指向 producer 工作树。调试信息或诊断中的路径同样可能属于 producer 工作树。

[Mac 离屏检查](../development/validation.md#界面状态)使用默认开发包时仍需内存准入，只在校验和复制应用时持有工作树的构建锁。指定 `--app` 时按常规构建任务准入。

Mac 开发版和 Apple Silicon 上的 iOS 模拟器 Debug 包使用 Clang 缓存，Swift 保留增量编译。已指定 `XCBUILD_TOOL` 或 `XCODE_XCCONFIG_FILE` 时，[Mac 构建脚本](../../scripts/build-macos.sh)保留原配置。两端缓存分别位于主检出 `build-output/` 下的 `macos-compilation-cache.noindex` 和 `ios-compilation-cache.noindex`。各工作树单独保存 SwiftPM 构建目录、DerivedData、签名包和回执。调试 C/C++ 依赖时可在 LLDB 执行 `settings append target.source-map /^velune /path/to/velune`，末尾填当前工作树。缓存策略见 [Xcode 27 对照记录](../development/build-cache.md#xcode-27)。

## Mac 实例与签名

本机开发版和日常版使用钥匙串中有效的 Apple Development 身份签名，应用、动态库和内置助手使用同一个证书。自动选择先按签名主体排序，再按 SHA-1 排序，以便同一主体的证书续期时延续签名身份。需要指定证书时，用 `security find-identity -v -p codesigning` 查看候选，在本机环境中设定 `VELUNE_CODESIGN_IDENTITY` 为所选证书的 40 位 SHA-1。缺少有效身份时，在 Xcode 的 Settings > Accounts > Manage Certificates 检查证书与本机私钥。证书或对应用的系统授权发生变化时，以 macOS 的实际提示为准。GitHub Actions 的无证书验收与发布流程显式使用 ad-hoc。

不在本机编译也能运行开发版。`PR native consumers` 会上传 `velune-macos-dev`，保留 7 天。用 `gh run download <run> -n velune-macos-dev` 下载，以 `ditto -x -k` 解压，再运行 `python3 scripts/adopt-macos-app.py <应用路径>`。脚本把应用绑定到当前工作树的签名槽位，用本机身份重签后放到开发构建的位置，并留下随包的启动器窗口工具，启动时不必再编译。之后照常用[启动器](../../scripts/macos-dev.py)启动。

- **签名槽位**使用 `local.velune.development.dev1`、`local.velune.development.dev2`、`local.velune.development.dev3` 三个固定身份。`~/Library/Application Support/Velune/DevelopmentSigning/` 记录工作树和最近使用时间。优先复用原槽位，其次用未登记或原工作树已移除的空闲槽位，再回收最久未使用的空闲槽位。
- 为避免**启动冲突**，分配与启动共用槽位锁，跳过正在使用的槽位。只剩正在构建或启动的槽位时等待。三个槽位都在运行时先退出一个实例。工作树移动或被回收槽位后先重建，移除工作树前用[启动器](../../scripts/macos-dev.py)退出实例。
- **数据隔离**按工作树的 scope 生效。数据、配对、运行副本和回执各自独立，默认数据目录为 `~/.velune-dev/<scope>`。同一系统用户仍共享钥匙串。使用日常状态副本时，发送前核对实际代理和账户。桌面验收助手从系统数据卷启动，源码和产物可放外置盘。启动回执只确认进程身份，界面另行验收。

日常版由用户在应用外发起替换。即使跳过构建，安装器也会在请求退出前核对本机选定的签名证书，拒绝临时签名或其他身份签名的产物。先确认签名和数据兼容性，取消退出就保留原安装。迁移失败按[数据恢复](data-recovery.md)处理。

## Linux 远端构建

在主检出的 `.svc.env.local` 按优先顺序设置逗号分隔的 SSH 别名，例如 `VELUNE_REMOTE_BUILD_HOST=builder-a,builder-b`，也可只填一台。关联工作树继承该值，可用工作树自己的 `.svc.env.local` 或同名环境变量覆盖。每个别名都必须能通过 `ssh -o BatchMode=yes <别名> true` 免交互连接。Apple 作业启动需要 20 GiB 可用空间。优先选已有足够空间的主机。如果可达主机都不足，按配置顺序请求回收闲置缓存，每台回收后重新探测一次，仍不满足时才报告空间不足。

构建选择第一台可达且构建锁空闲的主机。可达的主机都忙时，在其中优先级最高的主机上排队。相同配置下，连续构建优先复用第一台主机的缓存。探测每台最多等 8 秒，作业仍以该主机的构建锁串行化。全部不可达时报错停止，不会改在 Mac 上编译。Mac 的内存留给 Swift 编译和日常使用。远端作业开始后 SSH 中断会使作业失败。必须在 macOS 上运行的测试用 `VELUNE_REMOTE_BUILD_HOST=local` 单次补测，照常排队等待本机资源。

### 准备主机

| 依赖 | 位置与要求 |
| --- | --- |
| 基础工具 | Bash、rsync、flock、Python 3.10+、C 编译器和[项目 Rust 工具链](../../rust-toolchain.toml) |
| Go | RelayKit 使用 `~/velune-remote/go`。版本对照 [CI](../../.github/workflows/pr-checks.yml)，解压前校验 SHA-256 |
| Node | 按 [项目主版本](../../.node-version) 安装到 `~/velune-remote/node/bin/node`，远端 Cargo 作业会检查版本。无需替换系统 Node |
| nextest | 在 `~/.cargo/bin` 安装与[项目配置](../../.config/nextest.toml)匹配的 `cargo-nextest` |

### 排队与缓存回收

Cargo、Android 和 Apple 交叉编译在每台主机共用 `~/velune-remote/build.lock`，按登记顺序执行。取消或断线后跳过退出的等待者。构建以 nice 10 运行，有 systemd 用户会话时使用 `app-build.slice`。编译与测试并发受可用内存和核数限制，具体计算见[远端执行器](../../scripts/remote_build_worker.py)。Cargo 临时目录优先用至少有 4 GiB 空闲的可写 `/dev/shm`，否则使用远端磁盘。作业退出后清理临时目录。

每个工作树按 Mac、绝对路径和远端别名隔离源码、Cargo `target` 和 Android 项目缓存。Mac 在 `build-output/remote-source/<key>` 复用独立副本。每次同步重新筛选 Git 已跟踪和未忽略的文件，排除本机配置、签名、凭据目录和构建输出。仅更新内容或权限变化的文件，移除已删除或新排除的路径。需要保留临时检出的缓存时，可在主检出用 `VELUNE_REMOTE_CACHE_IDENTITIES` 配置逗号分隔的点号开头的相对标识。

- 工作树仍在时用[项目回收入口](#构建产物与缓存)。已删除时，在原 Mac 沿用原 SSH 别名，执行 `python3 -B scripts/remote_build.py reclaim /原工作树的绝对路径`。
- `python3 -B scripts/remote_build.py prune --preview` 只读预览配置的各主机。去掉 `--preview` 执行回收。预览和实际回收使用相同的触发条件，实际回收按磁盘剩余空间决定何时停止。
- 准备源码时清理过期缓存。准备源码、取得构建锁和作业结束时都检查可用空间，无定时扫描。默认低于 32 GiB 时提前回收，目标为 48 GiB。触发值取主机安全下限和作业启动要求（至少 20 GiB）中较大者，再加 12 GiB 冷编译余量。回收目标比触发值多 16 GiB，以免每个作业都清理。回收请求串行执行，取得回收锁后重新检查。没有足够的闲置缓存时保留受保护的数据。
- 每台 Linux 主机在 `~/velune-remote/` 下独立配置。纯文本文件 `min-free-gib` 设置编译期间的安全下限（默认 8），`build-headroom-gib` 设置提前回收的余量（默认 12），`reclaim-batch-gib` 设置回收目标高于触发值的空间（默认 16）。每个文件只写一个非负 GiB 数值，可带小数。缺失或无效的单项使用默认值。下次检查生效，不改变 Apple 作业的 20 GiB 启动要求。
- 正常空间保护最近两天使用的镜像，磁盘紧张时保护最近 30 分钟。每次准备源码或手动 prune 时使用非空的本机存活列表，超过保护期的明确无主镜像整体回收；存活列表缺失或为空时只按闲置期限和空间压力处理编译缓存。本地配置的额外缓存标识也计入存活列表。
- 每组 `-p` 参数会让 Cargo 链接一整套新的测试程序，旧的从不删除。每次构建后和每次自动回收时，同名测试程序只保留最新一份和最近 2 小时的版本，磁盘紧张时只留最新一份。再次用到旧组合时只需重新链接。
- 本机工作树已删除的镜像没有收取方，超过保护期后连同其中的 APK 整体删除。存活镜像保留源码和 APK，只回收闲置 14 天的编译缓存，磁盘紧张时依最近使用时间先回收 Rust 增量再清其他编译目录。共享 Cargo/Go/Gradle 依赖、配置、签名保留。逐个镜像持锁、低优先级执行，其他镜像正在构建时照常回收，检查 Cargo 锁、进程、目录身份和路径链接；作业结束后，若回收其他缓存仍不足 20 GiB 或主机安全下限，可在持有镜像锁时回收本次增量。显式单工作树 `reclaim` 仍用于用户确认后回收整个镜像。

### Cargo 路由

配置后，在 Mac 上由 Cage 发起的裸 `cargo`（经 Cargo shim）、`scripts/admit cargo` 和 `agent-build cargo` 都会在 Mac 资源准入前选择远端。`agent-build scripts/admit cargo …` 也会在外层排队前判断。普通交互终端可用 `scripts/admit cargo` 显式使用该入口。

- 工作树内的 `cargo nextest run`、`cargo nextest list`、`cargo test`、`cargo check`、`cargo clippy` 及 `t`、`c` 默认使用 Linux 工具链和独立 target，支持 `--workspace`、`-p`、相对且在树内的 `--manifest-path`，以及传给测试程序或 Clippy 的 `--` 后参数。显式编译作业数可取 1 或 2。
- `cargo xtask wire-contract` 和 `cargo xtask graph` 同样在远端运行，`--update` 成功后取回更新的协议契约文件。
- 指定 `--target`（含 Apple target）、自定义产物路径、`--config`、`--no-run`、`--fix`、绝对或树外 manifest，以及 `build`、`rustc`、`run` 等其他编译命令走本机。Cargo 配置指定 target 或产物路径时走本机。带 `SDKROOT`、Cargo target 或 Rust 工具链及 flags 环境覆盖，以及带 `VELUNE_TEST_*`、`VELUNE_LIVE_*` 的调用也走本机。Swift、Xcode 和需要 Mac 本地产物的构建沿用平台入口。
- 新增仅能在 macOS 验证的包时，在 [Cargo 路由](../../scripts/remote_cargo.py) 的 `MACOS_ONLY_PACKAGES` 登记。Linux 不执行 Apple 专属用例，[单独在 Mac 验证](../development/validation.md#rust-验证)。

### Apple 应用开发构建

Mac 开发包的远端路线已通过链接、签名、核验和启动验收。Agent 的开发构建默认使用，避免 Rust 编译把 Mac 挤进换页；小改动的总耗时会比本机增量编译长。用户在终端构建时默认走本机。`VELUNE_APPLE_REMOTE_BUILD` 设为 `1` 或 `0` 可显式选择。远端排队、编译和回传都在申请 Mac 内存额度之前完成，`svc run build-macos` 使用同一远端主机池。原生缓存未命中时，Linux 用 Rust Apple target 和 Zig 交叉编译 Rust、RelayKit Go 与 C 依赖。Rustc 生成的最终链接参数、对象、依赖归档及导出符号清单回到当前工作树，Mac 用本机 Apple SDK 完成 dylib 与 `velune` helper 链接，再沿用 UniFFI、Swift、签名及应用打包流程。交叉编译目录只使用空 SDKROOT，不向 Linux 同步 Xcode 或 Apple SDK 文件。最低版本为 macOS 15.0。

Linux 使用官方 Zig 0.15.2 x86_64 归档（校验 SHA-256），首次缺失时在持有构建锁的情况下安装到 `~/velune-remote/apple-tools`；Rust target 由 rustup 补齐。链接输入随工作树的 Cargo `target` 回收，Mac 复用 `build-output/apple-native` 中的上次输入，通过 rsync 差量回传。共享 Mac 原生缓存键包含实际选中的远端 Rust、Go、Zig 工具链身份。Apple 作业取得构建锁后要求至少 20 GiB 可用空间，编译期间低于远端共享空间下限即停止。冷编译约需 11 GiB，产物及增量缓存随正常回收规则管理。未启用开关的开发构建与发行构建仍沿用原入口，受本机准入限制。iOS 入口暂未启用。

### Android

Android 主机另需完整 JDK 21（含 `javac`）和 Rust 的 `aarch64-linux-android` target。可把 JDK 解压到 `~/velune-remote/jdk-21`。优先使用 `~/velune-remote/android-sdk`，也支持 SSH 用户已有的 `~/Android/Sdk`。提前校验并准备项目要求的 platform、build-tools、NDK 和许可证。

配置后，`svc run build-android`、`scripts/build-android.sh`使用远端。Gradle wrapper 接受同一变体的 `:app:assembleDebug :app:testDebugUnitTest :app:lintDebug`、对应的 Release 任务及任意子集。APK、Kotlin bindings、native 产物和检查报告回到当前工作树的原路径。`--skip-native` 需要所选主机已缓存与当前输入匹配的原生产物，可用单个 SSH 别名指定有该产物的主机。

在 Linux 主机上验收 x86_64 模拟器时，先在构建主机执行一次 `rustup target add x86_64-linux-android`，再用 `scripts/build-android.sh --emulator --assemble-only` 生成原生调试包，避免 ARM 转译阻塞启动。默认开发包和发行包仍是 arm64-v8a。两种调试包写入同一个 APK 路径，切换架构时请先完整构建对应的原生库，再使用 `--skip-native`。

发行签名沿用本机配置，并需要 Mac 上的 Android SDK build-tools。每台主机各有自己的 debug keystore，已有开发包能否原位更新取决于签名是否一致。

独立验收需要保留已有应用时，可以使用 `scripts/build-android.sh --profile release --isolated-eval` 生成未签名的独立包（`app.velune.eval`，名称 Velune Eval），在获授权的隔离设备上使用独立签名。

## 移动端安装与设备选择

使用对应平台的开发包或发行包。覆盖安装前核实应用标识、签名、构建号与数据保留要求，Android 可以使用 ADB，iOS 使用 Xcode 或 CoreDevice。签名与设备配置保存在本地。验收使用获得授权的设备及隔离会话。

连接开发版 Mac 时，在移动端「设备」列表中核对设备 ID 并切换目标设备的开关。临时切换前记下原状态，结束后恢复。

## 开发环境观测

要使用 `svc dev up telemetry`，在 `.svc.env.local` 配置 `VELUNE_TELEMETRY_HOST` 为观测后端的 SSH 别名。远端需在 `~/.local/share/velune-observability` 准备 LGTM 的 Compose 配置和私有环境文件。Windows 转发另需 `VELUNE_TELEMETRY_WINDOWS_HOST`。不使用这些服务时无需配置。

## 安装本机构建工具

在**长期保留的主检出**根目录安装或更新 [agent-build](../../scripts/agent-build)。用户级入口链接到仓库中的 [build_gate.py](../../scripts/build_gate.py)，由其调用完整的资源准入模块。安装前备份已有文件。

```sh
mkdir -p "$HOME/.local/bin" "$HOME/.local/libexec/velune"
stamp=$(date +%Y%m%d-%H%M%S)
for target in "$HOME/.local/bin/agent-build" "$HOME/.local/libexec/velune/build_gate.py"; do
  if [ -f "$target" ]; then
    cp -p "$target" "$target.bak.$stamp" || exit 1
  fi
done
ln -sfn "$PWD/scripts/build_gate.py" "$HOME/.local/libexec/velune/build_gate.py" &&
  install -S -m 0755 scripts/agent-build "$HOME/.local/bin/agent-build"
command -v agent-build
```

要让 Cage 的裸 Cargo 命令也走闸门，可把 [Cargo shim](../../scripts/cargo-shim) 安装到 PATH 在 mbx 前面的 `~/.local/bin/cargo`。安装前确认该路径没有用户已有的命令。安装后用 `command -v cargo` 确认解析结果。取消接入时删除这一份 shim，Shell 若有命令缓存则执行 `hash -r`。

在 Velune 工作树中，shim 先按上文规则选择 Linux 或 Mac，本机构建保留现有的 mbx 和 Cargo 调度。在其他仓库中，shim 通过 `agent-build` 排队。用户终端、IDE、其他宿主和 `cargo metadata` 等只读命令沿用原有 Cargo 路径。

Cage 发起的 Mac 本机构建、显式 `agent-build` 和 `admit` 由 `host_admission.py` 在同一主机状态目录登记并决策，然后取得各自的工作树锁。Mac 本机资源准入按下列规则执行。

- 可用内存采用 `vm_stat` 的 free、inactive、speculative、purgeable 页。扣除 1.5 GiB 系统预留（`VELUNE_ADMISSION_RESERVE_GIB` 可配置），再扣除每项活动租约尚未兑现的 `max(0, 预估峰值 − 当前进程树 physical footprint)`。已经体现在可用内存中的占用不再扣一次。内存预估沿用命令分类和实际观测峰值。
- 用户 5 分钟内操作过键盘或鼠标时，agent 的单个构建也要放得进可用内存才启动，否则等内存足够或用户离开。后到的小任务不必等它。用户优先任务和终端里的构建不受此限。
- 并发准入要求内存余量足够、pressure < 4、memory level > 10%、实测 swapout < 32 MiB/s、swapin + swapout < 64 MiB/s，以及 Mach CPU tick 间隔采样显示至少 1 核空闲。pressure 为 2 且只有残留 swap 时仍可并行。压缩与解压速率只记录，不参与判断。首项任务可超出内存预算启动；已运行任务的预估合计不超过 1 GiB 时，第一项大任务同样可以启动。首项任务保留原来的严重压力及接近 swap 上限时的抖动等待。`--memory-only` 和默认包离屏检查也参与资源调度。
- 按登记顺序优先准入。队首资源不足时允许后来的可容纳任务通过，等待 400 秒后停止插队，让正在运行的任务释放资源。它限制插队时间，队首仍需等到资源满足。
- `--user-priority` 登记后阻止新 agent 准入，等当前任务全部结束后优先启动，运行结束后再恢复普通准入。此参数用于人工授权的优先任务，调用权限由本地管理员决定。
- 兼容旧工作树、旧 `~/.local` 入口和其他仓库：需构建锁的任务持有同一 `agent-build.lock` 的非继承共享 fd，与旧 `/usr/bin/lockf` 独占锁互斥。旧入口持有优先锁时也暂停新准入。新版准入不再创建全局 agent lane 或优先锁。旧独占入口内部的新版任务视为已经开始的旧任务，避免等待依赖该锁的队列。子命令继承 `VELUNE_ADMISSION_LEASE` 及本租约专用的 `VELUNE_BUILD_LOCK_PATH`，旧入口在租约内嵌套时使用专用路径，外层监管进程继续持有真实共享锁；显式 memory-only 任务的内部调用沿用该任务的锁豁免。监管进程退出时共享 fd 释放，后续决策清理死租约和可识别的残留子进程组。新版活动租约只保留一份记录，旧版读取的 `lease-*.json` 是该记录的链接，旧采样进程删除链接时不会丢失待清理子进程的身份。

`scripts/host_admission.py status` 显示活动租约、等待者及原因，也显示可识别的旧独占锁持有者和等待者。`admission.jsonl` 保留原字段，追加 `started_at`、`duration_s`、`cpu_s`（已回收子进程 CPU 时间增量）、`admission`（准入时内存／速率／余量／活动租约快照）。新版压力采样增加压缩和 CPU 余量，已运行的旧采样进程可继续记录原字段。`python3 -B scripts/replay-admission.py --log-dir ~/Library/Logs/velune-dev` 只读回放历史数据，并输出模型假设、单槽和动态策略的等待及预计内存超额。历史缺少实时进程 footprint、CPU 与准确的开始时刻时，结果依赖显式的重建假设。
