import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    var loadedConversationID: String? { snapshot?.conversation.id }
    var loadedConversationRuntimeID: String? { snapshot?.conversation.runtimeID }
    var loadedConversationWorkingDirectory: String? { snapshot?.conversation.cwd }
    var loadedConversationCreationProject: NewConversationProject? { snapshot?.conversation.creationProject }
    var loadedConversationSelectedProject: ComposerProjectSelection? { snapshot?.conversation.selectedProject }
    var loadedConversationProject: NewConversationProject? { isDraft ? snapshot?.conversation.creationProject : nil }
    var loadedParentConversationID: String? { snapshot?.conversation.parentConversationID }
    var recordedChildModelName: String? {
        guard let snapshot, snapshot.conversation.parentConversationID != nil else { return nil }
        return snapshot.transcriptTurns.compactMap(\.settings).last { $0.runtimeId == snapshot.contextRuntimeID }?.model
            ?? nextTurn?.modelName ?? snapshot.modelRecordKey
    }
    var recordedChildEffort: String? {
        guard let snapshot, snapshot.conversation.parentConversationID != nil else { return nil }
        return snapshot.transcriptTurns.compactMap(\.settings).last { $0.runtimeId == snapshot.contextRuntimeID }?.effort
    }
    var conversations: [Conversation] {
        var listed = device.conversations
        guard var current = snapshot?.conversation, !isDraft, !isSideChat else { return listed }
        if let remembered = device.directory.remembered[current.id] { current = current.organized(like: remembered) }
        if !listed.contains(where: { $0.id == current.id }) { var unlisted = current; unlisted.group = nil; listed.insert(unlisted, at: 0) }
        return listed
    }
    var sidebarConversations: [Conversation] { device.conversations.filter { $0.group != nil } }
    func conversation(id: String) -> Conversation? {
        if let current = snapshot?.conversation, current.id == id, !isDraft {
            if isSideChat { return current }
            var presented = conversations.first { $0.id == id } ?? current
            presented.agentsURI = current.agentsURI
            presented.agentURIUnavailable = current.agentURIUnavailable
            return presented
        }
        return device.conversations.first { $0.id == id } ?? searchedConversation?(id) ?? offListConversations.first { $0.id == id }
    }
    var selectedConversationTitle: String? {
        // A side chat carries its main conversation's title; only the label is localized here.
        if let sideChatContext { return L10n.text("侧聊：{value}", sideChatContext.title) }
        return selectedConversationID.flatMap { conversation(id: $0) }?.title
            ?? (snapshot?.conversation.id == selectedConversationID ? snapshot?.conversation.title : nil)
    }
    var isGenerating: Bool { snapshot?.runState == .running || snapshot?.runState == .stopping }
    var workStatus: TranscriptWorkStatus? {
        guard let snapshot else { return nil }
        switch snapshot.runState {
        case .running, .elsewhere:
            let latest = snapshot.messages.last
            if let text = Self.standaloneWorkStatus(latest) {
                return TranscriptWorkStatus(text: text, isLive: true)
            }
            let turn = snapshot.transcriptTurns.last?.segments.last
            let placeholder: TranscriptLive? = latest?.role == .assistant ? nil : .awaiting
            switch turn?.isRunning == true ? turn?.live : placeholder {
            case .toolCalls:
                return TranscriptWorkStatus(text: L10n.text("等待工具调用结束"), isLive: true, hidesWhenToolVisible: true)
            case .awaiting:
                return TranscriptWorkStatus(text: L10n.text("正在处理"), isLive: true)
            case .step, .approval, nil:
                return nil
            }
        case .stopping:
            return TranscriptWorkStatus(text: L10n.text("正在停止"), isLive: false)
        case .idle, .failed:
            return nil
        }
    }
    var canManageConversations: Bool { !isSideChat && !isShuttingDown }
    func isRunning(_ conversation: Conversation) -> Bool {
        device.isConversationRunning(conversation.id) || (loadedConversationID == conversation.id && executionStarting)
    }
    func canArchive(_ conversation: Conversation, activity: ConversationListActivity? = nil) -> Bool {
        let current = activity ?? .read(conversation.id, on: device)
        return conversationCanArchive(
            cohub: device.runtimeInstances.first { $0.id == conversation.runtimeID }?.typeId == .cohub,
            running: isRunning(conversation) || current.running, waiting: current.waiting)
    }
    var tabIsRunning: Bool {
        if isSideChat { return executionStarting || isGenerating }
        return executionStarting || selectedConversationID.flatMap { device.activityFacts[$0] }?.ownRunning == true
    }
    func tabListIndicator(status: ConversationActivityStatus) -> ConversationListIndicator {
        let fact = isSideChat ? nil : selectedConversationID.flatMap { device.activityFacts[$0] }
        var indicator = conversationListIndicator(activity: fact, status: status)
        if isSideChat {
            if tabIsWaiting { indicator.activity = .waiting }
            else if tabIsRunning { indicator.activity = .running }
        } else if executionStarting && indicator.activity != .waiting {
            indicator.activity = .running
        }
        return indicator
    }
    var tabIsWaiting: Bool {
        if isSideChat { return !pendingInteractions.isEmpty }
        return selectedConversationID.map(device.waitingConversationIDs.contains) == true
    }
    var isStopping: Bool { stopRequested || pendingSendCancellation?.isCancelled() == true || snapshot?.runState == .stopping }
    private var activityBlocksSending: Bool {
        loadedConversationID.map(device.isIdleSubmissionBusy) == true
    }
    var inputAccess: InputAccess { snapshot?.actions.inputAccess ?? .editable }
    var inputSubmissionAllowed: Bool { inputAccess == .editable || inputAccess == .externalQueue }
    var draftEditable: Bool { loadedParentConversationID == nil && !isShuttingDown }
    var inputLockMessage: String? {
        if inputAccess == .readOnly && loadedParentConversationID != nil {
            return L10n.text("子代理会话由父会话继续。")
        }
        return inputAccess.message
    }
    var submissionInProgress: Bool { executionStarting || composerRequest != nil }
    var canSend: Bool { !submissionInProgress && !isOpeningConversation && !device.authenticationRunning && !isStopping && !activityBlocksSending && !isShuttingDown && (snapshot?.actions.canSend ?? false) }
    var canCancel: Bool {
        guard !stopRequested else { return false }
        if let pendingSendCancellation { return !pendingSendCancellation.isCancelled() }
        return receivesExecutionControl && snapshot?.stopTarget != nil
    }
    var canForceEnd: Bool {
        resolveComposerStop(canCancel: snapshot?.actions.canCancel == true, stopping: snapshot?.runState == .stopping,
                            recovering: false, dispatching: false, preparing: false)?.kind == .forceEnd
    }
    var stopTitle: String { canForceEnd ? L10n.text("强制结束") : L10n.text("停止") }
    var stopHelp: String {
        if canForceEnd { return L10n.text("强制结束运行连接，本轮结果未知，发送队列暂停") }
        if pendingSendCancellation != nil { return L10n.text("取消发送，已接纳的消息将停止生成") }
        return L10n.text("停止当前生成")
    }
    var pendingQueuedMessages: [QueuedMessage] { outgoing.queued }
    var hasQueuedMessages: Bool { !followUp.queue.isEmpty || !pendingQueuedMessages.isEmpty }
    var followUp: FollowUp { snapshot?.followUp ?? FollowUp() }
    var currentTakeoverFailure: String? {
        guard let failure = takeoverFailure, failure.command.address == loadedAddress,
              failure.command.runtimeID == projectionRuntimeID,
              failure.command.external == followUp.externalController else { return nil }
        return failure.message
    }
    var controlCommand: ConversationControlCommand? {
        guard !isOpeningConversation, !isSideChat,
              let address = loadedAddress, let runtimeID = projectionRuntimeID else { return nil }
        if let activeTakeover, activeTakeover.address == address { return activeTakeover }
        let enabled = pendingOperations[.handoff] == nil && !isShuttingDown && !isPreview && transport != nil
        if let external = followUp.externalController {
            return ConversationControlCommand(external: external, address: address, runtimeID: runtimeID, enabled: enabled)
        }
        guard let state = followUp.controlHandoff else { return nil }
        return ConversationControlCommand(state, address: address, runtimeID: runtimeID, enabled: enabled)
    }
    var subAgents: [SubAgent] { pendingConversationID == nil ? snapshot?.subAgents ?? [] : [] }
    var collaborators: [Collaborator] { pendingConversationID == nil ? snapshot?.collaborators ?? [] : [] }
    var hasLinkedAgents: Bool { pendingConversationID == nil && (loadedParentConversationID != nil || !subAgents.isEmpty || !collaborators.isEmpty) }
    var canQueue: Bool { followUp.canQueue && !isPreview && !isStopping && !submissionInProgress && !isOpeningConversation && !isShuttingDown && !device.authenticationRunning }
    var canResume: Bool { canResume(next: nextTurn) }
    func canResume(next: NextTurn?) -> Bool { canSend && followUp.canResume && next?.canStart == true && next?.runtimeId == snapshot?.contextRuntimeID }
    var canCompact: Bool { canCompact(next: nextTurn) }
    func canCompact(next: NextTurn?) -> Bool { canSend && followUp.canCompact && next?.runtimeId == snapshot?.contextRuntimeID }
    var continueHelp: String { L10n.text("继续当前会话；不支持原生恢复的代理会发送“continue”") }
    var nextTurnSettled: Bool {
        guard nextTurn != nil, let runtimeID = nextTurnAgentID else { return false }
        return modelCatalog(for: runtimeID)?.isLoading == false
    }

    var canSwitchModel: Bool { nextTurnAgentID != nil && !isShuttingDown }
    var modelCatalog: RuntimeModelCatalog? { nextTurnAgentID.flatMap { modelCatalog(for: $0) } }
    var chosenModelUnavailable: Bool { nextTurn?.chosenModelUnavailable ?? false }
    var modelChoices: [RuntimeModel] { nextTurn?.models ?? [] }
    var chosenModel: ModelSelection? { nextTurn?.choice.model }
    var nextTurnModel: ModelSelection? { nextTurn?.model }
    var selectedModelName: String? {
        guard let nextTurn else { return nil }
        return nextTurn.model == nil ? L10n.text("代理默认") : nextTurn.modelName
    }
    var permissionModeOptions: [PermissionMode] { nextTurn?.permissionModes ?? [] }
    var effectivePermissionMode: PermissionMode? { nextTurn?.permissionMode }
    var conversationStatus: ConversationStatus {
        ConversationStatus(conversationID: isDraft ? nil : snapshot?.conversation.id,
                           directory: isDraft ? nil : snapshot?.conversation.cwd,
                           usage: snapshot?.usage ?? ConversationUsage())
    }
    func describe(_ turn: TranscriptTurn) -> TurnSettingsSummary? {
        let settings = turn.settings ?? TurnSettings()
        let runtime = settings.runtimeId.flatMap { id in device.runtimeInstances.first { $0.id == id } }
        let type = runtime.flatMap { instance in device.runtimeTypes.first { $0.id == instance.typeId } }
        var parts: [TurnSettingsSummary.Part] = [
            settings.runtimeId.map { .init(label: L10n.text("代理"), value: runtime?.name ?? $0) },
            settings.model.map { .init(label: L10n.text("模型"), value: $0) },
            settings.permissionMode.map { mode in .init(label: L10n.text("权限"), value: type?.permissionModes.first { $0.id == mode }?.localizedLabel ?? mode) },
        ].compactMap { $0 }
        let modelLabel = settings.model.map { model in settings.effort.map { L10n.text("{0}（{1}）", model, $0) } ?? model }
        let brief = [runtime?.name ?? settings.runtimeId, modelLabel ?? settings.effort].compactMap { $0 }.joined(separator: L10n.text("，"))
        let usage = turn.usage.map { usage -> [TurnSettingsSummary.Part] in
            let count = { (value: UInt64?) in value.map(compactTokens) }
            return [
                turnTokenDisplay(usage: usage).map { .init(label: L10n.text("本轮 Token"), value: L10n.text($0.shown), exact: $0.exact) },
                usage.contextTokens.map { tokens in
                    .init(label: L10n.text("结束时上下文"),
                          value: count(usage.contextWindow).map { "\(compactTokens(value: tokens)) / \($0)" } ?? compactTokens(value: tokens),
                          exact: String(tokens))
                },
            ].compactMap { $0 }
        } ?? []
        guard settings.effort != nil || !parts.isEmpty || !usage.isEmpty else { return nil }
        parts.append(.init(label: L10n.text("推理强度"), value: settings.effort ?? L10n.text("未记录")))
        return TurnSettingsSummary(parts: parts, brief: brief, usage: usage)
    }

    private static func standaloneWorkStatus(_ message: DeliveredMessage?) -> String? {
        if let message, let block = message.blocks.last {
            if case .runtimeFailure(let failure, _, let retry?) = block {
                return failure.title + L10n.text("，") + retry.label
            }
            if case .contextCompaction = block, !message.completed { return L10n.text("正在压缩上下文") }
        }
        return nil
    }
}
