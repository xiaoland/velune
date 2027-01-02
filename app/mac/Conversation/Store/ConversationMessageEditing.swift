import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func editability(of messageID: String) -> EditableMessage? {
        guard !isPreview, !isDraft, let snapshot else { return nil }
        let id = snapshot.confirmedMessageID(messageID)
        return snapshot.followUp.editable.first { $0.messageId == id }
    }
    func message(id: String) -> DeliveredMessage? { snapshot?.messages.first { $0.id == id } }
    var canFork: Bool { !isPreview && !isDraft && !composerTargetClosed && !isForking && !isOpeningConversation && !isShuttingDown }
    func prepareMessageEditing(_ messageID: String, ready: @escaping (MessageEdit.Source) -> Void) {
        prepareMessageRevision(messageID) { [weak self] in
            guard let self, let snapshot,
                  let source = MessageEdit.Source(device: device, snapshot: snapshot, messageID: messageID) else { return }
            ready(source)
        }
    }

    func refreshMessageEditingState(_ messageID: String, reloaded: @escaping (MessageEdit.Refresh) -> Void) {
        guard !isPreview, let runtime = snapshot?.conversation.runtimeID,
              let conversation = loadedConversationID, let transport else {
            reloaded(.failed(L10n.text("原会话暂时无法重新读取，编辑副本仍保留。")))
            return
        }
        let id = snapshot?.confirmedMessageID(messageID) ?? messageID
        let scope = projectionScope()
        enqueue(.readEditingState, { try transport.refreshConversation(runtimeID: runtime, conversationID: conversation) },
                consumeReceipt: { result in
            switch result {
            case .success(let value):
                let revision = value.snapshot.flatMap { snapshot in
                    let confirmed = resolveMessageIdentity(messageId: id, confirmations: snapshot.messageIdentityConfirmations)
                    return snapshot.followUp.editable.first { $0.messageId == confirmed }?.revision
                }
                // Receipts arrive before the store installs the corresponding projection.
                DispatchQueue.main.async { reloaded(revision.map(MessageEdit.Refresh.editable) ?? .unavailable) }
            case .failure(let error): reloaded(.failed(AppProblem.failure(error).localizedDetail))
            }
        }, onRejected: { reloaded(.failed($0.localizedDescription)) }) { [weak self] value in
            self?.applySnapshotResult(value, scope: scope)
        }
    }

    private func prepareMessageRevision(_ messageID: String, ready: @escaping () -> Void) {
        guard let choice = editability(of: messageID) else { return }
        guard choice.revision == nil else {
            ready()
            return
        }
        let expected = loadedAddress
        refreshMessageEditingState(messageID) { [weak self] result in
            guard let self, loadedAddress == expected else { return }
            switch result {
            case .failed(let issue): recordProblem(issue)
            case .editable where editability(of: messageID)?.revision != nil: ready()
            case .unavailable, .editable:
                recordProblem(L10n.text("当前无法确认完整的编辑来源，请在本轮结束后重试。"))
            }
        }
    }
    func restoreMessageEditingChoices(_ kept: ConversationChoices) -> Bool {
        guard let runtimeID = kept.runtimeID, let targetID = loadedConversationID,
              composerTargetIssue == nil,
              device.enabledRuntimeInstances.contains(where: { $0.id == runtimeID }),
              let choices = messageEditingTargetChoices(kept, base: composerTargetChoices) else { return false }
        device.composerInputs.saveTarget(targetID, choices: choices, userEdit: true)
        refreshNextTurn()
        return true
    }
    func messageEditingTargetChoices(_ kept: ConversationChoices, base: ComposerTargetChoices?) -> ComposerTargetChoices? {
        guard let runtime = kept.runtimeID, let owner = device.composerInputs.ownerID else { return nil }
        var raw = base ?? ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false)
        raw.runtimeId = runtime; raw.runtimeOwnerId = owner; raw.choiceEdited = true
        raw.choices.removeAll { $0.ownerId == owner && $0.runtimeId == runtime }
        raw.choices.append(.init(ownerId: owner, runtimeId: runtime, choice: kept.choice(for: runtime)))
        return raw
    }
    var messageEditingRuntimeID: String? { snapshot?.contextRuntimeID }

    var isDeletingMessage: Bool { pendingOperations[.delete] != nil }

    func canDeleteMessage(_ id: String) -> Bool {
        guard !composerTargetClosed, !isShuttingDown, !isOpeningConversation, !isForking, !isDeletingMessage, !isGenerating, let choice = editability(of: id) else { return false }
        return choice.deleteOnly || choice.deleteFollowing
    }

    func confirmDeleteMessage(_ id: String) {
        guard canDeleteMessage(id) else { return }
        prepareMessageRevision(id) { [weak self] in self?.confirmPreparedDeletion(id) }
    }

    private func confirmPreparedDeletion(_ id: String) {
        guard canDeleteMessage(id), let choice = editability(of: id),
              let message = snapshot?.versionedMessage(choice), let transport else { return }
        let currentGeneration = generation
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = L10n.text("删除这条用户消息？")
        alert.informativeText = L10n.text("仅删除此条会保留后续回复和工具记录。删除此条及之后会截断后续历史。原始会话保留可恢复副本；此操作不会生成新回复。")
        var modes: [MessageDeletionScope] = []
        if choice.deleteOnly { alert.addButton(withTitle: L10n.text("仅删除此条")); modes.append(.messageOnly) }
        if choice.deleteFollowing { alert.addButton(withTitle: L10n.text("删除此条及之后")); modes.append(.includingFollowing) }
        alert.addButton(withTitle: L10n.text("取消"))
        let index = alert.runModal().rawValue - NSApplication.ModalResponse.alertFirstButtonReturn.rawValue
        guard modes.indices.contains(index), generation == currentGeneration,
              loadedConversationID == message.reference.conversationId, snapshot?.conversation.runtimeID == message.reference.runtimeId,
              canDeleteMessage(id), editability(of: id)?.revision == message.revision else { return }
        let scope = modes[index]
        enqueueSnapshot(.delete, {
            try transport.deleteUserMessage(message, scope: scope)
        }, scope: projectionScope())
    }

    private func editedTarget(for edit: MessageEdit, next: NextTurn) -> EditedTarget? {
        var kept = edit.choices
        kept.choices[next.runtimeId] = next.deliveryChoice
        let replaces = edit.placement == .inPlace
        guard let choices = messageEditingTargetChoices(kept, base: replaces ? composerTargetChoices : nil) else { return nil }
        let inputs = device.composerInputs
        let id = edit.source.address.conversationID
        let revision: UInt64?
        if !replaces { revision = nil }
        else if let pending = inputs.pendingTarget(for: id) { revision = pending.revision }
        else { revision = inputs.targetRecord(for: id)?.revision }
        return EditedTarget(choices: choices, expectedRevision: revision)
    }

    func editMessage(_ edit: MessageEdit, sourceProjection: @escaping (SnapshotResult) -> Void,
                     completion: @escaping (MessageEdit.Outcome) -> Void) {
        let id = edit.source.message.id
        guard loadedAddress == edit.source.address, messageEditingRuntimeID == edit.source.contextRuntimeID,
              snapshot?.conversation.runtimeID == edit.source.original.reference.runtimeId, editability(of: id) != nil else {
            completion(.failed(L10n.text("原消息暂时不能编辑，修改仍保留。")))
            return
        }
        guard let next = resolve(kept: edit.choices, editingMessageID: id), next.canStart else {
            completion(.failed(L10n.text("执行配置尚未就绪，请稍后重试。"))); return
        }
        guard let transport else { completion(.failed(L10n.text("执行端未连接，修改仍保留。"))); return }
        guard !submissionInProgress, !isForking else { completion(.failed(L10n.text("请等待本轮启动完成后重试。"))); return }
        guard !next.chosenPermissionUnavailable else {
            completion(.failed(L10n.text("所选权限模式不可用，请重新选择"))); return
        }
        guard let target = editedTarget(for: edit, next: next) else {
            completion(.failed(L10n.text("执行配置尚未就绪，请稍后重试。"))); return
        }
        let inputs = device.composerInputs
        let submission = MessageEdit.Submission(edit, next: next, target: target)
        let submissionID = composerSubmissionId(nonce: UUID().uuidString.lowercased())
        let persistCheck = inputs.prepareSubmissionCheck(submissionID)
        let scope = projectionScope()
        enqueue(.edit, {
            try persistCheck?()
            return try transport.editMessage(submission, submissionID: submissionID)
        }, prepare: {
            startEdit(fork: submission.placement == .fork)
        }, consumeReceipt: { [weak self] result in
            self?.finishEdit()
            switch result {
            case .success(let edited):
                if let sync = edited.target {
                    inputs.acceptEditedTarget(sync, choices: submission.target.choices,
                                              expectedRevision: submission.target.expectedRevision)
                }
                let value = edited.result
                if submission.placement == .inPlace { sourceProjection(value) }
                if let receipt = value.continuation { self?.observeContinuation(receipt) }
                inputs.observeSubmission(submissionID) { _ in }
                switch edited.outcome {
                case .unknown(let failure, _):
                    completion(.unconfirmed(failure.message))
                    return
                case .notSent(let failure, _):
                    self?.recordProblem(L10n.diagnostic(failure.message))
                    completion(.failure(AppProblem.failure(TransportError.observation(failure))))
                    return
                case .sent, .accepted: break
                }
                switch submission.placement {
                case .fork:
                    self?.device.noteForkCompleted()
                    completion(.forked(value))
                case .inPlace: completion(.replaced)
                }
            case .failure(let error):
                let problem = AppProblem.failure(error)
                // The first answer ends this attempt. A later one must not disturb a newer attempt.
                var reported = false
                func report(_ outcome: MessageEdit.Outcome) {
                    guard !reported else { return }
                    reported = true
                    completion(outcome)
                }
                if problem.isEditHistoryConflict { report(.failure(problem)) }
                inputs.observeSubmission(submissionID, pending: { report(.unconfirmed(problem.detail)) }) { [weak self] receipt in
                    switch receipt.status {
                    case .accepted:
                        self?.requestProjectionResync()
                        report(submission.placement == .inPlace ? .replaced : .unconfirmed(problem.detail))
                    case .notSent: report(.failed(problem.detail))
                    case .unknown, .registered, .dispatching: report(.unconfirmed(problem.detail))
                    }
                }
            }
        }, onRejected: { completion(.failed($0.localizedDescription)) },
           presentFailure: { !AppProblem.failure($0).isEditHistoryConflict }) { [weak self] edited in
            if submission.placement == .inPlace { self?.applySnapshotResult(edited.result, scope: scope) }
        }
    }
    func forkConversation(through messageID: String, forked: @escaping (SnapshotResult) -> Void) {
        guard canFork, let runtimeID = snapshot?.conversation.runtimeID, let conversationID = loadedConversationID, let transport else { return }
        enqueue(.fork, {
            return try transport.forkConversation(runtimeID: runtimeID, conversationID: conversationID, messageID: messageID)
        }, prepare: { setForkPending(true) }, consumeReceipt: { [weak self] result in
            guard let self else { return }
            setForkPending(false)
            if case .success(let value) = result {
                device.noteForkCompleted()
                if !composerTargetClosed { forked(value) }
            }
        }) { _ in }
    }
}
