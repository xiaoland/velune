import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func setListSelection(_ ids: Set<String>) {
        guard !isShuttingDown else { return }
        let selected = ids.filter { conversation(id: $0) != nil }
        presentSelection(selected)
    }

    func clearInitialOpening() {
        initialSelection = nil
        unopenedConversationID = nil
        openingNeedsRetry = false
        openingRetry.succeeded()
        presentOpeningFailure(nil)
    }
    func noteOpeningFailure(_ error: Error) {
        guard unopenedConversationID != nil else { return }
        var cause = error
        while let transport = cause as? TransportError, case .operation(_, let inner) = transport { cause = inner }
        let retryable: Bool
        switch cause as? TransportError {
        case .unavailable?: retryable = true
        case .diagnostic(_, _, let code, "remote", _, _)?:
            retryable = ["unavailable", "timeout", "server_restarted"].contains(code)
        case .diagnostic(let failureClass, _, let code, _, _, _)?:
            retryable = failureClass == .unavailable || code == "history_read_pending"
        default: retryable = false
        }
        openingNeedsRetry = retryable
        if retryable {
            openingRetry.failed()
            scheduleProjectionRetry()
        }
        presentOpeningFailure(error)
    }
    var canRetryFailedOpening: Bool {
        !isSideChat && !isShuttingDown && !submissionInProgress && pendingConversationID == nil && pendingOperations[.refresh] == nil
            && reachingConversationID == nil && deferredSelection == nil && coldOpeningProblem != nil && unopenedConversationID != nil
    }
    var retriesOpeningQuietly: Bool { coldOpeningProblem != nil && openingNeedsRetry && openingRetry.failures < 5 }
    var presentedOpeningProblem: AppProblem? { retriesOpeningQuietly ? nil : coldOpeningProblem }
    var openingTargetIssue: String {
        presentedOpeningProblem == nil ? L10n.text("正在打开目标会话") : L10n.text("会话未打开，暂时无法发送")
    }
    var coldOpeningProblem: AppProblem? {
        loadedConversationID == nil && pendingConversationID == nil && reachingConversationID == nil ? openingFailure : nil
    }
    func retryFailedOpening() {
        guard canRetryFailedOpening, let id = unopenedConversationID else { return }
        openingNeedsRetry = false
        if let transport { performOnQueue { transport.retryOpen() } }
        openLinkedConversation(id: id)
    }
    func takeOpeningRetry() -> String? {
        guard started, !isShuttingDown, openingNeedsRetry, openingRetry.ready,
              snapshot == nil, pendingOperations[.refresh] == nil, !submissionInProgress,
              linkedConversationRequest == nil, deferredSelection == nil,
              let id = unopenedConversationID else { return nil }
        openingNeedsRetry = false
        return id
    }
    func retryOpeningIfNeeded() {
        guard let id = takeOpeningRetry() else { return }
        openLinkedConversation(id: id)
    }

    func goBack() {
        if let id = navigation.back { openLinkedConversation(id: id, move: .back) }
    }

    func goForward() {
        if let id = navigation.forward { openLinkedConversation(id: id, move: .forward) }
    }

    func openLinkedConversation(id: String, move: NavigationMove = .new) {
        if unopenedConversationID != id { clearInitialOpening() }
        if conversation(id: id) != nil { selectConversation(id: id, move: move); return }
        guard !isPreview, !isShuttingDown else { abandonLinkedConversationLookup(); return }
        if snapshot == nil { unopenedConversationID = id }
        guard let transport else {
            abandonLinkedConversationLookup(); noteOpeningFailure(TransportError.unavailable); return
        }
        if let separator = id.firstIndex(of: ":"), id.index(after: separator) != id.endIndex {
            let runtimeID = String(id[..<separator])
            if device.enabledRuntimeInstances.contains(where: {
                $0.id == runtimeID && [.claudeCode, .codex166, .pi, .cohub].contains($0.typeId)
            }) {
                openConversation(id: id, runtimeID: runtimeID, move: move)
                return
            }
        }
        let request = beginLookup(id)
        let device = device
        performOnQueue { [weak self] in
            let result = Result { try transport.findConversation(id) }
            ProblemWork.complete {
                let key = "conversation-lookup:\(id)"
                switch result {
                case .success: device.clearActivityProblem(key)
                case .failure(let error): device.recordProblem(error, source: L10n.text("打开会话"), activityKey: key, presentWindow: self?.linkedConversationRequest == request, conversationID: id)
                }
                self?.finishLinkedConversationLookup(result, id: id, move: move, request: request)
            }
        }
    }
    func rememberOffListConversation(_ conversation: Conversation) {
        offListConversations.removeAll { $0.id == conversation.id }
        offListConversations.append(conversation)
    }
    func rememberedListEntry(id: String) -> Conversation? {
        device.directory.remembered[id] ?? offListConversations.first { $0.id == id }
    }
    func finishLinkedConversationLookup(_ result: Result<ListedConversation?, Error>, id: String, move: NavigationMove, request: UUID) {
        guard linkedConversationRequest == request else { return }
        abandonLinkedConversationLookup()
        switch result {
        case .success(let found?):
            rememberOffListConversation(BindingMapping.listed(found))
            selectConversation(id: found.conversation.id, move: move)
        case .success(nil):
            clearInitialOpening()
            let error = TransportError.rejected(L10n.text("找不到这个会话，它可能已被删除或其代理已停用"))
            presentOpeningFailure(error)
            presentOperationNotice(error.localizedDescription, source: L10n.text("打开会话"))
        case .failure(let failure):
            noteOpeningFailure(failure)
        }
    }
    func selectConversation(id: String, move: NavigationMove = .new) {
        guard let conversation = conversation(id: id) else {
            if unopenedConversationID != id { clearInitialOpening() }
            abandonLinkedConversationLookup()
            return
        }
        openConversation(id: id, runtimeID: conversation.runtimeID, move: move)
    }
    func openConversation(id: String, runtimeID: String, move: NavigationMove) {
        guard checkAdmission(.open) else { return }
        if unopenedConversationID != id { clearInitialOpening() }
        abandonLinkedConversationLookup()
        let alreadyPresented = deferredSelection?.id == id
        guard readingConversationID == nil, pendingOperations[.refresh] == nil, !executionStarting else {
            deferredSelection = (id, runtimeID, move)
            presentSelection([id])
            if !alreadyPresented { composerEvents.send(.conversation(id)) }
            return
        }
        presentSelection([id])
        if isPreview {
            openPreview(id: id, runtimeID: runtimeID)
            if !alreadyPresented { composerEvents.send(.conversation(id)) }
            return
        }
        if snapshot == nil { unopenedConversationID = id }
        guard let transport else {
            deferredSelection = nil
            noteOpeningFailure(TransportError.unavailable); recordProblem(L10n.text("本地核心未配置")); return
        }
        let previousSelection = snapshot?.conversation.id
        let previousWasDraft = isDraft
        let shown = isDraft ? nil : previousSelection
        var scope = projectionScope(destination: id)
        enqueue(.open, {
            try transport.openTranscript(runtimeID: runtimeID, conversationID: id)
        }, prepare: {
            beginReading(id, alreadyPresented: alreadyPresented)
            scope = projectionScope(destination: id)
        }, onFailure: { [weak self] error in
            guard let self else { return }
            self.isDraft = previousWasDraft
            guard self.deferredSelection == nil else { self.finishConversationLoading(); return }
            self.noteOpeningFailure(error)
            self.restoreSelection(afterFailedRead: previousSelection)
            self.finishConversationLoading()
        }) { [weak self] read in
            guard let self else { return }
            if deferredSelection != nil {
                isDraft = previousWasDraft
                finishConversationLoading()
                return
            }
            applyConversationRead(read, scope: scope)
            if let shown, let opened = snapshot?.conversation.id, shown != opened { recordNavigation(from: shown, move: move) }
            finishConversationLoading()
        }
    }
    func selectDeferredConversation() {
        guard let (id, runtimeID, move) = deferredSelection, readingConversationID == nil,
              pendingOperations[.refresh] == nil, !executionStarting, !isShuttingDown else { return }
        openConversation(id: id, runtimeID: runtimeID, move: move)
    }
    func finishConversationLoading() {
        readingConversationID = nil
        if !isShuttingDown, deferredSelection == nil {
            noteSeen()
            requestComposerTarget(.refresh)
            // Applying the opening snapshot happens while readingConversationID
            // suppresses polling. Resume change delivery once the read settles.
            followProjection()
        }
    }
}
