import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    var canLoadOlderHistory: Bool { historyWindow != nil && canReloadFromRuntimes }
    var olderHistory: TranscriptOlderHistory? {
        let title: String
        switch historyWindow {
        case .ready:
            return TranscriptOlderHistory(title: canLoadOlderHistory ? L10n.text("正在加载较早消息…") : L10n.text("较早消息暂时无法读取"),
                                          enabled: canLoadOlderHistory, automatic: true)
        case .loading: return TranscriptOlderHistory(title: L10n.text("正在加载较早消息…"), enabled: false, automatic: true)
        case .failed: title = L10n.text("重试加载较早消息")
        case .expired: title = L10n.text("刷新历史")
        case .complete, nil: return nil
        }
        return TranscriptOlderHistory(title: title, enabled: canLoadOlderHistory)
    }
    var canReloadFromRuntimes: Bool { reloadDisabledReason == nil }
    var reloadDisabledReason: String? {
        if isSideChat { return L10n.text("侧聊没有可单独刷新的原生会话") }
        if isPreview { return L10n.text("预览会话不能刷新") }
        if isShuttingDown { return L10n.text("设备正在关闭") }
        if executionStarting { return L10n.text("请等待本轮启动后再刷新") }
        if historyReadPending { return L10n.text("正在读取会话，请稍后再刷新") }
        return nil
    }
    func reloadFromRuntimes() {
        reloadFromRuntimes(waitingForDeviceState: false)
    }

    /// `waitingForDeviceState` holds the completion signal back until the device state read
    /// started alongside the conversation refresh has settled too, so「刷新设备状态」does
    /// not report done before the device list actually arrived.
    private func reloadFromRuntimes(waitingForDeviceState: Bool) {
        guard canReloadFromRuntimes else { return }
        if canRetryFailedOpening { retryFailedOpening(); return }
        guard let transport else { return }
        let open = isDraft ? nil : snapshot?.conversation
        let feedback = reloadFeedback
        feedback.begin()
        var conversationReceipt: Bool?
        var deviceReceipt: Bool? = waitingForDeviceState ? nil : true
        let finishIfReady = {
            guard let deviceReceipt, let conversationReceipt else { return }
            feedback.finish(succeeded: deviceReceipt && conversationReceipt)
        }
        let admitted = reloadProjection({ try open.map { try transport.refreshConversation(runtimeID: $0.runtimeID, conversationID: $0.id) } },
                                        onReceipt: { result in
            conversationReceipt = result
            finishIfReady()
        })
        if !admitted {
            conversationReceipt = false
            finishIfReady()
        }
        if waitingForDeviceState {
            device.afterConfigurationRead { result in
                deviceReceipt = (try? result.get()) != nil
                finishIfReady()
            }
        }
    }
    @discardableResult
    func reloadProjection(_ read: @escaping () throws -> SnapshotResult?,
                                  onReceipt: ((Bool) -> Void)? = nil, onFailure: (() -> Void)? = nil) -> Bool {
        var scope = projectionScope()
        return enqueue(.refresh, read, prepare: {
            invalidateRead()
            device.composerInputs.resumePolling()
            targetPreparation.retryNow()
            scope = projectionScope()
        }, consumeReceipt: { result in
            if case .success = result { onReceipt?(true) } else { onReceipt?(false) }
        }, onFailure: { [weak self] _ in
            onFailure?()
            self?.requestComposerTarget(.refresh)
        }) { [weak self] result in
            guard let self else { return }
            if let result { applySnapshotResult(result, scope: scope) }
            noteSeen()
            requestComposerTarget(.refresh)
        }
    }
    func reloadDeviceState() {
        guard canReloadFromRuntimes else { return }
        device.refreshRuntimeState()
        modelCatalogs.invalidateAll()
        reloadFromRuntimes(waitingForDeviceState: true)
    }

    func projectionScope(destination: String? = nil) -> ProjectionScope {
        projection.scope(generation: generation, navigationID: navigationID, context: projectionRuntimeID, destination: destination)
    }
    func baseIsCurrent(_ scope: ProjectionScope) -> Bool {
        projection.matches(scope, context: projectionRuntimeID)
    }
    @discardableResult
    func installProjection(_ incoming: ConversationSnapshot?, scope: ProjectionScope, preserveSelection: Bool = false) -> Bool {
        guard !composerTargetClosed, generation == scope.storeGeneration else { return false }
        switch projection.offer(incoming, scope: scope, context: projectionRuntimeID) {
        case .install(let value):
            let keepRequest = value.olderCursor == snapshot?.olderCursor
                && value.conversation.id == snapshot?.conversation.id
                && value.contextRuntimeID == snapshot?.contextRuntimeID
            let window = keepRequest ? historyWindow : value.olderCursor.map(HistoryWindow.ready)
            apply(value, preserveSelection: preserveSelection, history: window)
            reportContextPreparationFailure(value)
            return true
        case .remove: resetProjection(); return true
        case .ignore: return false
        case .resync: requestProjectionResync(); return false
        }
    }
    /// A queued handoff fails after its sheet has closed. Report each attempt once; a new attempt resolves the last one.
    private func reportContextPreparationFailure(_ value: ConversationSnapshot) {
        let key = "context-preparation:\(value.conversation.id)"
        let preparation = value.followUp.contextPreparation
        guard let detail = preparation?.failure, let workID = preparation?.workId else {
            reportedPreparationFailure = nil
            device.clearActivityProblem(key)
            return
        }
        guard reportedPreparationFailure != workID else { return }
        reportedPreparationFailure = workID
        let known = device.problems.contains { $0.activityKey == key && $0.resolvedAt == nil && $0.detail == detail }
        device.recordProblem(TransportError.rejected(detail), source: L10n.text("压缩上下文"), activityKey: key, presentWindow: !known)
    }
    func applySnapshotResult(_ value: SnapshotResult, scope: ProjectionScope) {
        if value.snapshot == nil, value.submissionReceipt != nil || value.continuation != nil {
            guard generation == scope.storeGeneration, !composerTargetClosed else { return }
            requestProjectionResync()
            return
        }
        installProjection(value.snapshot.map(BindingMapping.snapshot), scope: scope)
    }
    func applyConversationRead(_ read: Transport.OpenedTranscript, scope: ProjectionScope) {
        let requested = scope.destination
        var scope = scope
        // The core resolves native segment aliases as part of an explicit opening.
        if scope.destination != nil {
            switch read {
            case .full(let result): scope.destination = result.snapshot?.conversation.id ?? scope.destination
            case .window(let page): scope.destination = page.snapshot.conversation.id
            }
        }
        switch read {
        case .full(let result):
            applySnapshotResult(result, scope: scope)
        case .window(let page):
            if installProjection(BindingMapping.snapshot(page.snapshot), scope: scope) {
                recordHistoryRefresh()
            }
        }
        if generation == scope.storeGeneration, let requested, unopenedConversationID == requested,
           let destination = scope.destination, snapshot?.conversation.id == destination {
            clearInitialOpening()
        }
    }

    func loadOlderHistory() {
        guard canLoadOlderHistory, let transport, let source = snapshot?.conversation else { return }
        let before: String
        switch historyWindow {
        case .ready(let cursor), .failed(let cursor): before = cursor
        case .expired:
            reloadFromRuntimes()
            return
        case .loading, .complete, nil: return
        }
        let scope = projectionScope()
        historyWindow = .loading(before)
        requests.runControl { [weak self] in
            let result = Result { try transport.readConversationTranscriptWindow(runtimeID: source.runtimeID, conversationID: source.id, before: before) }
            DispatchQueue.main.async {
                self?.consumeOlderHistory(result, before: before, scope: scope)
            }
        }
    }

    func invalidateOlderHistoryRequest() {
        if case .loading(let cursor) = historyWindow { historyWindow = .ready(cursor) }
    }

    private func consumeOlderHistory(_ result: Result<ConversationHistoryPage?, Error>, before: String, scope: ProjectionScope) {
        guard generation == scope.storeGeneration, navigationID == scope.navigationID,
              !composerTargetClosed, historyWindow == .loading(before), let current = snapshot else { return }
        switch result {
        case .success(let page?):
            let value = BindingMapping.snapshot(page.snapshot)
            guard value.conversation.id == current.conversation.id, value.contextRuntimeID == current.contextRuntimeID,
                  page.olderCursor != before else {
                historyWindow = .expired
                return
            }
            if !installProjection(value, scope: scope, preserveSelection: true) {
                historyWindow = .ready(before)
                requestProjectionResync()
            }
        case .success(nil):
            historyWindow = .expired
        case .failure(let error):
            let problem = AppProblem.failure(error)
            historyWindow = problem.failureClass == .stale ? .expired : .failed(before)
            recordProblem(error, source: L10n.text("加载较早消息"))
        }
    }
}
