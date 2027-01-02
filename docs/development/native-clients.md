# 三端界面验收矩阵

[返回界面评审](../design/interface-review.md) · [界面状态与检查命令](validation.md#界面状态)

在相同窗口、字号、外观和输入状态下对比改动前后。每次改变一个条件，优先测试长内容、小窗口、断连与失败。截图用于检查阅读顺序和裁切。交互结果看原生断言、辅助功能树和操作后的实际状态。

## 先走一遍日常任务

| 任务 | 从哪里开始 | 改变什么 | 要确认的结果 |
| --- | --- | --- | --- |
| 找到一个会话 | 会话列表、搜索框 | 设备、项目、代理、发起者，叠加关键词 | 搜索时看得见已选条件。同名项目可区分。清除筛选保留关键词。部分设备未返回时不宣告整个网络都没有结果。 |
| 整理列表 | 显示选项、分组菜单、长按或右键 | 折叠组、改变顺序、显示归档、切换停靠区域 | 能分清改变列表显示和管理已归档记录。分组和排序不改变当前会话。位置设置有明确归属。 |
| 管理归档 | Mac 归档窗口 | 空、无匹配、未选择、单选、多选、操作失败 | 没有匹配时能原地清除搜索。只有单选能打开。选中或取消选择时列表不移动。 |
| 写消息与切换执行设置 | 输入区、模型选择器、权限菜单 | 很长的文件名、两个附件、按模型 ID 搜索、模型下架、目录失败 | 附件可区分、可移除。打开菜单时按当前选择标记档位。上一个模型留下的操作不能写入新模型。 |
| 阅读与处理消息 | 正文、检查器、会话工具、排队消息 | 运行、等待回应、暂停、失败、历史已变化 | 用户可辨认哪个对象需要操作。二级菜单能退回。错误保留恢复入口，不能遮住正文或输入操作。 |
| 编辑资源 | 列表、详情、启用范围 | 新建、已保存、未保存、长正文、离线、同步冲突 | 写作区优先。进入范围后能识别已保存的资源，返回时草稿仍在。取消停用、取消删除都不改变内容。 |
| 设定装配规则 | 资源库、规则、条件选择器 | 空名、选择资源、输入路径、取消、返回 | 知道保存作用于哪一条规则。有效性随输入更新，放弃改动要确认。iPad 切换设置分类再回来，原编辑页仍在。 |
| 为规则指定模型 | 代理、模型、搜索结果 | 同名、不同 ID、重复记录、读取超时、无匹配 | 长目录不挤占规则页。选中后直接返回。重新点同一代理保留模型，切换代理清除模型。目录失败不应变成规则列表失败。 |
| 调整定时任务 | Mac、Android 定时任务详情 | 首次使用、暂停、运行、多个执行结果、设备离线 | 状态、时间和启停操作相邻。编辑与删除有独立入口，离线原因仍可见。 |
| 查看设备、用量和设置 | 设备列表、偏好设置、模板选择器、额度 | 空列表、重连、读取失败、长地址、不同长度的百分比 | 重试说明不盖住表格。列宽不挤掉操作。额度行能自适应测高。 |

## 按平台复现

Android Gallery 和 iPad Debug 预览用于隔离测试环境。

- Mac 使用[原生离屏检查](../../scripts/check-macos-composer.py)。列表看 `list-reveal`、`aggregated-list` 和 `archived`。菜单走实际打开回调，核对可用性、勾选和写入值。退出流程见[退出确认](#检查-mac-退出确认)。
- Android 使用 Debug 版 [GalleryActivity 的场景](../../app/android/app/src/debug/kotlin/app/velune/android/preview/PreviewCatalog.kt)。从 `session-browser`、`conversation`、`library` 和 `scheduled-tasks` 进入，点击正式控件。用 360 dp 宽度重走关键路径。键盘出现后比较输入前后的按钮边界。检查可点父控件的大小和读屏标签，区分图标本身与点击区域。
- iPad 使用横向的 UIKit 工作区 `--preview-side-chat`。加 `--preview-library` 打开设置并载入[资源样本](../../app/ios/Sources/Debug/LibraryPreview.swift)。从「代码评审」开始编辑，切换范围、打开更多操作、关闭再取消。预览数据不用于验证真实设备的写入和同步。

### 检查 Mac 退出确认

用隔离开发包和[合成会话](../../app/mac/Checks/QuitRefusalChecks.swift)对照退出确认[收起](native-clients/quit-summary.png)和[展开](native-clients/quit-details.png)的画面。第一条检查自行隔离退出助手，不能再加 `--offline`。

```sh
scripts/admit python3 -B scripts/check-macos-composer.py quit-refusal
scripts/admit python3 -B scripts/check-macos-composer.py restart-shutdown --offline
```

1. 三个会话中，一个同时有轮次和终端。收起时读到一个 MCP 轮次和四个后台终端。展开后恰好三行会话，能区分已经结束和仍在运行的轮次。长标题可换行。
2. 换成十个会话。从第一行滚到最后一行，对比滚动前后各退出操作的位置和可见性。展开只增加高度，收起恢复原尺寸。两种状态的详情入口都只有居中文字。
3. 取消后工作继续。确认期间给同一会话增加会被停止的终端，旧确认不能覆盖新增影响。另用[重启检查](../../app/mac/Checks/RestartShutdownChecks.swift)核对可恢复任务。

### 移动端资源库的连续操作

这些步骤使用 [Android 预览](../../app/android/app/src/debug/kotlin/app/velune/android/preview/PreviewLibrary.kt)和上面的 iPad 样本。每条从重新打开预览开始。

1. 打开「装配规则」中的「默认审查」。选 Codex，再打开模型列表。「代码评审」应有两个不同的 ID，重复返回的同一个 ID 只出现一次。搜索 42，点中结果后应直接回到规则页，看到 `release-42`。再点一次 Codex，模型不应消失。
2. 切到 Claude Code，模型回到「不限」。第一次打开模型列表时读取超时，在原处重试，再按名称查找。打开 Pi 的空目录，确认它与搜索无结果有不同的提示。返回规则列表后不应留下模型读取错误。
3. 在 Android 上打开指令「复现问题」。第一次读取和随后的目录刷新都会失败。重试应打开正文。另一次从失败页回到资源库，打开 Codex 导入，分别重试目录和文件。确认两条提示可以同时出现，也能分别清除。
4. 在 Android 新建规则，输入名称、勾选 Git、改为停用。缩小再还原窗口。名称、勾选和效果应保留。分别用系统返回和标题栏返回，选择取消时应保留草稿。
5. 在 iPad 资源库切换到离线的 MacBook Air，编辑已缓存的「代码评审」。保存和启用开关应不可用，查看启用范围再返回时正文应保留。另一次在规则的模型列表切到「通用」，点完成后取消放弃，回到资源库时应能继续选择。
6. 在 Android 长目录里打开模型选择器。键盘保持展开，依次输入无结果的关键词、清除、搜索 42，比较搜索框的上边缘。对有多个同名项目的项目选择器重复操作。输入和清除时搜索框应留在原位，列表回到第一项。另看模型请求失败和空目录，没有可搜索的内容时只保留说明与可用操作。

### 检查搜索框和保存按钮的位置

在 Android 的简体中文调试画廊中，保持窗口、字号与停靠键盘不变。每次输入或清除后，等动画结束，用 `adb -s "$ANDROID_SERIAL" shell uiautomator dump` 导出控件树，再从指定设备取回 XML。用实际键盘上沿的屏幕像素坐标设置 `IME_TOP`。

```sh
python3 -B scripts/check-android-input-captures.py search --ime-top "$IME_TOP" no-results.xml cleared.xml
python3 -B scripts/check-android-input-captures.py instruction --ime-top "$IME_TOP" title.xml body.xml
python3 -B scripts/check-android-input-captures.py rule --ime-top "$IME_TOP" typing.xml scrolled.xml selected.xml
```

搜索时保持焦点，分别对项目和模型执行第一条检查。指令用修改标题和修改正文两个状态。规则用输入名称、滚到目标资源和勾选后三个状态。脚本比较搜索框或保存按钮的点击区域，控件移出视口、越过键盘上沿或边缘移动超过一个像素时会指出出错的文件与坐标。

### 检查 iPad 额度与 iPhone 单栏导航

- 用 `--preview-account-quota --acceptance` 单独检查[额度行](../../app/ios/Sources/Debug/ComposerQuotaPreview.swift)。先用 310 和 1180 点宽度测量有无模型说明、读数为 0%、92% 和 100% 的行。若高度无效，预览会报告失败并停止加载列表。通过后再看同一账户各条轨道的左右边缘、时间进度和按需说明。
- 额度行先以固定宽度、垂直优先级 `.fittingSizeLevel` 测量内容视图，分别传入压缩高度和 `CGFloat.greatestFiniteMagnitude`。后者本身是有限数，只检查 `isFinite` 会漏掉把请求高度原样返回的错误。两次结果应接近。出现异常值时先记录样本和尺寸，避免把它交给列表而反复触发系统崩溃提示。
- 测量通过后用 `--preview-account-quota` 验证整页。从默认字号调到最大辅助功能字号再切回，检查读数和进度条是否回到原位。实际列表在 1180 点与 310 点间切换时，核对相邻行边界。窄栏同时放入「100%」和四个模型名，说明应能正常换行，避免挤成每行一个字。
- 在独立的 iPhone 测试环境中用 `--preview-side-chat` 检查单栏导航。返回列表点另一条会话，再返回点已选会话，两次都要进入详情，核对选中的标签、正文和输入框。返回列表点新建，确认输入框获得焦点。输入草稿后切到已有会话，再点新建，确认原草稿仍在且没有出现在已有会话里。

### 检查三端会话运行指示

Mac、iPad 和 Android 的列表由核心提供行状态、指示类型和组计数。主会话自己的轮次运行时显示转圈；结束回复后仍有后台任务或子代理时显示静态终端图标，提示按实际活动类型区分，未读点可与之同时存在。等待处理优先显示活动图标，未读只在本会话轮次运行时隐藏；等待且未读的会话同时显示两者，列表和标签页直接使用核心未读指示。iPad 行首固定 18pt、Android 行尾固定 18dp，活动图标居中，未读叠在右上角（失败未读为红色，使用随界面外观变化的背景描边），只有未读时居中显示。核对浅色、深色与选中态，从未读标记为已读时标题区域宽度保持一致，主会话已停止且未读的后台活动同时列在「进行中」和「待验收」，折叠自定义组时只有主轮次运行才显示转圈。宿主组计数包含未加载页；在新的宿主组描述符未返回、只能投影已加载行时，核心提供计数范围，iPad 组标题提示仅统计已加载的会话。

使用有主轮次、后台任务和子代理的独立开发会话核对父子行、折叠组、标签页和标记已读/未读菜单；后台仍运行时仍可从后台工作入口停止，子代理自己的行显示其主轮次状态。

### 检查 iPad 会话列表和标签栏

横向拖宽会话列表，再移到右侧。新建、筛选和关闭应保持相邻。进入多选，确认完成和批量操作原位替换前两个按钮。退出后，点筛选菜单内的「设备」，从一台未连接的设备切回「全部设备」。核对勾选、筛选图标和搜索词。这里改变本窗口的列表范围，设备连接开关仍在「管理设备…」里。

先确认默认工具栏隐藏「拆分」，再从设置打开「在工具栏显示“拆分”」。用指针从标签正文滑过关闭按钮，再依次经过新建、检查器和拆分。高亮从标签轮廓切换到单个按钮的圆角方形，不能遮住相邻图标。缩窄分屏后检查组内标签页菜单和关闭分屏。保留完整点击范围，检查结束后恢复原设置。

### 检查 iPad 消息操作

在 Mac 上运行 `agent-build scripts/check-ios-action-buttons.sh`。脚本检查常规、窄分屏、标签关闭和面板按钮传给 UIKit 的悬停路径，能区分圆形和圆角方形。原生动画和弹出菜单另用横屏 iPad 体验。

同一次检查用 Mac Catalyst 离屏渲染应用里的 [MessageActionRow](../../app/ios/Sources/Conversation/Transcript/MessageActionRow.swift)，不启动模拟器或读取会话。可追加工作区临时目录保存指针进入和移开时的两张图。

比较两排复制图标与相同 SF Symbol 的时间戳字号笔画，核对回复末尾复制、分叉、详情之间的 30 点中心距。移开指针后，隐藏操作应让出点击区域，用户消息的更多菜单仍能点按且位置不变。

### 检查 Android 列表和发送

调试画廊和日常版使用同一包名。确认 `ANDROID_SERIAL` 指向专用测试实例，在简体中文调试版中用下列命令打开场景。把 `message-actions` 换成对应场景名。

```sh
adb -s "$ANDROID_SERIAL" shell am start -S -n app.velune.android/.GalleryActivity --es screen message-actions
```

- 在已启动的隔离模拟器安装中文调试版后，运行 `python3 -B scripts/check-android-session-order.py --serial "$ANDROID_SERIAL" "$TMPDIR/session-order"`。脚本重新打开 `session-browser`，用系统触摸事件检查置顶行的长按菜单、拖动换位、恢复自动排序及点按打开。真实列表同时处理点击、滚动和长按，单测只验证移动距离时会漏掉按住松手后误进会话的问题。见[手势识别](../../app/android/app/src/main/kotlin/app/velune/android/browser/SessionOrderGesture.kt)及[对应控件](../../app/android/app/src/main/kotlin/app/velune/android/browser/SessionRows.kt)。
- 用专用模拟器和隔离的中继实测从启动到确认。点标题和点更多看会话信息分别计时。上滚要看到新内容并保留原锚点。选完配置、接续另一端草稿再发送，核对宿主只按所选设置执行一次。
- 用配套生成的 Kotlin 绑定和原生库冷启动主界面。Android 14 的应用进程可能将 /data/user/0 映射到 /data/data，在设备列表尚为空时也要能启动远控服务。[日志目录检查](../../packages/telemetry/src/local_log/files.rs) 只接受系统持有且目标匹配的别名，进入应用目录后仍拒绝符号链接。
- 调试画廊的 `running` 场景中，输入一条新消息并排队。在队列中把新消息的推理强度改为 high，保存后移回输入区。检查输入区保留正文和 high，队列里仍有原消息和附件。
- `queue-delivery-unknown` 场景中，放弃结果未知的消息。检查其余消息留在队列里，原消息的再次发送操作消失。

### 检查 Android 历史编辑

- `history-edit` 场景中，点“检查发布配置。”下方的编辑图标，改正文，再把推理强度从 low 改为 medium。点执行配置页外侧仍回到编辑页。点发送模式，返回时保留原选择，选择新会话后说明与提交动作同时切换。取消编辑后普通输入区仍显示原草稿和 low。再用 `history-edit-fork-only` 核对仅显示可用模式及原因。
- 在 `history-edit-attachments` 用窄屏和大字号打开键盘，滚动至发送操作，检查说明可读。移除不可用附件后仍须等待读取中的附件，移除两者后即可发送。用 `history-edit-conflict` 和 `history-edit-removed` 复查正文保留、替换范围更新及无法再编辑时的复制。

### 检查 Android 消息操作

在 `message-actions` 中检查发送时间、编辑和复制。对比当天和跨年消息，在 320 dp 屏宽下分别用 150% 和 200% 字号复查按钮对齐和点按。没有时间的纯附件只显示编辑。长按选择部分正文，再用复制按钮复制长消息，核对段落、首尾以及剪贴板里是否混入时间。

上滚或横拖时气泡不横移。窄屏大字号下，右下角的返回最新按钮不挡最后一行、操作或输入区。长按打开大纲查看发送时间，轻点回到最新。

在简体中文调试画廊打开 `turn-details`，停在最后一轮，收起键盘。把同一帧的原始截图和 UI Automator 控件树保存为同名的 PNG 和 XML。安装 FFmpeg，用 `adb -s "$ANDROID_SERIAL" shell wm density` 的生效值替换示例中的 480。

```sh
python3 -B scripts/check-android-message-actions.py turn-details.png --density 480
python3 -B scripts/check-android-message-actions.py compact.png --density 480 --spacing compact
python3 -B scripts/check-android-message-actions.py spacious.png --density 480 --spacing spacious
```

脚本用控件树定位两排按钮，再从截图量可见笔画。编辑与复制跟随回合末操作的图标大小。默认显示下相邻图标的中心距约 29.4 dp，切换 Velune 显示密度后，紧凑为 28 dp，宽松为 32 dp。旧版把中心距拉到 48 dp，还让用户消息图标随正文放大，两处都应报错。

在相邻图标中心连线的中点两侧分别点按。核对编辑页、复制反馈、分叉确认和执行详情是否对应，取消后再点相邻按钮。
