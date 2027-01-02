#if VELUNE_DEV_CHECKS
import AppKit
import Combine
import VeluneBindings

extension ConversationStore {
    static func checkInteractionDraftLifetime(_ inspect: (ConversationWindowModel, String) -> Void) {
        let device = DeviceStore.preview()
        var value = device.previewSnapshots["sample-0"]!
        let request = RuntimeInteraction(id: "draft-lifetime", kind: .asyncUserInput(questions: [
            InteractionQuestion(id: "choice", text: "选择接下来的一步", options: [InteractionOption(id: "a", label: "检查界面"), InteractionOption(id: "b", label: "核对数据")], secret: false),
            InteractionQuestion(id: "text", text: "需要保留的约束", options: [], secret: false, defaultText: "默认正文", multiline: true)
        ], delivery: .conversationInput))
        value.pendingInteractions = [request]
        value.followUp.interactionReplies = [InteractionReplyAccess(interactionId: request.id, allowed: true, answerInParent: false, reason: nil)]
        device.keepPreviewSnapshot(value)
        let window = ConversationWindowModel(application: device, kind: .workspace)
        let source = window.focused
        let store = source.store
        store.selectConversation(id: value.conversation.id)
        window.tools.move(.composer, to: .builtIn)
        inspect(window, "initial")
        let draft = store.interactionDraft(for: request)
        draft.selectedOptions["choice"] = ["a"]
        draft.values["text"] = "切换标签后仍保留的回答\n第二行"
        draft.page = 1
        inspect(window, "edited")
        window.openInNewTab(window.application.address(of: "sample-1"))
        inspect(window, "other-tab")
        window.selectTab(source.id)
        inspect(window, "returned")
        precondition(store.interactionDraft(for: request) === draft && draft.page == 1 && draft.selectedOptions["choice"] == ["a"])
        store.selectConversation(id: "sample-1")
        inspect(window, "other-context")
        store.selectConversation(id: value.conversation.id)
        inspect(window, "context-returned")
        precondition(store.interactionDraft(for: request) === draft && draft.page == 1)
        let key = InteractionDraftKey(conversationID: value.conversation.id, interactionID: request.id)
        store.checkAccess.interactionReplyFailures[key] = "连接暂时不可用，已保留回答。"
        store.selectConversation(id: "sample-1")
        precondition(store.interactionReplyFailure(request.id) == nil, "回答错误不能串到其他会话")
        store.selectConversation(id: value.conversation.id)
        precondition(store.interactionReplyFailure(request.id) != nil, "返回会话应保留该请求的错误")
        inspect(window, "failed")
        precondition(store.interactionDraft(for: request) === draft && draft.values["text"]?.hasPrefix("切换标签") == true)
        value.pendingInteractions = []
        value.followUp.interactionReplies = []
        store.checkAccess.apply(value)
        inspect(window, "resolved")
        precondition(store.checkAccess.interactionDrafts.isEmpty && store.checkAccess.interactionReplyFailures.isEmpty, "已完成/忽略/失效的问题应清理内存草稿：drafts=\(store.checkAccess.interactionDrafts.keys) pending=\(store.pendingInteractions.map(\.id)) failures=\(store.checkAccess.interactionReplyFailures)")
        precondition(draft.values.isEmpty && draft.selectedOptions.isEmpty && draft.otherAnswers.isEmpty && draft.page == 0, "已移除的草稿引用也应清除回答")
        value.pendingInteractions = [request]
        value.followUp.interactionReplies = [InteractionReplyAccess(interactionId: request.id, allowed: true, answerInParent: false, reason: nil)]
        store.checkAccess.apply(value)
        let deletedDraft = store.interactionDraft(for: request)
        deletedDraft.values["text"] = "删除会话时应清理的私有回答"
        store.checkAccess.interactionReplyFailures[key] = "仅属于被删除会话的错误"
        store.checkAccess.resetProjection()
        inspect(window, "deleted")
        precondition(store.checkAccess.interactionDrafts.isEmpty && store.checkAccess.interactionReplyFailures.isEmpty && deletedDraft.values.isEmpty, "删除/缺失会话应清理回答及错误")
    }
    static func checkInteractionVisualBusy(_ store: ConversationStore, _ busy: Bool, replying: Bool = true) {
        precondition(store.isPreview, "视觉检查只能使用合成预览")
        store.checkAccess.isLoading = busy
        if busy, replying, let conversationID = store.loadedConversationID, let request = store.pendingInteractions.first {
            store.checkAccess.interactionReplyInFlight = (InteractionDraftKey(conversationID: conversationID, interactionID: request.id), "正在提交回答", UUID(), request)
            store.checkAccess.replyAttempt = store.checkAccess.interactionReplyInFlight?.attempt
        } else {
            store.checkAccess.interactionReplyInFlight = nil
            store.checkAccess.replyAttempt = nil
        }
    }
    static func checkInteractionVisualFailure(_ store: ConversationStore, _ id: String, _ detail: String) {
        precondition(store.isPreview)
        guard let conversationID = store.loadedConversationID else { return }
        store.checkAccess.interactionReplyFailures[InteractionDraftKey(conversationID: conversationID, interactionID: id)] = detail
    }
}

extension ConversationStore {
    static func checkColdOpeningRetryLifecycle(home: URL) {
        func note(_ value: String) { FileHandle.standardError.write(Data((value + "\n").utf8)) }
        func wait(_ condition: () -> Bool) {
            let deadline = Date().addingTimeInterval(5)
            while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
            precondition(condition(), "冷打开生命周期检查超时")
        }
        let sample = DeviceStore.preview().previewSnapshots["sample-2"]!
        let transport = Transport(stateDirectory: home.appendingPathComponent("cold-opening-queue"), resourcesDirectory: Bundle.main.resourceURL!)
        let store = ConversationStore(device: DeviceStore(transport: transport))
        store.checkAccess.started = true
        store.checkAccess.unopenedConversationID = sample.conversation.id
        store.checkAccess.selectedConversationID = sample.conversation.id
        let pendingHistory = TransportError.operation("openConversation", .diagnostic(failureClass: .busy, detail: "可以重试历史读取", code: "history_read_pending", phase: "read", operationID: "synthetic", userFacing: UserFacing(title: LocalizedText(template: "读取会话", args: []), explanation: LocalizedText(template: "可以重试", args: []), recovery: [.retry])))
        store.checkAccess.noteOpeningFailure(pendingHistory)
        precondition(store.checkAccess.snapshot == nil && store.isOpeningConversation && store.coldOpeningProblem != nil && store.canRetryFailedOpening)
        precondition(store.retriesOpeningQuietly && store.presentedOpeningProblem == nil &&
                     store.openingTargetIssue == "正在打开目标会话", "自动重试期间正文与输入区均显示加载")
        precondition(store.checkAccess.takeOpeningRetry() == nil && store.checkAccess.openingRetry.failures == 1,
                     "暂态失败不能在下一个通知中立即热重试")
        wait { store.checkAccess.openingRetry.ready }
        store.checkAccess.isLoading = true
        precondition(store.checkAccess.takeOpeningRetry() == nil)
        store.checkAccess.isLoading = false
        store.checkAccess.linkedConversationRequest = UUID()
        precondition(store.checkAccess.takeOpeningRetry() == nil, "在途lookup不能被重试取代")
        store.checkAccess.abandonLinkedConversationLookup()
        precondition(store.checkAccess.takeOpeningRetry() == sample.conversation.id && store.checkAccess.takeOpeningRetry() == nil,
                     "snapshot尚不存在时仍应取出原目标，而且只取一次")
        store.checkAccess.noteOpeningFailure(pendingHistory)
        precondition(store.checkAccess.openingRetry.failures == 2 && !store.checkAccess.openingRetry.ready)
        store.checkAccess.apply(sample)
        precondition(store.loadedConversationID == sample.conversation.id && !store.checkAccess.openingNeedsRetry && store.checkAccess.unopenedConversationID == nil)
        precondition(store.transcript.rows.map(\.message) == sample.messages)
        note("PASS cold open: typed temporary failure retains destination; backoff, loading/lookup dedup, single retry admission, second failure backoff and successful original transcript")

        for error in [TransportError.closed, .quitting, .rejected("synthetic missing"),
                      .diagnostic(failureClass: .defect, detail: "synthetic invalid history", code: "invalid_history", phase: "read", operationID: "", userFacing: nil)] {
            store.checkAccess.resetProjection()
            store.checkAccess.unopenedConversationID = sample.conversation.id
            store.checkAccess.noteOpeningFailure(error)
            precondition(!store.checkAccess.openingNeedsRetry && store.openingFailure != nil && store.checkAccess.takeOpeningRetry() == nil)
            precondition(store.presentedOpeningProblem != nil && store.openingTargetIssue == "会话未打开，暂时无法发送",
                         "正文已显示失败时，输入区不能继续提示正在打开")
        }
        store.checkAccess.noteOpeningFailure(pendingHistory)
        store.checkAccess.offListConversations = [sample.conversation]
        store.selectConversation(id: sample.conversation.id + "-other")
        precondition(store.checkAccess.unopenedConversationID == nil && !store.checkAccess.openingNeedsRetry,
                     "切换目的地必须撤销旧重试，即使新目的地尚未读到列表")
        store.checkAccess.unopenedConversationID = sample.conversation.id
        store.checkAccess.noteOpeningFailure(pendingHistory)
        let lookup = UUID()
        store.checkAccess.linkedConversationRequest = lookup
        store.checkAccess.finishLinkedConversationLookup(.success(nil), id: sample.conversation.id, move: .new, request: lookup)
        precondition(store.checkAccess.unopenedConversationID == nil && !store.checkAccess.openingNeedsRetry && store.openingFailure != nil)
        note("PASS permanent failures and missing lookup stop retries; navigation cannot return to the abandoned destination")

        store.checkAccess.unopenedConversationID = sample.conversation.id
        store.checkAccess.noteOpeningFailure(TransportError.diagnostic(failureClass: .defect, detail: "synthetic read error",
                                                          code: "provider_read", phase: "native_read", operationID: "synthetic-read", userFacing: nil))
        precondition(store.coldOpeningProblem?.detail == "synthetic read error"
                     && store.coldOpeningProblem?.operationID == "synthetic-read" && store.canRetryFailedOpening,
                     "冷打开失败时，正文必须保留诊断和原会话的重试入口")

        let manual = ConversationStore(device: DeviceStore(transport: transport))
        manual.checkAccess.offListConversations = [sample.conversation]
        manual.selectConversation(id: sample.conversation.id)
        precondition(manual.checkAccess.isLoading && manual.checkAccess.unopenedConversationID == sample.conversation.id,
                     "空Tab从列表首次打开也必须登记目标，不能只照顾start(.open)种子")
        manual.close()
        wait { !manual.checkAccess.isLoading }
        let linked = ConversationStore(device: DeviceStore(transport: transport))
        linked.openLinkedConversation(id: "synthetic-off-list")
        precondition(linked.checkAccess.unopenedConversationID == "synthetic-off-list" && linked.checkAccess.linkedConversationRequest != nil)
        linked.close()
        precondition(linked.checkAccess.unopenedConversationID == nil && linked.checkAccess.linkedConversationRequest == nil)
        note("PASS manual first opens: listed and off-list link destinations are remembered before their asynchronous read; closure cancels both")

        let closing = ConversationStore(device: DeviceStore(transport: transport))
        closing.checkAccess.started = true
        closing.checkAccess.unopenedConversationID = sample.conversation.id
        closing.checkAccess.noteOpeningFailure(pendingHistory)
        let release = DispatchSemaphore(value: 0)
        var applied = false
        closing.checkAccess.enqueue({
            _ = release.wait(timeout: .now() + 5)
            return true
        }, onFailure: { _ in preconditionFailure("synthetic operation cannot fail") }) { _ in applied = true }
        precondition(closing.checkAccess.isLoading)
        let beforeClose = closing.checkAccess.generation
        closing.close()
        release.signal()
        wait { !closing.checkAccess.isLoading }
        precondition(!applied && closing.checkAccess.generation != beforeClose && !closing.checkAccess.openingNeedsRetry && closing.checkAccess.takeOpeningRetry() == nil)
        note("PASS close: queued successful completion is discarded and no retry survives tab closure")

        let finish = DispatchSemaphore(value: 0)
        var ephemeral: ConversationStore? = ConversationStore(device: store.device)
        let isReleased = { [weak ephemeral] in ephemeral == nil }
        var receipts = 0
        ephemeral!.checkAccess.enqueue({
            guard finish.wait(timeout: .now() + 5) == .success else { throw TransportError.unavailable }
            return true
        }, consumeReceipt: { result in
            precondition((try? result.get()) == true)
            receipts += 1
        }) { _ in preconditionFailure("标签释放后不能应用旧视图结果") }
        ephemeral!.close()
        ephemeral = nil
        wait(isReleased)
        finish.signal()
        wait { receipts == 1 }
        note("PASS admission: releasing the last tab owner preserves the accepted operation’s receipt")
    }

    static func inspectEditorVisualStates(_ inspect: (ConversationWindowModel, MessageEditingSession, String) -> Void) {
        let matrix = CommandLine.arguments.contains("--editor-visual-matrix") || CommandLine.arguments.contains("--experience-message-editor-offscreen")
        let requested = CommandLine.arguments.first(where: { $0.hasPrefix("--editor-visual-state=") }).map { String($0.dropFirst("--editor-visual-state=".count)) }
        for state in ["empty", "long", "failed", "missing-model", "missing-runtime", "fork-only", "legacy-model", "legacy-model-loading", "legacy-model-missing", "catalog-loading", "busy", "failure", "failure-target-changed", "placement", "history-changed", "long-floating", "busy-floating", "failure-floating"] {
            if let requested { if state != requested { continue } }
            else if !matrix, state != "long", state != "failed" { continue }
            let device = DeviceStore.preview()
            let workspace = ConversationWindowModel(application: device, kind: .workspace)
            let source = workspace.focused.store
            var value = device.previewSnapshots["sample-0"]!
            let message = value.messages.first(where: { $0.role == .user })!
            let legacy = state.hasPrefix("legacy-model")
            let selection: ModelSelection = legacy ? .managed(modelRecordKey: "synthetic-editor-route")
                : .native(providerId: "sample", modelId: "visual-editor-model")
            let recordedModel = legacy ? "GPT-6.1-Sol（ChatGPT1）" : "visual-editor-model"
            value.transcriptTurns = [.init(id: "editor-turn", userMessageId: message.id, segments: [TranscriptSegment(id: "editor-turn", workMessageIds: [], workSteps: [], workStatus: [], live: nil, reply: nil, isRunning: false, showsTurnDetails: true)], durationMs: nil, isRunning: false, canFork: false, settings: .init(runtimeId: value.contextRuntimeID, model: recordedModel, modelSelection: legacy ? nil : selection), usage: nil)]
            device.keepPreviewSnapshot(value)
            source.checkAccess.isDraft = false
            source.checkAccess.apply(value)
            let original = MessageEdit.Source.fixture(device: device, snapshot: value, message: message,
                                              allowsReplacement: state != "fork-only")
            let session = MessageEditingSession(source: original, presentation: state.hasSuffix("floating") ? .floating : .sheet)
            session.start()
            let store = session.store
            if state == "failed" { store.checkAccess.seedModelCatalog(.failed("模型目录读取失败（合成错误）。请重新读取模型后重试。"), runtimeID: value.contextRuntimeID) }
            else { store.checkAccess.seedModelCatalog(.ready([.init(selection: selection, name: "视觉验收长模型 " + String(repeating: "Very Long Model Name ", count: 10), reasoningEfforts: ["low", "medium", "high"])]), runtimeID: value.contextRuntimeID) }
            store.checkAccess.refreshNextTurn()
            if legacy {
                store.checkAccess.seedModelCatalog(.loading, runtimeID: value.contextRuntimeID)
                precondition(session.next?.chosenModelUnavailable == false, "目录加载不能被判成模型不可用")
                precondition(session.next?.canStart == true, "目录加载期间允许提交")
                store.checkAccess.seedModelCatalog(.ready([.init(selection: selection, name: recordedModel, reasoningEfforts: [])]), runtimeID: value.contextRuntimeID)
                precondition(session.next?.model == nil && session.next?.canStart == true && session.next?.chosenModelUnavailable == false
                             && session.target.recordedModelName == recordedModel,
                             "历史只有显示名时应保留记录名称并沿用当前设置，不按名称猜测模型")
                if state == "legacy-model-loading" {
                    store.checkAccess.seedModelCatalog(.loading, runtimeID: value.contextRuntimeID)
                    let context = ComposerContext(tab: session.tab, model: session.editor, editingTarget: session.target)
                    precondition(context.selectedModelName == recordedModel && !context.chosenModelUnavailable,
                                 "确认原消息模型期间应保留记录名称，不能声称默认模型或不可用")
                }
                if state == "legacy-model-missing" {
                    store.checkAccess.seedModelCatalog(.ready([]), runtimeID: value.contextRuntimeID)
                    precondition(session.next?.canStart == true, "无法恢复历史模型时沿用当前设置")
                }
            }
            if state == "catalog-loading" {
                let chosen = ModelSelection.native(providerId: "sample", modelId: "user-selected-model")
                session.target.chooseModel(chosen)
                store.checkAccess.seedModelCatalog(.loading, runtimeID: value.contextRuntimeID)
                precondition(session.next?.choice.model == chosen && session.next?.chosenModelUnavailable == false,
                             "异步目录准备必须保留用户选择，loading不能判不可用")
            }
            if state == "empty" {
                session.editor.receiveDraft(.init(text: "", attachments: []))
                precondition(session.editor.isEmpty)
            }
            if state.hasPrefix("long") {
                let text = String(repeating: "长正文保持原生字体与内边距，增长到上限后滚动。\n", count: 30)
                session.editor.receiveDraft(.init(text: text, attachments: []))
                precondition(session.editor.submission == text)
            }
            if state == "missing-model" {
                let other = ModelSelection.native(providerId: "sample", modelId: "visual-removed-model")
                store.checkAccess.seedModelCatalog(.ready([.init(selection: other, name: "即将移除的模型", reasoningEfforts: [])]), runtimeID: value.contextRuntimeID)
                session.target.chooseModel(other)
                precondition(session.choices.choices[value.contextRuntimeID]?.model == other)
                store.checkAccess.seedModelCatalog(.ready([]), runtimeID: value.contextRuntimeID)
                precondition(session.next?.chosenModelUnavailable == true)
            }
            if state == "missing-runtime" {
                precondition(session.next != nil)
                device.deleteRuntimeInstance(id: value.contextRuntimeID)
                precondition(session.next == nil, "Removed runtimes must not resolve an editor execution target")
                precondition(!session.canSubmit)
            }
            session.prepareVisualCheckState(state)
            if state == "failure-target-changed" {
                precondition(session.historyNotice != nil && session.failure != nil)
                precondition(session.noticeText == session.failure && session.noticeHelp == session.failure,
                             "回退后目标变化不能遮住尚未发送的真实失败详情")
            }
            inspect(workspace, session, state)
        }
    }

    static func inspectQueuedEditor(_ inspect: (ConversationWindowModel, QueuedMessage, (QueuedMessage?, ContextPreparation?, Bool) -> Void, (RuntimeModelCatalog?) -> Void) -> Void) {
        let window = ConversationWindowModel(application: DeviceStore.preview(), kind: .workspace)
        let store = window.focused.store
        var snapshot = store.device.previewSnapshots["sample-0"]!
        let runtimeID = snapshot.contextRuntimeID
        var message = QueuedMessage(id: "synthetic-queue", submissionId: "synthetic-submission", text: "补充验收记录并保留附件。",
                                    attachments: ["/synthetic-host/notes.md"],
                                    editContext: .init(revision: 3, runtimeId: runtimeID,
                                                       selection: .native(providerId: "sample", modelId: "sample-native"),
                                                       effort: "medium", permissionMode: nil))
        message.actions.edit = .init(enabled: true, expectedRevision: 3)
        store.checkAccess.isDraft = false
        snapshot.followUp = .init()
        snapshot.followUp.queue = [message]
        snapshot.followUp.paused = .turnStopped
        store.checkAccess.apply(snapshot)
        store.loadModelCatalog(runtimeID: runtimeID)
        inspect(window, message, { item, preparation, busy in
            snapshot.followUp.queue = item.map { [$0] } ?? []
            snapshot.followUp.contextPreparation = preparation
            store.checkAccess.apply(snapshot)
            store.checkAccess.holdQueueEdit(busy)
        }, { store.checkAccess.seedModelCatalog($0, runtimeID: runtimeID) })
    }

    static func inspectComposerVisualStates(_ inspect: (ConversationWindowModel, String, ConversationSnapshot) -> Void) {
        let window = ConversationWindowModel(application: DeviceStore.preview(), kind: .workspace)
        let store = window.focused.store
        let base = store.device.previewSnapshots["sample-0"]!
        for name in ["idle", "running", "compacting", "queue", "paused", "background", "external", "child", "compacted", "model-missing", "model-failed"] {
            var value = base
            value.conversation.title = "较长会话标题：检查标签截断后完整标题仍可查看，Composer 视觉验收"
            value.followUp = .init()
            value.runState = .idle
            value.actions = .init(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true)
            if ["running", "compacting", "queue", "paused", "background"].contains(name) {
                value.followUp.canQueue = true
                value.followUp.queue = (0..<5).map { .init(id: "visual-\($0)", text: "排队消息 \($0)：" + String(repeating: "较长的内容用于检查截断与布局。", count: 8), attachments: $0 == 1 ? ["/tmp/synthetic-attachment.md"] : []) }
            }
            if ["running", "queue", "child"].contains(name) { value.runState = .running; value.actions.canCancel = true; value.stopTarget = "visual-turn" }
            if name == "compacting" { value.followUp.isCompacting = true }
            if name == "paused" { value.followUp.paused = .sendFailed }
            if name == "background" { value.followUp.waiting = .subAgents; value.followUp.canStopSubAgents = true }
            if name == "external" { value.runState = .elsewhere; value.actions.inputAccess = .readOnly; value.actions.canSend = false }
            if name == "child" { value.conversation.parentConversationID = "synthetic-parent"; value.actions.inputAccess = .readOnly; value.actions.canSend = false }
            value.usage.contextTokens = name == "compacted" ? 12_000 : 150_000
            value.usage.contextWindow = 200_000
            if name == "compacted" || name == "child" {
                value.messages = [.init(id: "parent-input", role: .user, blocks: [.text(text: "父 Agent 指令：核对这份设计并指出遗漏。")])]
                if name == "compacted" {
                    value.messages += [.init(id: "compact-notice", role: .client, blocks: [.text(text: "上下文已压缩")]), .init(id: "after-compact", role: .assistant, blocks: [.text(text: "压缩后继续核对，之前的用户消息仍保留。")])]
                }
                value.transcriptTurns = []
                value.transcriptItems = value.messages.map { .message(id: $0.id, messageId: $0.id) }
                value.transcriptMessageIdentities = value.messages.map { .init(id: $0.id, messageId: $0.id) }
            }
            store.checkAccess.isDraft = false
            store.checkAccess.apply(value)
            if name == "model-failed" {
                ComposerContext(tab: window.focused, model: window.composer(for: window.focused)).selectModel(nil)
                store.checkAccess.seedModelCatalog(.failed("无法读取模型目录（合成失败），请重试。"), runtimeID: value.contextRuntimeID)
                store.checkAccess.refreshNextTurn()
            }
            if name == "model-missing" {
                let selection = ModelSelection.native(providerId: "sample", modelId: "synthetic-retired-model")
                store.checkAccess.seedModelCatalog(.ready([.init(selection: selection, name: String(repeating: "Long model name ", count: 8), reasoningEfforts: [])]), runtimeID: value.contextRuntimeID)
                store.checkAccess.refreshNextTurn()
                ComposerContext(tab: window.focused, model: window.composer(for: window.focused)).selectModel(selection)
                precondition(store.nextTurn?.choice.model == selection, "Must select an actually offered model before removal")
                store.checkAccess.seedModelCatalog(.ready([]), runtimeID: value.contextRuntimeID)
                store.checkAccess.refreshNextTurn()
                precondition(store.nextTurn?.chosenModelUnavailable == true, "Removed selected model must retain unavailable state")
            }
            inspect(window, name, value)
        }
    }

    static func checkSubAgentControls(_ inspect: (ConversationWindowModel, Bool) -> Void) {
        let device = DeviceStore.preview()
        let window = ConversationWindowModel(application: device, kind: .workspace)
        let store = window.focused.store
        var parent = device.previewSnapshots["sample-0"]!
        parent.runState = .idle
        parent.actions.canCancel = false
        parent.followUp.canStopSubAgents = true
        parent.subAgents = [.init(conversationId: "synthetic-pi-child", title: "Pi advisor", failed: false)]
        parent.collaborators = []
        store.checkAccess.isDraft = false
        store.checkAccess.apply(parent)
        precondition(store.hasLinkedAgents && LinkedAgent.all(of: store).contains { $0.id == "synthetic-pi-child" })
        precondition(!store.canCancel)
        inspect(window, false)

        var readOnlyParent = parent
        readOnlyParent.actions.inputAccess = .readOnly
        readOnlyParent.actions.canSend = false
        store.checkAccess.apply(readOnlyParent)
        let readOnlyContext = ComposerContext(tab: window.focused, model: window.composer(for: window.focused))
        precondition(readOnlyContext.inputEditable && readOnlyContext.allowsAttachments &&
                     readOnlyContext.executionChoicesEditable && readOnlyContext.canSwitchModel,
                     "只读的普通会话仍可编辑草稿、附件和下一轮配置")
        precondition(!readOnlyContext.submission().canSubmitDraft)
        inspect(window, false)
        store.checkAccess.apply(parent)
        store.selectComposerRuntime("sample-review")
        var child = parent
        child.conversation = Conversation(id: "synthetic-pi-child", title: "Pi advisor", updatedAtUnixMs: nil,
            runtimeID: parent.conversation.runtimeID, cwd: parent.conversation.cwd,
            parentConversationID: parent.conversation.id)
        child.subAgents = []
        child.followUp = .init()
        child.actions.inputAccess = .readOnly
        child.actions.canSend = false
        child.actions.canCancel = true
        child.stopTarget = "child-turn"
        child.runState = .running
        let recordedModel = ModelSelection.native(providerId: "sample", modelId: "child-recorded-model")
        child.transcriptTurns = [.init(id: "child-recorded-turn", userMessageId: "child-input", segments: [TranscriptSegment(id: "child-recorded-turn", workMessageIds: [], workSteps: [], workStatus: [], live: nil, reply: nil, isRunning: true, showsTurnDetails: true)], durationMs: nil, isRunning: true, canFork: false, outcome: nil, settings: .init(runtimeId: child.contextRuntimeID, model: "child-recorded-model", effort: "child-recorded-effort", modelSelection: recordedModel), usage: nil)]
        store.checkAccess.apply(child)
        precondition(store.hasLinkedAgents && store.canCancel && !store.canSend && !store.draftEditable)
        let input = window.composer(for: window.focused)
        let context = ComposerContext(tab: window.focused, model: input)
        precondition(window.composerOwner(for: window.focused) == nil && input === window.focused.composer)
        precondition(context.nextTurnAgentID == child.contextRuntimeID && context.nextTurnModel == recordedModel)
        precondition(context.displayedEffort == "child-recorded-effort" && !context.canSwitchModel && !context.inputEditable)
        let before = device.composerInputs.state
        context.selectNextTurnAgent("sample-review")
        context.selectModel(.managed(modelRecordKey: "sample-model"))
        context.selectEffort("high")
        context.selectPermissionMode(nil)
        precondition(device.composerInputs.state == before && store.nextTurn == context.nextTurn,
                     "只读子会话必须只显示自己的记录，不保存输入或执行选择")
        inspect(window, true)
        child.actions.canCancel = false
        child.stopTarget = nil
        child.runState = .elsewhere
        store.checkAccess.apply(child)
        precondition(!store.canCancel, "外部进程或没有精确停止能力的子会话不能伪造停止入口")
        FileHandle.standardError.write(Data("PASS child controls: parent links, running child stop, read-only input, external child not stoppable\n".utf8))
    }

    static func checkConcurrentForkDispatch(home: URL) {
        let transport = Transport(stateDirectory: home.appendingPathComponent("fork-dispatch"), resourcesDirectory: Bundle.main.resourceURL!)
        let store = ConversationStore(device: DeviceStore(transport: transport))
        for state in [RunState.running, .elsewhere] {
            let source = ConversationSnapshot(
                conversation: Conversation(id: "synthetic-running-source", title: "Synthetic", updatedAtUnixMs: nil,
                    runtimeID: "synthetic", cwd: nil, canRename: false, canDelete: false),
                contextRuntimeID: "synthetic", modelRecordKey: nil, runState: state, messages: [],
                actions: ConversationActions(inputAccess: .editable, canSend: false, canCancel: false, canSwitch: true))
            store.checkAccess.composerTargetClosed = true
            store.checkAccess.apply(source)
            store.checkAccess.composerTargetClosed = false
            precondition(store.canFork, "源运行态不能禁止独立 fork")
            store.forkConversation(through: "completed-user") { _ in preconditionFailure("合成空后端不应找到会话") }
            precondition(store.isForking && store.checkAccess.isLoading, "必须立即派发，不能等待源结束")
            let deadline = Date().addingTimeInterval(15)
            while store.checkAccess.isLoading, Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
            precondition(!store.checkAccess.isLoading && !store.isForking, "实际失败必须结束复制加载态")
            precondition(store.checkAccess.snapshot?.runState == state && store.loadedConversationID == source.conversation.id,
                         "失败不得替换或停止源会话投影")
        }
        let revision = store.device.listRevision
        store.device.noteForkCompleted()
        let refreshDeadline = Date().addingTimeInterval(15)
        while store.device.listRevision == revision, Date() < refreshDeadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        precondition(store.device.listRevision > revision, "fork 后必须由核心列表刷新提供新会话条目")
        store.close()
        FileHandle.standardError.write(Data("PASS fork dispatch: running and elsewhere sources dispatch immediately; backend failure clears loading without changing source; a completed fork republishes the core list with no provisional entry\n".utf8))
    }

    static func checkOpeningCatalogAdmission() {
        let device = DeviceStore.preview()
        let store = ConversationStore(device: device)
        let source = device.previewSnapshots["sample-0"]!
        let destination = device.previewSnapshots["sample-2"]!
        let targetRuntime = destination.contextRuntimeID
        precondition(targetRuntime != source.contextRuntimeID, "目录准入检查必须区分来源和目标运行时")
        store.checkAccess.apply(source)
        store.checkAccess.clearModelCatalogs()
        store.checkAccess.selectedConversationID = destination.conversation.id
        store.checkAccess.pendingConversationID = destination.conversation.id
        store.loadModelCatalog(runtimeID: targetRuntime)
        precondition(store.checkAccess.modelCatalogs.isEmpty, "打开会话前不应启动旧输入触发的模型目录")
        store.selectComposerRuntime(targetRuntime)
        precondition(store.checkAccess.modelCatalogs.isEmpty && store.nextTurn == nil,
                     "加载中的目标选择不应阻塞历史打开或借用来源会话的执行配置")
        store.checkAccess.apply(destination)
        precondition(store.checkAccess.modelCatalogs.isEmpty, "目标快照到达但打开尚未结束时不能提前启动模型目录")
        store.checkAccess.deferredSelection = ("synthetic-next-destination", targetRuntime, .new)
        store.checkAccess.finishConversationLoading()
        precondition(store.checkAccess.modelCatalogs.isEmpty, "已有更新导航时不能先排入旧目标模型目录")
        store.checkAccess.deferredSelection = nil
        store.checkAccess.finishConversationLoading()
        precondition(store.loadedConversationID == destination.conversation.id && store.nextTurn?.runtimeId == targetRuntime,
                     "打开完成后必须通过目标权威配置解析实际执行运行时")
        guard store.checkAccess.modelCatalogs[targetRuntime]?.models != nil else {
            preconditionFailure("会话打开完成后应加载实际目标运行时的模型目录")
        }
        precondition(store.checkAccess.modelCatalogs[source.contextRuntimeID] == nil, "完成目标打开不能补启动来源会话的模型目录")
        FileHandle.standardError.write(Data("PASS conversation opening: retained snapshot cannot start a catalog ahead of open; destination catalog loads after opening\n".utf8))
        checkOpeningFailureRecovery()
    }

    private static func checkOpeningFailureRecovery() {
        let home = DevelopmentCheck.temporaryDirectory.appendingPathComponent("velune-open-failure-\(UUID())", isDirectory: true)
        let transport = Transport(stateDirectory: home, telemetry: .failure(TransportError.unavailable), remote: {
            throw TransportError.rejected("synthetic opening failure")
        })
        let device = DeviceStore(transport: transport)
        let window = ConversationWindowModel(application: device, kind: .workspace)
        window.tools.move(.composer, to: .docked(.bottom))
        let tab = window.focused
        let store = tab.store
        let destination = Conversation(id: "missing:destination", title: "Synthetic destination", updatedAtUnixMs: nil, runtimeID: "missing", cwd: nil, canRename: false, canDelete: false)
        store.checkAccess.offListConversations = [destination]
        func wait() {
            let deadline = Date().addingTimeInterval(5)
            while store.checkAccess.isLoading, Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
            precondition(!store.checkAccess.isLoading, "合成打开失败检查超时")
        }
        func source(_ id: String, isDraft: Bool) {
            store.checkAccess.isDraft = isDraft
            store.checkAccess.apply(ConversationSnapshot(conversation: Conversation(id: id, title: "Synthetic source", updatedAtUnixMs: nil, runtimeID: "missing", cwd: nil, canRename: false, canDelete: false), contextRuntimeID: "missing", modelRecordKey: nil, runState: .idle, messages: [], actions: ConversationActions(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true)))
            store.composerEvents.send(isDraft ? .newConversation : .conversation(id))
        }
        for isDraft in [false, true] {
            let id = isDraft ? legacyNewConversationID : "missing:source"
            source(id, isDraft: isDraft)
            let input = window.composer(for: tab)
            input.restoreSavedDraft(.init(text: isDraft ? "unsent source" : "existing source", attachments: []))
            store.selectConversation(id: destination.id)
            precondition(window.sharedComposer.id != input.id, "发起导航应切换目标输入")
            wait()
            precondition(store.checkAccess.selectedConversationID == id && store.loadedConversationID == id)
            precondition(store.isUnsentConversation == isDraft, "打开失败必须恢复原草稿身份")
            precondition(window.composer(for: tab).id == input.id && window.sharedComposer.submission == input.submission, "打开失败必须恢复原会话输入")
        }
        let latest = Conversation(id: "missing:latest", title: "Latest destination", updatedAtUnixMs: nil, runtimeID: "missing", cwd: nil, canRename: false, canDelete: false)
        store.checkAccess.offListConversations.append(latest)
        var destinations: [String] = []
        let watch = store.composerEvents.sink { event in if case .conversation(let id) = event { destinations.append(id) } }
        store.selectConversation(id: destination.id)
        store.selectConversation(id: latest.id)
        wait()
        precondition(destinations.contains(latest.id) && store.checkAccess.deferredSelection == nil, "较早失败不得吞掉之后的导航")
        watch.cancel()
        FileHandle.standardError.write(Data("PASS failed opening: source input and unsent identity restored; newer deferred navigation still executes\n".utf8))

        let linkedID = "missing:linked"
        let found = ListedConversation(conversation: ConversationSummary(id: linkedID, title: .native("Synthetic linked"), updatedAtUnixMs: nil, createdAtUnixMs: nil, runtimeId: "missing", cwd: nil, canRename: false, canDelete: false, parentConversationId: nil, nativeReadState: nil), nativeId: "synthetic-native", agentsUri: nil, pinned: false, unread: false, archived: false, project: nil, status: .read, moved: false, failed: false, group: nil)
        store.openLinkedConversation(id: linkedID)
        let oldRequest = store.checkAccess.linkedConversationRequest!
        store.selectConversation(id: latest.id)
        store.checkAccess.finishLinkedConversationLookup(.success(found), id: linkedID, move: .new, request: oldRequest)
        precondition(store.checkAccess.selectedConversationID == latest.id && store.checkAccess.deferredSelection == nil && store.conversation(id: linkedID) == nil,
                     "已选择新目标后，旧离表查找成功也不能夺回导航")
        wait()

        store.openLinkedConversation(id: linkedID, move: .back)
        let firstRequest = store.checkAccess.linkedConversationRequest!
        store.openLinkedConversation(id: linkedID)
        let currentRequest = store.checkAccess.linkedConversationRequest!
        precondition(firstRequest != currentRequest)
        store.checkAccess.finishLinkedConversationLookup(.success(found), id: linkedID, move: .back, request: firstRequest)
        precondition(store.checkAccess.linkedConversationRequest == currentRequest && store.conversation(id: linkedID) == nil)
        store.checkAccess.finishLinkedConversationLookup(.success(found), id: linkedID, move: .new, request: currentRequest)
        precondition(store.checkAccess.selectedConversationID == linkedID && store.checkAccess.linkedConversationRequest == nil)
        wait()
        FileHandle.standardError.write(Data("PASS linked navigation: stale lookup cannot replace a newer destination or consume a newer request for the same link\n".utf8))
    }
}
#endif
