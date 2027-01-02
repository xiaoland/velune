import UIKit

extension ConversationModel {
    var isRunning: Bool { snapshot?.actions.canCancel == true }
    var stopAction: ComposerStopAction? { Self.stopAction(for: snapshot) }
    var canForceEnd: Bool { stopAction?.kind == .forceEnd }
    var stopTitle: String { canForceEnd ? L10n.text("强制结束") : L10n.text("停止") }
    var stopHelp: String { canForceEnd ? L10n.text("强制结束运行连接，本轮结果未知，发送队列暂停（⌘.）") : L10n.text("停止当前生成（⌘.）") }

    private static func stopAction(for snapshot: DeliveredSnapshot?) -> ComposerStopAction? {
        resolveComposerStop(canCancel: snapshot?.actions.canCancel == true, stopping: snapshot?.runState == .stopping,
                            recovering: false, dispatching: false, preparing: false)
    }

    func changeQueue(_ operation: SendQueueOperation, source: String, message: String? = nil, onSaved: (() -> Void)? = nil) {
        guard let current = snapshot else {
            failure = L10n.text("会话尚未就绪")
            return
        }
        let key = message ?? "queue"
        let activity: String? = switch operation {
        case .add: nil
        case .edit: "queue-edit:" + key
        case .replace: "queue-replace:" + key
        case .remove: "queue-remove:" + key
        case .withdraw: "queue-withdraw:" + key
        case .move: "queue-move:" + key
        case .resume: "queue-resume"
        case .steer: "queue-steer:" + key
        case .retryUnknown(_, let id): "queue-retry:" + key + ":" + id
        case .discardUnknown(_, let id): "queue-discard:" + key + ":" + id
        }
        guard beginQueueChange(key) else {
            failure = L10n.text("正在更新排队消息…")
            return
        }
        act(source) {
            defer { self.endQueueChange(key) }
            do {
                let requestedAt = self.transcriptVersion
                self.apply(try await self.client.application(self.peer, operation: .conversationWrite) {
                    try $0.sendQueue(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, operation: operation, submissionId: nil)
                }, requestedAt: requestedAt)
                if let activity { ProblemStore.shared.recover(key: activity, origin: .conversation(self.target), work: ProblemWork.current) }
                onSaved?()
            } catch {
                self.failQueueChange(key, detail: conversationFailure(error))
                self.report(error, source: source, work: ProblemWork.current, key: activity)
            }
        }
    }

    var canSendTemporaryMessage: Bool {
        guard !loading, !busy, activeTakeover == nil, let current = snapshot else { return false }
        if current.actions.inputAccess == .externalQueue { return current.followUp.canQueue }
        guard let next = composer.nextTurn, !composer.needsAgentSelection, composer.composerFailure == nil,
              next.canStart else { return false }
        return current.followUp.canQueue || current.actions.canSend
    }

    func sendTemporaryMessage(_ input: String, delivered: @escaping () -> Void) {
        let text = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, canSendTemporaryMessage, let current = snapshot else { return }
        let external = current.actions.inputAccess == .externalQueue
        let next = external ? nil : composer.nextTurn
        let turn = ComposedTurn(text: text, effort: next?.deliveryChoice?.effort, permissionMode: next?.deliveryChoice?.permissionMode, attachments: [])
        let submission = TurnSubmission(current.followUp.canQueue ? .queue : .send, runtime: next?.runtimeId ?? current.contextRuntimeId,
                                        selection: next?.deliveryModel, turn: turn)
        let submissionID = "submission:" + UUID().uuidString.lowercased()
        act("发送消息", problemKey: submissionID) {
            let requestedAt = self.transcriptVersion
            do {
                let reply = try await self.client.application(self.peer, operation: .send) {
                    try submission.submit(in: current, submissionId: submissionID, via: $0)
                }
                self.apply(reply, requestedAt: requestedAt)
            } catch let error as BindingError where error.deliveryAccepted {}
            delivered()
        }
    }

    var canResume: Bool {
        guard !busy, let current = snapshot, current.followUp.canResume,
              let next = composer.nextTurn else { return false }
        return next.runtimeId == current.contextRuntimeId && next.canStart
    }

    func resume() {
        guard canResume, let current = snapshot, let next = composer.nextTurn else { return }
        let choice = composer.submissionChoice(for: next.runtimeId)
        act("继续", problemKey: "resume-turn") {
            let requestedAt = self.transcriptVersion
            self.apply(try await self.client.application(self.peer, operation: .send) {
                try $0.resumeTurn(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, selection: next.deliveryModel, effort: choice?.effort, permissionMode: choice?.permissionMode)
            }, requestedAt: requestedAt)
        }
    }

    func stopSubAgents() {
        guard let current = snapshot, current.followUp.canStopSubAgents, beginStoppingSubAgents() else { return }
        act("停止全部后台工作", problemKey: "stop-subagents") {
            defer { self.endStoppingSubAgents() }
            let version = self.transcriptVersion
            let result = try await self.client.application(self.peer, operation: .cancel) {
                try $0.stopSubAgents(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id)
            }
            self.apply(result, requestedAt: version)
        }
    }

    func compact() {
        guard let current = snapshot, current.followUp.canCompact else { return }
        let selection = composer.selection
        // A stop or interaction reply can release the work blocking compaction.
        Task {
            let work = await ProblemStore.shared.begin()
            let version = transcriptVersion
            do {
                let result = try await client.application(peer, operation: .compact) {
                    try $0.compactConversation(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, selection: selection)
                }
                apply(result, requestedAt: version)
                ProblemStore.shared.recover(key: "compact", origin: .conversation(target), work: work)
            } catch { report(error, source: "压缩上下文", work: work, key: "compact") }
        }
    }

    func stop(_ observed: DeliveredSnapshot? = nil, deferred: Bool = false) {
        guard let current = observed ?? snapshot, let target = current.stopTarget, target != pendingStop else { return }
        let source = Self.stopAction(for: current)?.kind == .forceEnd ? "强制结束" : "停止"
        pendingStop = target
        if deferred {
            let id = peer, title = current.conversation.title.localizedText
            Task {
                defer { if self.pendingStop == target { self.pendingStop = nil } }
                let work = await ProblemStore.shared.begin()
                do {
                    _ = try await self.client.service {
                        try $0.enqueueOperation(peerId: id, title: title, command: .cancelObservedTurn(
                            runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, turnId: target))
                    }
                } catch { self.report(error, source: source, work: work, key: "stop:" + target) }
            }
            return
        }
        act(source, problemKey: "stop:" + target) {
            defer { if self.pendingStop == target { self.pendingStop = nil } }
            let version = self.transcriptVersion
            let result = try await self.client.application(self.peer, operation: .cancel) {
                try $0.cancelObservedTurn(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, turnId: target)
            }
            self.apply(result, requestedAt: version)
        }
    }

    var controlMenuAction: String? {
        if let owner = activeTakeover ?? snapshot?.followUp.externalController {
            return owner.takeover.method == nil ? nil : L10n.text("接管会话")
        }
        if snapshot?.followUp.controlHandoff == .canRelease { return L10n.text("释放会话控制权") }
        return nil
    }

    func requestTakeover(from presenter: UIViewController?) {
        guard !busy, activeTakeover == nil, let current = snapshot,
              let owner = current.followUp.externalController,
              let method = owner.takeover.method else { return }
        if method == .processConfirmed {
            guard let confirmation = owner.takeover.confirmation, let presenter,
                  presenter.presentedViewController == nil else { return }
            let alert = UIAlertController(title: L10n.text(confirmation.title),
                message: confirmation.paragraphs.map(L10n.text).joined(separator: "\n\n"), preferredStyle: .alert)
            alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
            alert.addAction(UIAlertAction(title: L10n.text(confirmation.action), style: .destructive) { [weak self] _ in
                self?.performTakeover(owner, method: method, observed: current)
            })
            presenter.present(alert, animated: true)
        } else {
            performTakeover(owner, method: method, observed: current)
        }
    }

    private func performTakeover(_ owner: ExternalController, method: TakeoverMethod, observed: DeliveredSnapshot) {
        guard !busy, activeTakeover == nil, let current = snapshot,
              current.contextRuntimeId == observed.contextRuntimeId, current.conversation.id == observed.conversation.id,
              current.followUp.externalController == owner else {
            takeoverFailure = (observed.contextRuntimeId, observed.conversation.id, owner, L10n.text("会话状态已变化，请重新确认"))
            return
        }
        takeoverFailure = nil
        activeTakeover = owner
        act("接管会话") {
            defer { self.activeTakeover = nil }
            do {
                let version = self.transcriptVersion
                let result = try await self.client.application(self.peer, operation: .conversationWrite) {
                    try $0.takeoverConversation(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id,
                        ownerToken: owner.takeover.ownerToken, method: method)
                }
                self.apply(result, requestedAt: version)
                ProblemStore.shared.recover(key: "takeover", origin: .conversation(self.target), work: ProblemWork.current)
            } catch {
                self.takeoverFailure = (current.contextRuntimeId, current.conversation.id, owner, conversationFailure(error))
                ProblemStore.shared.record(error, source: "接管会话", context: self.problemContext, origin: .conversation(self.target), work: ProblemWork.current, key: "takeover")
            }
        }
    }

    func conversationControlAction(from presenter: UIViewController?) -> UIAction? {
        guard let title = controlMenuAction else { return nil }
        return UIAction(title: title, image: UIImage(systemName: "lock.open"),
                        attributes: busy || activeTakeover != nil ? .disabled : []) { [weak self, weak presenter] _ in
            guard let self, self.controlMenuAction == title else { return }
            self.requestSessionControl(from: presenter)
        }
    }

    func requestSessionControl(from presenter: UIViewController?) {
        if snapshot?.followUp.externalController != nil { requestTakeover(from: presenter) }
        else { releaseControl() }
    }

    func releaseControl() {
        guard !busy, let current = snapshot, current.followUp.controlHandoff == .canRelease else { return }
        updateTurn("释放会话控制权", operation: .conversationWrite) {
            try $0.setConversationHandoff(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, release: true)
        }
    }

    func reclaimControl() {
        guard let current = snapshot else { return }
        let source: String
        switch current.followUp.controlHandoff {
        case .releasing: source = "取消交接"
        case .released: source = "恢复 Velune 执行"
        default: return
        }
        updateTurn(source, operation: .conversationWrite) {
            try $0.setConversationHandoff(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, release: false)
        }
    }

    private func updateTurn(_ source: String, operation: NativeOperation,
                            _ perform: @escaping (VeluneApplication) throws -> SnapshotResult) {
        act(source) {
            let version = self.transcriptVersion
            let result = try await self.client.application(self.peer, operation: operation, perform)
            self.apply(result, requestedAt: version)
        }
    }

    func reply(_ request: ConversationRequest, _ reply: RuntimeInteractionReply) {
        guard requests.contains(where: { $0 === request }), request.canReply, !request.submitted else { return }
        request.beginReply(reply)
        let runtime = request.runtime, conversation = request.conversation, id = request.interaction.id
        objectWillChange.send()
        act("回复代理请求") {
            let requestedAt = self.transcriptVersion
            do {
                let result = try await self.client.application(self.peer, operation: .reply) {
                    try $0.replyRuntimeInteraction(runtimeId: runtime, conversationId: conversation, interactionId: id, reply: reply)
                }
                request.finishReply()
                if !request.sendsMessage { self.settleRequest(request) }
                self.apply(result, requestedAt: requestedAt)
                ProblemStore.shared.recover(key: "interaction:" + id, origin: .conversation(self.target), work: ProblemWork.current)
            } catch {
                if case .Diagnostic(_, let code, _, _, _, let failureClass, _)? = error as? BindingError,
                   !request.sendsMessage && (failureClass == .stale || code == "runtime_operation_completed") {
                    request.finishReply()
                    self.settleRequest(request)
                    ProblemStore.shared.recover(key: "interaction:" + id, origin: .conversation(self.target), work: ProblemWork.current)
                } else {
                    request.failReply(conversationFailure(error))
                    ProblemStore.shared.record(error, source: "回复代理请求", context: self.problemContext, origin: .conversation(self.target), work: ProblemWork.current, key: "interaction:" + id)
                }
            }
        }
    }
}
