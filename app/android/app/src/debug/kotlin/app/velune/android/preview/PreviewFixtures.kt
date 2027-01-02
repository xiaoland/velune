package app.velune.android.preview

import app.velune.bindings.application.WorkingDirectoryProject
import app.velune.android.BackgroundTasksState
import app.velune.android.ConversationState
import app.velune.android.TurnControls
import app.velune.android.ComposerState
import app.velune.android.TranscriptState
import app.velune.android.DeviceListing
import app.velune.android.DeviceStatus
import app.velune.android.DeviceSummary
import app.velune.android.HarnessLabel
import app.velune.android.RetainedComposerInput
import app.velune.android.Tone
import app.velune.android.TranscriptEntry
import app.velune.bindings.application.ConversationActivityFact
import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerDraftEntry
import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerDraftAction
import app.velune.bindings.application.ComposerDraftSource
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.ConversationActivityStatus
import app.velune.bindings.application.ListedConversation
import app.velune.bindings.application.MessagePayload
import app.velune.bindings.application.PermissionMode
import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.conversation.BackgroundTaskInfo
import app.velune.bindings.conversation.BackgroundTaskList
import app.velune.bindings.conversation.BackgroundTaskOutput
import app.velune.bindings.conversation.BackgroundTaskOutputStatus
import app.velune.bindings.conversation.BackgroundTaskStatus
import app.velune.bindings.conversation.Collaborator
import app.velune.bindings.conversation.ContextPreparation
import app.velune.bindings.conversation.ConversationInitiator
import app.velune.bindings.conversation.ConversationSummary
import app.velune.bindings.conversation.ConversationTitle
import app.velune.bindings.conversation.EditableMessage
import app.velune.bindings.conversation.ApprovalMode
import app.velune.bindings.conversation.InteractionKind
import app.velune.bindings.conversation.AsyncQuestionDelivery
import app.velune.bindings.conversation.InteractionQuestion
import app.velune.bindings.conversation.InteractionReplyAccess
import app.velune.bindings.conversation.InteractionOption
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.ModelSelection
import app.velune.bindings.conversation.QueuePause
import app.velune.bindings.conversation.QueuedMessage
import app.velune.bindings.conversation.QueuedMessageActionReview
import app.velune.bindings.conversation.QueuedMessageActions
import app.velune.bindings.conversation.QueuedMessageEditContext
import app.velune.bindings.conversation.QueuedMessageMoveReview
import app.velune.bindings.conversation.QueueSteerAvailability
import app.velune.bindings.conversation.QueueWait
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.RuntimeFailureKind
import app.velune.bindings.conversation.RuntimeRetry
import app.velune.bindings.conversation.RuntimeInteraction
import app.velune.bindings.conversation.SubAgent
import app.velune.bindings.conversation.ToolState
import app.velune.bindings.conversation.TurnOutcome
import app.velune.bindings.conversation.TurnSettings
import app.velune.bindings.conversation.TurnUsage

internal data class PreviewRuntimeOptions(val models: List<RuntimeModel>, val permissions: List<PermissionMode>)

internal object PreviewFixtures {
    const val macPeer = "mac"
    const val windowsPeer = "win"
    private const val cageProject = "/home/demo/cage/velune"
    private const val macProject = "/Users/demo/Development/velune"
    private const val windowsProject = "C:\\work\\velune"
    private const val blogProject = "/Users/demo/Writing/blog"
    private const val designProject = "/Users/demo/Development/design-system"
    private const val releaseProject = "C:\\work\\release-tools"
    private const val completedId = "c2"
    private const val runningId = "c1"
    private const val failedId = "c4"
    private const val parentId = "claude:release"
    private const val childId = "claude:list-review"
    private const val collaboratorId = "preview-a2a-build-review"
    private val now = System.currentTimeMillis()

    private fun activityFact(
        runtime: String,
        id: String,
        runState: RunState = RunState.RUNNING,
        attentionCount: UInt = 0u,
        parent: String? = null,
        stopTarget: String? = null,
        blocksIdleSubmission: Boolean = false,
        running: Boolean = true,
        resumable: Boolean = false,
    ) = ConversationActivityFact(
        contextRuntimeId = runtime, conversationId = id, runState = runState, parentConversationId = parent,
        needsAttention = attentionCount > 0u, attentionCount = attentionCount, nativeOnlyAttentionCount = 0u,
        running = running, ownRunning = running, backgroundRunning = false,
        blocksIdleSubmission = blocksIdleSubmission, stopTarget = stopTarget,
        canStopBackground = false, resumable = resumable,
    )

    private val harnesses = listOf(
        HarnessLabel("claude", "Claude Code", "claude-code", true, "开发客机（Claude Cage）",
            permissionLabels = mapOf("default" to "默认审批", "acceptEdits" to "自动接受编辑", "plan" to "仅规划"),
            customEnvironmentName = "开发客机"),
        HarnessLabel("codex", "Codex", "codex", true, "被控设备本机",
            permissionLabels = mapOf("workspace" to "工作区写入", "read-only" to "只读")),
        HarnessLabel("pi", "Pi", "pi", true, "构建机（SSH）", customEnvironmentName = "构建机"),
    )
    private val runtimeOptions = mapOf(
        "claude" to PreviewRuntimeOptions(
            listOf(
                model("claude-opus-preview", "Claude Opus", "low", "medium", "high", isDefault = true),
                model("claude-sonnet-preview", "Claude Sonnet", "low", "medium"),
            ),
            listOf(
                PermissionMode("default", "默认审批", "执行命令或修改敏感内容前询问"),
                PermissionMode("acceptEdits", "自动接受编辑", "自动写入文件，终端命令仍需确认"),
                PermissionMode("plan", "仅规划", "只读分析与制定方案"),
            ),
        ),
        "codex" to PreviewRuntimeOptions(
            listOf(
                model("gpt-codex-preview", "GPT Codex", "low", "medium", "high", "xhigh", isDefault = true),
                model("gpt-codex-mini-preview", "GPT Codex Mini", "low", "medium"),
            ),
            listOf(
                PermissionMode("workspace", "工作区写入", "在项目目录内编辑，其他操作需要审批"),
                PermissionMode("read-only", "只读", "只允许读取工作区"),
            ),
        ),
        "pi" to PreviewRuntimeOptions(
            listOf(model("pi-preview", "Pi 示例模型", "low", "high", isDefault = true), model("pi-fast-preview", "Pi 快速模型")),
            listOf(PermissionMode("project", "项目内执行", "允许在当前项目目录执行")),
        ),
    )

    fun runtimeOptions(runtime: String) = runtimeOptions.getValue(runtime)

    private fun model(id: String, name: String, vararg efforts: String, isDefault: Boolean = false) =
        RuntimeModel(ModelSelection.Native(null, id), name, efforts.toList(), isDefault = isDefault)

    val devices = listOf(
        DeviceSummary(macPeer, "工作室 Mac mini", DeviceStatus("已连接，直连 12 ms", Tone.Positive), true),
        DeviceSummary(windowsPeer, "Windows PC", DeviceStatus("已连接，中继 48 ms", Tone.Positive), true),
        DeviceSummary("laptop", "MacBook Air", DeviceStatus("已停用", Tone.Neutral), true, enabled = false),
    )

    private val completedSummary = summary(completedId, "修复 Android 会话列表的滚动抖动", "claude", cageProject, minutesAgo = 2)
    private val runningSummary = summary(runningId, "发布前检查清单", "claude", cageProject, minutesAgo = 1)
    private val failedSummary = summary(failedId, "排查 Windows 子进程控制台窗口", "codex", windowsProject, minutesAgo = 95)
    private val parentSummary = summary(parentId, "Android 发布准备", "claude", cageProject)
    private val childSummary = summary(childId, "检查 Compose 列表键", "claude", cageProject, parent = completedId)
    private val collaboratorSummary = summary(collaboratorId, "核对构建产物", "codex", macProject)

    val listings = listOf(
        devices[0] to DeviceListing(
            directoryRevision = 1,
            conversations = listOf(
                listed(runningSummary, pinned = true),
                listed(completedSummary),
                listed(summary("c3", "为 remote 包补充断线重连文档", "codex", macProject, 18), unread = true),
                listed(summary("c5", "整理博客草稿的图片", "codex", blogProject, 60 * 26)),
                listed(summary("c6", "解释这段正则表达式", "pi", null, 60 * 72)),
            ),
            harnesses = harnesses,
            projectNames = mapOf(cageProject to "velune", macProject to "velune", blogProject to "博客"),
            workingDirectoryProjects = mapOf(
                "claude" to listOf(WorkingDirectoryProject(cageProject, "velune", false, listOf(cageProject))),
                "codex" to listOf(
                    WorkingDirectoryProject(macProject, "velune", false, listOf(macProject)),
                    WorkingDirectoryProject(blogProject, "博客", false, listOf(blogProject)),
                    WorkingDirectoryProject(designProject, "design-system", false, listOf(designProject)),
                ),
                "pi" to listOf(WorkingDirectoryProject("/srv/work/design-system", "design-system", false, listOf("/srv/work/design-system"))),
            ),
            active = mapOf(runningId to activityFact("claude", runningId, attentionCount = 1u, stopTarget = "running-turn", blocksIdleSubmission = true)),
            loaded = true,
            path = "直连 12 ms",
        ),
        devices[1] to DeviceListing(
            directoryRevision = 1,
            conversations = listOf(listed(failedSummary, unread = true, failed = true)),
            harnesses = harnesses.take(2).map { it.copy(environment = "被控设备本机", customEnvironmentName = null) },
            projectNames = mapOf(windowsProject to "velune"),
            workingDirectoryProjects = mapOf(
                "claude" to listOf(
                    WorkingDirectoryProject(windowsProject, "velune", false, listOf(windowsProject)),
                    WorkingDirectoryProject(releaseProject, "release-tools", false, listOf(releaseProject)),
                ),
                "codex" to listOf(WorkingDirectoryProject(windowsProject, "velune", false, listOf(windowsProject))),
            ),
            loaded = true,
            path = "中继 48 ms",
        ),
        devices[2] to DeviceListing(loaded = true, failure = "设备未在线"),
    )
    val emptyListings = listOf(devices[0] to listings[0].second.copy(conversations = emptyList(), active = emptyMap()))
    val statusBrowserListing = devices[0] to listings[0].second.copy(
        conversations = listOf(
            listed(summary("status-approval", "确认发布脚本的执行权限", "claude", macProject, 3), unread = true),
            listed(summary("status-running", "更新 Android 安装说明", "claude", macProject, 1)),
            listed(summary("status-review", "核对列表分页的测试结果", "codex", macProject, 8), unread = true),
            listed(summary("status-read", "整理本周发布计划", "pi", macProject, 20)),
            listed(summary("status-read-2", "检查上次构建回执", "codex", macProject, 45)),
            listed(summary("status-read-3", "合并重复的文档小节", "claude", macProject, 120)),
        ),
        active = mapOf(
            "status-approval" to activityFact("claude", "status-approval", attentionCount = 1u, stopTarget = "approval-turn", blocksIdleSubmission = true),
            "status-running" to activityFact("claude", "status-running", stopTarget = "running-turn", blocksIdleSubmission = true),
            "status-review" to activityFact("codex", "status-review", runState = RunState.IDLE, running = false, resumable = true),
        ),
    )

    fun device(peer: String) = listings.first { it.first.peerId == peer }

    fun listed(summary: ConversationSummary, pinned: Boolean = false, unread: Boolean = false, failed: Boolean = false) =
        ListedConversation(
            conversation = summary,
            nativeId = summary.id,
            agentsUri = null,
            pinned = pinned,
            unread = unread,
            archived = false,
            status = ConversationActivityStatus.READ,
            project = summary.cwd,
            moved = false,
            failed = failed,
            group = null,
        )

    fun summary(id: String, title: String, runtime: String, cwd: String?, minutesAgo: Int = 0, parent: String? = null) =
        ConversationSummary(id = id, title = ConversationTitle.Native(title), updatedAtUnixMs = now - minutesAgo * 60_000L,
            createdAtUnixMs = now - minutesAgo * 60_000L, runtimeId = runtime, cwd = cwd,
            canRename = true, canDelete = true, parentConversationId = parent, nativeReadState = null,
            initiator = if (parent == null) ConversationInitiator.HUMAN else ConversationInitiator.AGENT)

    fun completedConversation(): ConversationState = existing(completedSummary).run {
        copy(
            transcript = transcript.copy(
                entries = completedTurn(
                    "list",
                    "会话列表滚动时会抖一下，帮我看看为什么，顺便修掉。",
                    """
                        找到原因了：列表每次轮询都换了 **key**，导致行被重新创建。

                        1. 用代理和会话 ID 组成稳定的 key
                        2. 只在快照的 cursor 变化时更新列表

                        ```kotlin
                        items(conversations, key = { it.runtimeId + "/" + it.id }) { row ->
                            ConversationRow(row)
                        }
                        ```

                        | 指标 | 修改前 | 修改后 |
                        | --- | --- | --- |
                        | 每次轮询重组 | 42 | 3 |
                        | 掉帧 | 明显 | 无 |
                    """.trimIndent(),
                    work = work("list", blocks = listOf(
                        DeliveredBlock.Reasoning("先看列表的 key 与轮询频率", MessagePayload.Inline("如果 key 不稳定，Compose 会把每一行当作新行。")),
                        tool("read", "Read SessionsScreen.kt", ToolState.COMPLETED, MessagePayload.Inline("import androidx.compose.foundation.lazy.LazyColumn")),
                        tool("build", "Bash ./gradlew :app:assembleDebug", ToolState.FAILED, MessagePayload.Deferred(48_213uL)),
                        tool("edit", "Edit SessionsScreen.kt", ToolState.COMPLETED, MessagePayload.Inline("+ items(conversations, key = { it.runtimeId + \"/\" + it.id })")),
                        tool("retry", "Bash ./gradlew :app:assembleDebug", ToolState.COMPLETED, MessagePayload.Inline("BUILD SUCCESSFUL")),
                    )),
                ),
                editable = mapOf("user:list" to editable("user:list")),
            ),
            controls = controls.copy(canCompact = true),
            composer = composer.copy(attachments = attachmentSamples()),
            backgroundTasks = BackgroundTasksState(list = completedTasks()),
            collaboration = collaboration.copy(subAgents = subAgents(), collaborators = collaborators()),
        )
    }

    fun turnDetailsConversation(): ConversationState = existing(completedSummary).run {
        copy(
            transcript = transcript.copy(
                entries = completedTurn("older", "记下我们确认的版本。", "发布版本已确认。") +
                    completedTurn(
                        "checked", "检查发布配置。", "编译和校验均已通过。",
                        work("checked", blocks = listOf(tool("check", "检查发布清单", ToolState.COMPLETED))).copy(
                            settings = TurnSettings(runtimeId = "codex", model = "GPT Codex", effort = "high", permissionMode = "workspace"),
                            usage = TurnUsage(21_714uL, 12_032uL, 0uL, 1_721uL, 831uL, 23_435uL, 128_000uL, null, emptyList()),
                        ),
                    ) +
                    completedTurn(
                        "brief", "用一句话总结。", "这一版已经可以发布。",
                        TranscriptEntry.Work(
                            "work:brief", emptyList(), 913uL, false, TurnOutcome.COMPLETED,
                            settings = TurnSettings(runtimeId = "claude", model = "Claude Sonnet", permissionMode = "default"),
                            usage = TurnUsage(1_714uL, null, null, 62uL, null, null, null, null, emptyList()),
                        ),
                    ),
            ),
        )
    }

    fun repeatedTurnDetailsConversation(): ConversationState {
        val state = turnDetailsConversation()
        val previous = state.transcript.entries.filterIsInstance<TranscriptEntry.Work>().last()
        return state.copy(
            transcript = state.transcript.copy(
                entries = state.transcript.entries + completedTurn(
                "repeat", "再给一个更短的版本。", "可以发布。",
                previous.copy(key = "work:repeat", durationMs = 451uL, usage = previous.usage?.copy(outputTokens = 17uL)),
            ),
            ),
        )
    }

    fun retainedDraftConversation(): ConversationState = existing(completedSummary).run {
        copy(
            transcript = transcript.copy(entries = completedTurn("drafts", "先检查发布说明。", "可以继续补充安装步骤。")),
            composer = composer.copy(
                draft = "当前草稿：补充安装步骤",
                drafts = listOf("早期草稿：核对发版清单", "保留草稿：整理版本号", "另一台设备留下的草稿：补充验证截图").mapIndexed { index, text ->
                    ComposerDraftEntry("preview-$index", ComposerContextKey.Conversation("preview", "drafts"), ComposerDraftSource.RETAINED, null, null, text, 0L,
                        ComposerDraftAction.BindInput("preview-$index"))
                },
            ),
        )
    }

    fun historyEditConversation(preview: HistoryEditPreview = HistoryEditPreview.DEFAULT): ConversationState = existing(completedSummary).run {
        copy(
            transcript = transcript.copy(
                entries = completedTurn(
                    "edit", "检查发布配置。", "发布配置已核对。",
                    TranscriptEntry.Work(
                        "work:edit", emptyList(), null, false, TurnOutcome.COMPLETED,
                        TurnSettings("claude", "Claude Sonnet", "low", "acceptEdits", ModelSelection.Native(null, "claude-sonnet-preview")),
                    ),
                ).map { entry ->
                    if (preview != HistoryEditPreview.ATTACHMENTS || entry.key != "user:edit" || entry !is TranscriptEntry.Message) entry
                    else entry.copy(message = entry.message.copy(blocks = entry.message.blocks + listOf(
                        DeliveredBlock.File("release-notes.md"), DeliveredBlock.File("build-summary.txt"),
                        DeliveredBlock.File("old-checklist.md"),
                    )))
                } + completedTurn("verify", "继续核对安装流程。", "安装步骤已核对。") +
                    completedTurn("announce", "准备发布说明。", "发布说明已整理。"),
                editable = mapOf("user:edit" to editable("user:edit").copy(
                    inPlace = preview != HistoryEditPreview.FORK_ONLY, followingTurns = 2u,
                )),
            ),
            composer = composer.copy(draft = "普通输入区草稿"),
        )
    }

    fun messageActionsConversation(): ConversationState = historyEditConversation().run {
        val longPrompt = (1..32).joinToString("\n") { "步骤 $it · Check the release notes for Android and macOS." }
        val longReply = (1..36).joinToString("\n") { "回复 $it · The release notes stay readable while the end of the answer moves away." }
        val history = transcript.entries.map { entry ->
            if (entry !is TranscriptEntry.Message) return@map entry
            val message = entry.message
            val sample = when (entry.key) {
                "user:edit" -> message.copy(
                    timestampUnixMs = 1_704_067_200_000L,
                    blocks = listOf(DeliveredBlock.Text(longPrompt), DeliveredBlock.Text("只修改版本号，保留校验记录。")),
                )
                "user:verify" -> message.copy(timestampUnixMs = null, blocks = listOf(DeliveredBlock.File("release.md")))
                "reply:announce" -> message.copy(blocks = listOf(DeliveredBlock.Text(longReply)))
                else -> if (entry.isUser) message.copy(role = MessageRole.CLIENT, blocks = listOf(DeliveredBlock.Text("Read the release notes."))) else return@map entry
            }
            entry.copy(message = sample)
        }
        copy(transcript = transcript.copy(entries = history))
    }

    fun runningConversation(): ConversationState = existing(runningSummary).run {
        copy(
            transcript = transcript.copy(
                entries = completedTurn("release-plan", "先列一下 Android 发版前要做的检查。", "需要检查 debug 构建、真机安装和会话列表。") +
                    textEntry("user:release-run", MessageRole.USER, "顺便跑一下 Android 构建。") +
                    work("release-run", running = true, blocks = listOf(
                        tool("release-build", "Bash ./gradlew :app:assembleDebug", ToolState.RUNNING),
                    )),
            ),
            runState = RunState.RUNNING,
            controls = controls.copy(canSend = false, canCancel = true, canQueue = true, canSteer = true),
            interactions = listOf(approval()),
            backgroundTasks = BackgroundTasksState(list = runningTasks()),
            collaboration = collaboration.copy(
                subAgents = subAgents(),
                canStopSubAgents = true,
                collaborators = collaborators(),
            ),
            queue = queue.copy(messages = listOf(queuedMessage())),
        )
    }

    fun contextWork(compacting: Boolean): ConversationState {
        val head = queuedMessage().takeUnless { compacting }
        return completedConversation().run {
            copy(
                composer = composer.copy(draft = "再检查一次列表滚动。", attachments = emptyList()),
                controls = controls.copy(
                    canSend = false,
                    canCompact = false,
                    canQueue = true,
                    canCancel = true,
                    isCompacting = compacting,
                ),
                queue = queue.copy(
                    messages = listOfNotNull(head),
                    wait = head?.let { QueueWait.CONTEXT_PREPARATION },
                    preparation = head?.let {
                        ContextPreparation(it.id, "preview-work", "codex", isPreparing = true,
                            isDispatching = false, canEditMessage = true, canRetrySummary = false)
                    },
                ),
            )
        }
    }

    fun recoveryConversation(counted: Boolean): ConversationState {
        val retry = if (counted) RuntimeRetry.Waiting(2u, 5u, now + 4_000) else RuntimeRetry.Native
        val recent = DeliveredBlock.RuntimeFailure(
            RuntimeFailureKind.SERVER_OVERLOADED, "执行端暂时无响应。", retry,
        )
        val turn = work("recovery", running = true, blocks = listOf(recent))
        val records = if (counted) {
            val first = DeliveredBlock.RuntimeFailure(RuntimeFailureKind.SERVER_OVERLOADED, "执行端报告服务繁忙。", retry)
            listOf(message("error:earlier", MessageRole.ASSISTANT, listOf(first)).copy(timestampUnixMs = now - 60_000)) + turn.members
        } else turn.members
        return runningConversation().run {
            copy(
                transcript = transcript.copy(
                    entries = listOf(
                        textEntry("user:recovery", MessageRole.USER, "请核对本次构建的发版清单。"),
                        turn.copy(members = records),
                    ),
                ),
                interactions = emptyList(),
                queue = queue.copy(messages = emptyList()),
            )
        }
    }

    fun queueActionsConversation() = runningConversation().run {
        copy(
            interactions = emptyList(),
            composer = composer.copy(draft = "给下一轮补充一条检查意见。"),
            queue = queue.copy(
                messages = listOf(
                    QueuedMessage("queue-check", text = "构建完成后核对 APK 的清单与签名。",
                        attachments = listOf("$cageProject/release-checklist.md", "$cageProject/results.txt", "$cageProject/notes.md"),
                        editContext = QueuedMessageEditContext(1uL, "claude", null, "medium", null)) to QueueSteerAvailability.AVAILABLE,
                    QueuedMessage("queue-notes", text = "用 Codex 整理检查结果和已知问题。", attachments = emptyList(),
                        editContext = QueuedMessageEditContext(1uL, "codex", ModelSelection.Native(null, "gpt-codex-preview"), "high", null)) to QueueSteerAvailability.DIFFERENT_RUNTIME,
                    QueuedMessage("queue-cleanup", text = "列出可以清理的临时构建文件。\n先检查 Gradle 缓存。\n再核对本次生成的安装包。\n记录每项文件的用途和大小。", attachments = emptyList(),
                        editContext = QueuedMessageEditContext(1uL, "claude", null, "low", null)) to QueueSteerAvailability.AVAILABLE,
                ).mapIndexed { index, (message, availability) ->
                    reviewedQueue(message, availability, index, 3, 0)
                },
            ),
        )
    }

    fun pausedQueueActionsConversation() = queueActionsConversation().let { running ->
        running.copy(
            runState = RunState.IDLE,
            controls = running.controls.copy(
                canSend = true,
                canResume = true,
                canCancel = false,
                canQueue = false,
                canSteer = false,
            ),
            collaboration = running.collaboration.copy(canStopSubAgents = false),
            queue = running.queue.copy(
                pause = QueuePause.TURN_STOPPED,
                messages = running.queue.messages.mapIndexed { index, message ->
                    reviewedQueue(message, QueueSteerAvailability.NO_ACTIVE_TURN, index, running.queue.messages.size, 0)
                },
            ),
            transcript = running.transcript.copy(
                entries = running.transcript.entries.filterNot { it is TranscriptEntry.Work && it.running },
            ),
        )
    }

    fun failedConversation(detail: String = "子进程启动检查超时。"): ConversationState = existing(failedSummary).run {
        copy(
            transcript = transcript.copy(
                entries = listOf(
                    textEntry("user:windows", MessageRole.USER, "检查启动子进程时为什么弹出了控制台窗口。"),
                    work("windows", outcome = TurnOutcome.FAILED, blocks = listOf(
                        tool("windows-test", "PowerShell .\\check-process.ps1", ToolState.FAILED,
                            MessagePayload.Inline("WaitForSingleObject: WAIT_TIMEOUT")),
                        DeliveredBlock.RuntimeFailure(RuntimeFailureKind.OTHER, detail, null),
                    )),
                ),
            ),
            runState = RunState.FAILED,
            controls = controls.copy(canResume = true),
        )
    }

    fun withdrawnDrafts(composer: ComposerState, id: String): List<ComposerDraftEntry> {
        val content = composer.content
        if (content.text.isEmpty() && content.attachments.isEmpty()) return composer.drafts
        return composer.drafts + ComposerDraftEntry(
            id, ComposerContextKey.Conversation("preview", "queue"), ComposerDraftSource.RETAINED, null, null,
            content.text.ifEmpty { content.attachments.first().name }, 0L,
            ComposerDraftAction.BindInput(id),
        )
    }

    fun newConversation() = ConversationState(loading = false, composer = ComposerState(ready = true))

    fun asyncQuestionConversation(): ConversationState {
        val id = "async-question-preview"
        val interaction = RuntimeInteraction(
            id,
            InteractionKind.AsyncUserInput(
                listOf(
                    InteractionQuestion(
                        "release-checks",
                        "异步问题：发布前还需要确认什么？",
                        emptyList(),
                        false,
                        defaultText = "已核对变更和回归结果，建议继续。",
                        multiline = true,
                    ),
                ),
                AsyncQuestionDelivery.CONVERSATION_INPUT,
            ),
        )
        return completedConversation().copy(
            interactions = listOf(interaction),
            controls = TurnControls().copy(
                interactionReplies = listOf(
                    InteractionReplyAccess(id, allowed = true, answerInParent = false, reason = "提交后由 Codex 执行"),
                ),
            ),
        )
    }

    fun newConversationWithAttachment() = newConversation().run {
        copy(
            composer = composer.copy(
                draft = "补充发布说明。",
                attachments = listOf(ComposerAttachment("preview-release-notes", "release-notes.md", 64uL)),
            ),
        )
    }

    fun listedConversation(peer: String, id: String): ConversationState = when (id) {
        completedId -> completedConversation()
        runningId -> runningConversation()
        failedId -> failedConversation()
        else -> {
            val item = device(peer).second.conversations.first { it.conversation.id == id }
            val summary = item.conversation
            briefConversation(summary, summary.title.displayText())
        }
    }

    private fun existing(summary: ConversationSummary) = ConversationState(
        conversation = summary,
        loading = false,
        transcript = TranscriptState(canFork = true),
        contextRuntimeId = summary.runtimeId,
        composer = ComposerState(ready = true),
    )

    private fun approval() = RuntimeInteraction(
        "release-build-approval",
        InteractionKind.Approval(
            "允许运行命令？",
            "./gradlew :app:assembleDebug",
            listOf(InteractionOption("allow", "允许"), InteractionOption("always", "本会话都允许"), InteractionOption("deny", "拒绝")),
            ApprovalMode.STANDARD,
        ),
    )

    private fun completedTasks() = BackgroundTaskList(
        listOf(BackgroundTaskInfo("android-tests", "command", "会话列表回归检查", BackgroundTaskStatus.COMPLETED,
            completedId, null, canStop = false, canReadOutput = true)),
        live = true,
        issue = null,
    )

    private fun runningTasks() = BackgroundTaskList(
        listOf(
            BackgroundTaskInfo("debug-build", "command", "Android Debug 构建", BackgroundTaskStatus.RUNNING,
                runningId, null, canStop = true, canReadOutput = true),
            BackgroundTaskInfo("release-lint", "command", "检查发布清单", BackgroundTaskStatus.COMPLETED,
                runningId, null, canStop = false, canReadOutput = true),
        ),
        live = true,
        issue = null,
    )

    fun backgroundOutput(taskId: String) = BackgroundTaskOutput(
        "preview-output/$taskId", taskId, BackgroundTaskOutputStatus.READY,
        text = when (taskId) {
            "android-tests" -> "SessionListTest > stableItemKeys PASSED\nSessionListTest > deviceFilter PASSED"
            "debug-build" -> "> Task :app:compileDebugKotlin\n> Task :app:mergeDebugResources"
            "release-lint" -> "发布清单检查完成\n4 项通过"
            else -> error("缺少后台任务输出样本：$taskId")
        },
        truncated = false,
        issue = null,
    )

    private fun subAgents() = listOf(SubAgent(childId, "检查 Compose 列表键", failed = false))
    private fun collaborators() = listOf(Collaborator(collaboratorId, "核对构建产物", "Codex", contacted = true, contactedBy = true))

    fun linkedListings(state: ConversationState): List<ListedConversation> = listOfNotNull(
        parentSummary.takeIf { state.conversation?.parentConversationId == it.id }?.let { listed(it) },
        childSummary.takeIf { child -> state.collaboration.subAgents.any { it.conversationId == child.id } }?.let { child ->
            listed(child.copy(parentConversationId = state.conversation?.id))
        },
    )

    fun linkedConversation(id: String, sourceId: String?): ConversationState? = when (id) {
        completedId -> completedConversation()
        runningId -> runningConversation()
        parentId -> briefConversation(parentSummary, "汇总 Android 发布准备事项。")
        childId -> briefConversation(childSummary.copy(parentConversationId = sourceId), "检查会话列表是否使用稳定的 key。")
        collaboratorId -> briefConversation(collaboratorSummary, "核对 Debug APK 和构建产物清单。")
        else -> null
    }

    fun activeSubAgents(state: ConversationState) = if (state.collaboration.canStopSubAgents) {
        state.collaboration.subAgents.associate { it.conversationId to activityFact("claude", it.conversationId) }
    } else emptyMap()

    private fun briefConversation(summary: ConversationSummary, prompt: String) = existing(summary).run {
        copy(
            transcript = transcript.copy(entries = completedTurn(summary.id, prompt, "检查完成，结果已汇总到对应的会话。")),
        )
    }

    fun attachmentSamples() = listOf(
        ComposerAttachment("preview-image", "scroll-trace.png", 18_420uL),
        ComposerAttachment("preview-log", "compose-recomposition.txt", 2_140uL),
    )

    private fun actionReview(
        enabled: Boolean,
        revision: ULong? = null,
        operationId: String? = null,
        reason: String? = null,
    ) = QueuedMessageActionReview(
        enabled = enabled,
        disabledReason = if (enabled) null else reason ?: "此操作当前不可用",
        expectedRevision = revision,
        operationId = operationId,
    )

    private fun moveReview(rowIndex: UInt, operationIndex: UInt, revision: ULong) = QueuedMessageMoveReview(
        rowIndex = rowIndex,
        operationIndex = operationIndex,
        expectedRevision = revision,
        enabled = true,
        disabledReason = null,
    )

    private fun steerIssue(availability: QueueSteerAvailability?, pendingSteer: Boolean) = when {
        pendingSteer -> "已安排插入本轮，正在等待当前工具调用结束"
        availability == QueueSteerAvailability.AVAILABLE -> null
        availability == QueueSteerAvailability.PREPARING_CONTEXT -> "正在准备接续，暂不能插入消息"
        availability == QueueSteerAvailability.INPUT_UNAVAILABLE -> "当前会话不能插入消息"
        availability == QueueSteerAvailability.NATIVE_UNSUPPORTED -> "此运行时不支持插入消息"
        availability == QueueSteerAvailability.DIFFERENT_RUNTIME -> "当前轮次不能切换运行时，请排队发送此消息"
        availability == QueueSteerAvailability.PERMISSION_UNAVAILABLE -> "本轮无法使用这条消息的权限模式"
        else -> "当前没有运行中的轮次，请直接发送"
    }

    fun nativeQueueActions(availability: QueueSteerAvailability?, pendingSteer: Boolean = false) = QueuedMessageActions(
        edit = actionReview(false, reason = "Cohub 排队消息由服务端排序，可删除或插入当前轮次"),
        withdraw = actionReview(false, reason = "Cohub 排队消息由服务端排序，可删除或插入当前轮次"),
        remove = actionReview(true),
        steer = actionReview(availability == QueueSteerAvailability.AVAILABLE && !pendingSteer,
            reason = steerIssue(availability, pendingSteer)),
        retryUnknown = actionReview(false),
        discardUnknown = actionReview(false),
        moves = emptyList(),
    )

    fun unknownDeliveryActions(operationId: String) = QueuedMessageActions(
        edit = actionReview(false, reason = "此排队消息正在确认或需要核对发送结果"),
        withdraw = actionReview(false, reason = "此排队消息正在确认或需要核对发送结果"),
        remove = actionReview(false, reason = "此排队消息正在确认或需要核对发送结果"),
        steer = actionReview(false, reason = "请等待当前发送确认，或先处理结果未知的消息"),
        retryUnknown = actionReview(true, operationId = operationId),
        discardUnknown = actionReview(true, operationId = operationId),
        moves = emptyList(),
    )

    fun reviewedQueue(
        message: QueuedMessage,
        availability: QueueSteerAvailability?,
        rowIndex: Int,
        rowCount: Int,
        firstLocalIndex: Int,
    ): QueuedMessage {
        val revision = message.editContext?.revision ?: return message.copy(
            actions = nativeQueueActions(availability, message.pendingSteer),
        )
        val editable = !message.deliveryLocked
        val moves = if (!editable) emptyList() else (firstLocalIndex until rowCount).filter { it != rowIndex }.map { target ->
            moveReview(target.toUInt(), (target - firstLocalIndex).toUInt(), revision)
        }
        val lockedReason = "此排队消息正在确认或需要核对发送结果"
        return message.copy(
            actions = QueuedMessageActions(
                edit = actionReview(editable, revision, reason = lockedReason),
                withdraw = actionReview(editable, revision, reason = lockedReason),
                remove = actionReview(editable, revision, reason = lockedReason),
                steer = actionReview(editable && availability == QueueSteerAvailability.AVAILABLE && !message.pendingSteer,
                    revision, reason = if (editable) steerIssue(availability, message.pendingSteer) else lockedReason),
                retryUnknown = actionReview(false),
                discardUnknown = actionReview(false),
                moves = moves,
            ),
        )
    }

    fun reviewedQueueList(
        messages: List<QueuedMessage>,
        availability: (QueuedMessage) -> QueueSteerAvailability?,
    ): List<QueuedMessage> {
        val firstLocal = messages.indexOfFirst { it.editContext != null }.let { if (it < 0) messages.size else it }
        return messages.mapIndexed { index, item ->
            reviewedQueue(item, availability(item), index, messages.size, firstLocal)
        }
    }

    fun queuedMessage() = reviewedQueue(
        QueuedMessage("preview-queue", text = "构建结束后整理检查结果。",
            attachments = listOf("$cageProject/release-checklist.md"),
            editContext = QueuedMessageEditContext(1uL, "claude", null, "medium", null)),
        QueueSteerAvailability.AVAILABLE, 0, 1, 0,
    )

    fun editable(id: String) = EditableMessage(id, inPlace = true, deleteOnly = false, deleteFollowing = false, revision = "preview/$id")

    fun deferredBuildOutput() = MessagePayload.Inline("构建首次失败：无法解析列表项的 key。修正后重试通过。")

    fun textEntry(id: String, role: MessageRole, text: String, forkUserMessageId: String? = null) =
        TranscriptEntry.Message(id, message(id, role, listOf(DeliveredBlock.Text(text))), forkUserMessageId)

    fun completedTurn(id: String, prompt: String, reply: String, work: TranscriptEntry.Work? = null) = listOfNotNull(
        textEntry("user:$id", MessageRole.USER, prompt),
        work?.copy(replyMessageId = "reply:$id"),
        textEntry("reply:$id", MessageRole.ASSISTANT, reply, forkUserMessageId = "user:$id"),
    )

    private fun work(id: String, running: Boolean = false, outcome: TurnOutcome? = null, blocks: List<DeliveredBlock>) =
        TranscriptEntry.Work("work:$id", listOf(message("work-message:$id", MessageRole.ASSISTANT, blocks)),
            durationMs = 83_000uL.takeUnless { running }, running = running, outcome = outcome ?: TurnOutcome.COMPLETED.takeUnless { running })

    private fun message(id: String, role: MessageRole, blocks: List<DeliveredBlock>) =
        DeliveredMessage(1uL, true, id, role, now, blocks)

    private fun tool(id: String, title: String, state: ToolState, output: MessagePayload? = null) =
        DeliveredBlock.Tool(id, title, state, output, null)
}
