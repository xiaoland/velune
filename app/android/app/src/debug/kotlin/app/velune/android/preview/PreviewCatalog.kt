package app.velune.android.preview

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.velune.android.AboutScreen
import app.velune.android.ConversationTarget
import app.velune.android.DeviceStatus
import app.velune.android.LegalDocument
import app.velune.android.OutgoingMessage
import app.velune.android.LegalDocumentScreen
import app.velune.android.Screen
import app.velune.android.SettingsScreen
import app.velune.android.Tone
import app.velune.android.conversationConnection
import app.velune.bindings.conversation.InputAccess
import app.velune.bindings.conversation.QueuePause
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TakeoverMethod
import kotlinx.coroutines.CoroutineScope

internal enum class PreviewGroup(val title: String) {
    Navigation("入口"),
    Sessions("会话与设备"),
    Conversation("会话详情"),
    Settings("设置"),
}

internal class PreviewPage(val content: @Composable (PreviewGallery) -> Unit)

internal class PreviewScenario(
    val id: String,
    val title: String,
    val description: String,
    val group: PreviewGroup,
    val page: (PreviewGallery) -> PreviewPage,
)

internal object PreviewCatalog {
    const val HOME = "gallery"

    val scenarios = listOf(
        screen(HOME, "场景目录", "浏览并打开内置场景", PreviewGroup.Navigation) { GalleryDirectory(it) },
        screen("sessions", "聚合会话", "浏览多台设备的会话，筛选、搜索或直接新建", PreviewGroup.Sessions) {
            PreviewSessions(it, PreviewFixtures.listings, filterable = true)
        },
        screen("empty-sessions", "会话为空", "设备在线，尚无会话历史", PreviewGroup.Sessions) {
            PreviewSessions(it, PreviewFixtures.emptyListings)
        },
        screen("no-devices", "无配对设备", "查看首次连接提示", PreviewGroup.Sessions) {
            PreviewSessions(it, emptyList())
        },
        screen("scheduled-tasks", "定时任务", "查看多设备、暂停任务和运行历史", PreviewGroup.Sessions) {
            PreviewScheduledTasks(it, PreviewScheduleDevices.MULTIPLE)
        },
        screen("scheduled-tasks-single", "单设备定时任务", "查看单设备列表和最近运行结果", PreviewGroup.Sessions) {
            PreviewScheduledTasks(it, PreviewScheduleDevices.SINGLE)
        },
        screen("scheduled-tasks-empty", "定时任务为空", "查看未创建任务时的空态", PreviewGroup.Sessions) {
            PreviewScheduledTasks(it, PreviewScheduleDevices.EMPTY)
        },
        screen("scheduled-tasks-offline", "定时任务设备离线", "查看离线设备保留的任务与禁用开关", PreviewGroup.Sessions) {
            PreviewScheduledTasks(it, PreviewScheduleDevices.OFFLINE)
        },
        screen("devices", "设备列表", "查看直连、中继和离线设备", PreviewGroup.Sessions) { PreviewDevices(it) },
        conversation("conversation", "已完成会话", "切换执行配置、编辑与分叉，查看后台任务和 代理协作") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.completedConversation())
        },
        conversation("transcript-find", "会话内查找", "查询已加载正文，按页增加更早消息") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.completedConversation().run {
                copy(
                    transcript = transcript.copy(
                        historyPaging = app.velune.android.HistoryPagingState(hasOlder = true),
                    ),
                )
            })
        },
        conversation("chat-attachments", "聊天附件", "查看图片、打开文件以及分享和保存") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewChatAttachments.state(), chatAttachments = PreviewChatAttachments.actions)
        },
        conversation("turn-details", "每轮执行详情", "查看工作步骤、实际执行配置与本轮 Token 用量") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.turnDetailsConversation())
        },
        conversation("turn-details-repeated", "沿用执行配置的文本回复", "从大纲查看相同模型与推理档位的轮次") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.repeatedTurnDetailsConversation())
        },
        conversation("retained-drafts", "保留的草稿", "预览旧稿、核对待确认发送并切换当前稿") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.retainedDraftConversation())
        },
        conversation("message-actions", "消息操作与选字", "长消息、多段正文、无时间的纯附件和客户端消息") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.messageActionsConversation())
        },
        conversation("history-edit", "历史消息编辑", "修改原轮次的配置，在原会话或分支中重新发送") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.historyEditConversation())
        },
        conversation("history-edit-attachments", "编辑历史附件", "查看就绪、读取中及不可用的原附件") {
            val preview = HistoryEditPreview.ATTACHMENTS
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.historyEditConversation(preview), historyEditPreview = preview)
        },
        conversation("history-edit-conflict", "历史编辑冲突", "首次提交时追加一轮，核对编辑内容和替换范围") {
            val preview = HistoryEditPreview.CONFLICT
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.historyEditConversation(preview), historyEditPreview = preview)
        },
        conversation("history-edit-fork-only", "只能在新会话中编辑", "查看原地替换不可用时的默认选择与原因") {
            val preview = HistoryEditPreview.FORK_ONLY
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.historyEditConversation(preview), historyEditPreview = preview)
        },
        conversation("history-edit-removed", "历史编辑目标消失", "首次提交时移除目标，查看复制编辑内容") {
            val preview = HistoryEditPreview.REMOVED
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.historyEditConversation(preview), historyEditPreview = preview)
        },
        conversation("takeover-session", "会话级接管", "由 Codex 控制，接管后恢复本地执行") {
            PreviewConversation(PreviewFixtures.macPeer, takeoverPreview(TakeoverMethod.SESSION))
        },
        conversation("takeover-process", "进程级接管", "确认、取消与草稿保留") {
            PreviewConversation(PreviewFixtures.macPeer, takeoverPreview(TakeoverMethod.PROCESS_CONFIRMED))
        },
        conversation("takeover-busy", "持有方正在执行", "等待持有方执行队列，查看不可接管理由") {
            PreviewConversation(PreviewFixtures.macPeer, takeoverPreview(null))
        },
        conversation("async-question-access", "异步问题接管与恢复", "同一问题和草稿在外部排队、不可回答与恢复后切换") {
            PreviewConversation(
                PreviewFixtures.macPeer,
                PreviewFixtures.asyncQuestionConversation(),
                questionAccessPreview = true,
            )
        },
        conversation("running", "运行中会话", "查看审批、工作过程和大纲，试用排队、插入本轮及停止") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.runningConversation())
        },
        conversation("running-no-steer", "运行中不可插入", "只能排队及停止") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.runningConversation().run {
                copy(controls = controls.copy(canSteer = false))
            })
        },
        conversation("stopping", "正在停止", "强制结束运行连接后，队列保持暂停") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.runningConversation().run {
                copy(
                    runState = RunState.STOPPING,
                    interactions = emptyList(),
                    controls = controls.copy(canQueue = false, canSteer = false),
                )
            })
        },
        conversation("compacting", "正在压缩上下文", "压缩时可排队或停止压缩") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.contextWork(compacting = true))
        },
        conversation("preparing-context", "正在准备上下文", "准备队首消息时可继续排队或取消准备") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.contextWork(compacting = false))
        },
        conversation("automatic-recovery", "自动恢复", "查看已投影的重试次数、恢复记录和停止确认") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.recoveryConversation(counted = true))
        },
        conversation("automatic-recovery-native", "代理自动重试", "查看未提供次数的恢复状态") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.recoveryConversation(counted = false))
        },
        conversation("queue-actions", "排队消息操作", "查看三条排队消息、操作菜单与带附件的编辑抽屉") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.queueActionsConversation())
        },
        conversation("queue-actions-paused", "暂停的排队消息", "查看暂停原因，分别试用发送草稿和发送队列") {
            PreviewConversation(PreviewFixtures.macPeer, PreviewFixtures.pausedQueueActionsConversation())
        },
        conversation("failed", "失败会话", "查看失败步骤，留空继续上一轮或输入新消息") {
            PreviewConversation(PreviewFixtures.windowsPeer, PreviewFixtures.failedConversation())
        },
        conversation("failed-offline", "失败后连接中断", "离线时保留输入，重连后按草稿恢复主操作") {
            PreviewConversation(
                PreviewFixtures.windowsPeer, PreviewFixtures.failedConversation(),
                initialConnection = conversationConnection(null, false, true, DeviceStatus("暂时无法连接设备", Tone.Attention)),
            )
        },
        conversation("connection-reconnecting", "会话重新连接", "设备图标旋转，聊天记录继续可读") {
            PreviewConversation(
                PreviewFixtures.macPeer, PreviewFixtures.completedConversation(),
                initialConnection = conversationConnection(null, false, true, DeviceStatus("正在重新连接", Tone.Neutral)),
            )
        },
        conversation("connection-phone-offline", "手机未联网", "设备图标和输入区说明发送为何不可用") {
            PreviewConversation(
                PreviewFixtures.macPeer, PreviewFixtures.completedConversation(),
                initialConnection = conversationConnection(null, true, false, null),
            )
        },
        conversation("connection-terminal", "会话设备访问受限", "查看设备提示及诊断入口") {
            PreviewConversation(
                PreviewFixtures.macPeer, PreviewFixtures.completedConversation(),
                initialConnection = conversationConnection(DeviceStatus("设备未获授权或授权已撤销", Tone.Negative), false, false, null),
            )
        },
        conversation("guest-disconnected", "客机连接断开", "在最后一轮下方查看客机状态") {
            val state = PreviewFixtures.completedConversation()
            PreviewConversation(PreviewFixtures.macPeer, state.copy(controls = state.controls.copy(guestConnectionLost = true)))
        },
        conversation("send-failure-inline", "会话发送失败", "在最后一轮下方查看发送错误") {
            val state = PreviewFixtures.completedConversation()
            PreviewConversation(PreviewFixtures.macPeer, state.copy(failure = "消息没有发出，请重试。"))
        },
        conversation("accepted-before-echo", "已接纳后执行失败", "原消息等待同步时，仍可编辑并发送下一条") {
            val state = PreviewFixtures.failedConversation()
            PreviewConversation(PreviewFixtures.macPeer, state.copy(
                outgoing = OutgoingMessage("receipt", state.composer.content.copy(text = "请检查刚才的执行结果。"), null, acknowledged = true),
            ))
        },
        conversation("external-turn-release", "其他客户端正在执行", "输入下一条，刷新模拟其他客户端结束本轮，再发送") {
            val state = PreviewFixtures.completedConversation()
            val locked = state.copy(
                runState = RunState.ELSEWHERE,
                controls = state.controls.copy(canSend = false, inputAccess = InputAccess.EXTERNAL_EXECUTION),
            )
            PreviewConversation(PreviewFixtures.macPeer, locked, afterRefresh = {
                it.copy(runState = RunState.IDLE, controls = state.controls)
            })
        },
        conversation("quota-fresh", "上下文与额度", "从会话信息查看上下文、会话限额和提供商额度") {
            previewQuotaConversation(QuotaPreview.FRESH)
        },
        conversation("quota-stale", "额度已过期", "查看上次额度和余额，手动刷新") {
            previewQuotaConversation(QuotaPreview.STALE)
        },
        conversation("quota-failed", "额度读取失败", "查看执行端的登录提示") {
            previewQuotaConversation(QuotaPreview.FAILED)
        },
        conversation("quota-acceptance", "合成账户额度", "验收额度颜色、历史与刷新") {
            previewQuotaConversation(QuotaPreview.ACCEPTANCE)
        },
        conversation("quota-empty", "合成额度空态", "验收执行设备未提供额度") {
            previewQuotaConversation(QuotaPreview.EMPTY)
        },
        conversation("failed-attachment", "失败后仅有附件", "发送附件或移除附件后继续上一轮") {
            PreviewConversation(PreviewFixtures.windowsPeer, PreviewFixtures.failedConversation().run {
                copy(
                    composer = composer.copy(attachments = PreviewFixtures.attachmentSamples().takeLast(1)),
                )
            })
        },
        conversation("failed-long", "会话长错误", "展开键盘，核对错误摘要、完整详情和保留的草稿") {
            val sync = "草稿同步未完成。手机上的文字已保留。\n" +
                "读取执行端的草稿版本时连接中断，恢复连接后可再核对同步结果。"
            val execution = buildString {
                append("子进程启动检查超时。")
                repeat(20) { index -> append("\n第 ${index + 1} 次检查未收到启动完成通知，等待已超时。") }
                append("\n检查结束，已保留本轮输出。")
            }
            PreviewConversation(PreviewFixtures.windowsPeer, PreviewFixtures.failedConversation(execution).run {
                copy(
                    composer = composer.copy(draft = "保留这段输入，再查看完整的错误记录。", failure = sync),
                    failure = sync,
                )
            })
        },
        conversation("failed-queue", "失败轮次与暂停的队列", "核对失败原因，分别继续上一轮或发送队列") {
            PreviewConversation(PreviewFixtures.windowsPeer, PreviewFixtures.failedConversation().run {
                copy(
                    queue = queue.copy(
                        messages = listOf(PreviewFixtures.queuedMessage()),
                        pause = QueuePause.TURN_FAILED,
                    ),
                )
            })
        },
        conversation("queue-delivery-unknown", "队首发送结果未知", "分别试用再次发送、放弃和继续上一轮") {
            PreviewConversation(PreviewFixtures.windowsPeer, PreviewFixtures.failedConversation().run {
                copy(
                    queue = queue.copy(
                        messages = listOf(
                            PreviewFixtures.queuedMessage().copy(id = "cohub-queued:one", text = "核对发布说明。",
                                editContext = null, actions = PreviewFixtures.nativeQueueActions(null)),
                            PreviewFixtures.queuedMessage().copy(editContext = null, operationId = "preview-attempt",
                                deliveryLocked = true, actions = PreviewFixtures.unknownDeliveryActions("preview-attempt")),
                        ),
                        pause = QueuePause.DELIVERY_UNKNOWN,
                    ),
                )
            })
        },
        conversation("new", "新会话", "切换设备、代理与项目，保留输入草稿") {
            PreviewConversation.newSession(it.deviceFilter)
        },
        conversation("new-with-attachment", "有附件的新会话", "验证切换执行设备时的确认、取消和草稿保留") {
            PreviewConversation(
                PreviewFixtures.macPeer,
                PreviewFixtures.newConversationWithAttachment(),
                ConversationTarget.New("claude", null),
            )
        },
        screen("library", "资源库", "浏览资源、调整指令和查看原生修改", PreviewGroup.Sessions) {
            PreviewLibrary(it)
        },
        screen("library-devices", "多设备资源库", "在有内容、空目录和离线设备间切换", PreviewGroup.Sessions) {
            PreviewLibrary(it, multiple = true)
        },
        screen("settings", "设置", "从设置打开外观、连接或设备，再返回设置", PreviewGroup.Settings) { gallery ->
            SettingsScreen(open = { screen ->
                when (screen) {
                    Screen.Appearance -> gallery.open("appearance")
                    is Screen.NetworkSettings -> gallery.open("network")
                    Screen.Devices -> gallery.open("devices")
                    Screen.About -> gallery.open("about")
                    else -> Unit
                }
            }, back = gallery::back)
        },
        screen("about", "关于", "查看版本和许可项", PreviewGroup.Settings) { gallery ->
            AboutScreen(updates = null, back = gallery::back, open = gallery::openLegalDocument)
        },
        screen("appearance", "外观与显示", "调节界面、消息、代码字号与显示密度", PreviewGroup.Settings) {
            PreviewAppearanceScreen(it)
        },
        screen("network", "连接设置", "配置中继模式、访问凭据与查看设施可达状态", PreviewGroup.Settings) {
            PreviewNetworkScreen(it)
        },
        screen("session-browser", "筛选与整理会话", "浏览同名项目、代理、分组和会话操作", PreviewGroup.Sessions) {
            PreviewSessionBrowser(it)
        },
        screen("session-browser-status", "按状态浏览会话", "查看状态分组和运行中会话的停止操作", PreviewGroup.Sessions) {
            PreviewSessionBrowser(it, startWithStatus = true)
        },
        screen("session-browser-search", "会话搜索状态", "查看搜索中、无匹配和失败重试", PreviewGroup.Sessions) {
            PreviewSessionBrowser(it, onlineOnly = true)
        },
        screen("session-browser-many-projects", "项目搜索", "在项目筛选抽屉中查找项目", PreviewGroup.Sessions) {
            PreviewSessionBrowser(it, manyProjects = true)
        },
        screen("session-browser-archive", "已归档会话", "搜索、分页和取消归档", PreviewGroup.Sessions) {
            PreviewSessionBrowser(it, startArchived = true)
        },
    )

    private val byId = scenarios.associateBy { it.id }
    private val aliases = mapOf("list" to "sessions")

    fun find(id: String?): PreviewScenario = byId[aliases[id] ?: id] ?: byId.getValue(HOME)

    private fun screen(
        id: String,
        title: String,
        description: String,
        group: PreviewGroup,
        render: @Composable (PreviewGallery) -> Unit,
    ) = PreviewScenario(id, title, description, group) { PreviewPage(render) }

    private fun conversation(
        id: String,
        title: String,
        description: String,
        open: (PreviewGallery) -> PreviewConversation,
    ) = PreviewScenario(id, title, description, PreviewGroup.Conversation) { gallery ->
        val conversation = open(gallery)
        PreviewPage { conversation.Content(it) }
    }
}

internal class PreviewGallery(
    screen: String?,
    val scope: CoroutineScope,
    val appearance: PreviewAppearance,
    val deviceQuotaDisplay: androidx.compose.runtime.State<app.velune.bindings.application.UsageDisplay>,
) {
    var deviceFilter by mutableStateOf<String?>(null)
    private var pages by mutableStateOf(listOf(PreviewCatalog.find(PreviewCatalog.HOME).page(this)))
    val current: PreviewPage get() = pages.last()
    val canGoBack: Boolean get() = pages.size > 1

    init {
        val initial = PreviewCatalog.find(screen)
        if (initial.id != PreviewCatalog.HOME) open(initial)
    }

    fun open(id: String) = open(PreviewCatalog.find(id))

    fun open(scenario: PreviewScenario) {
        pages = pages + scenario.page(this)
    }

    fun openSession(peer: String, target: ConversationTarget.Existing) {
        openConversation(PreviewConversation(peer, PreviewFixtures.listedConversation(peer, target.conversationId)))
    }

    fun openConversation(conversation: PreviewConversation) {
        pages = pages + PreviewPage { conversation.Content(it) }
    }

    fun openLegalDocument(document: LegalDocument) {
        pages = pages + PreviewPage { LegalDocumentScreen(document, it::back) }
    }

    fun back() {
        if (canGoBack) pages = pages.dropLast(1)
    }
}
