import Foundation

extension ConversationModel {
    func editability(_ messageID: String) -> EditableMessage? {
        guard let snapshot else { return nil }
        let id = resolveMessageIdentity(messageId: messageID, confirmations: snapshot.messageIdentityConfirmations)
        return snapshot.followUp.editable.first { $0.messageId == id && $0.revision != nil }
    }

    /// The user message a completed turn ending in this message forks at.
    func forkPoint(_ messageID: String) -> String? {
        guard let current = snapshot, current.followUp.canFork else { return nil }
        return current.transcriptTurns.first { $0.segments.compactMap(\.reply).last?.messageId == messageID && $0.canFork }?.userMessageId
    }

    func mayEdit(_ messageID: String) -> Bool { editability(messageID) != nil }
    func deletion(_ messageID: String) -> HistoryDeletion? {
        guard !isRunning, !composer.discardingDraft,
              let editable = editability(messageID), let revision = editable.revision,
              editable.deleteOnly || editable.deleteFollowing else { return nil }
        return .init(messageID: messageID, revision: revision, only: editable.deleteOnly,
                     following: editable.deleteFollowing, followingTurns: editable.followingTurns)
    }

    func deleteHistory(_ deletion: HistoryDeletion, scope: HistoryDeletion.Scope) {
        let truncate = scope == .messageAndFollowing
        guard deletingHistory == nil, let current = snapshot, self.deletion(deletion.messageID) == deletion,
              truncate ? deletion.following : deletion.only else {
            failure = L10n.text("历史已变化，请重新选择删除范围")
            return
        }
        beginHistoryDeletion(deletion.messageID)
        act("删除消息") {
            defer { self.finishHistoryDeletion() }
            do {
                let requestedAt = self.transcriptVersion
                do {
                    let result = try await self.client.application(self.peer, operation: .conversationWrite) {
                        try $0.deleteUserMessage(runtimeId: current.conversation.runtimeId, conversationId: current.conversation.id,
                                                 messageId: deletion.messageID, truncate: truncate, expectedRevision: deletion.revision)
                    }
                    self.apply(result, requestedAt: requestedAt)
                    ProblemStore.shared.recover(key: "delete-history:" + deletion.messageID, origin: .conversation(self.target), work: ProblemWork.current)
                } catch BindingError.Diagnostic(_, _, _, _, _, .stale, _) {
                    try await self.readFullTranscript(current, requestedAt: self.transcriptVersion)
                    let detail = L10n.text("历史已变化，请重新选择删除范围")
                    self.failHistoryDeletion(HistoryDeletionFailure(deletion: deletion, scope: scope, detail: detail))
                    self.failure = detail
                    return
                }
            } catch {
                self.failHistoryDeletion(HistoryDeletionFailure(deletion: deletion, scope: scope, detail: conversationFailure(error)))
                self.report(error, source: "删除消息", work: ProblemWork.current, key: "delete-history:" + deletion.messageID)
            }
        }
    }
    func mayFork(_ messageID: String) -> Bool { forkPoint(messageID) != nil }
    func requestEdit(_ messageID: String) {
        guard editability(messageID) != nil else {
            failure = snapshot?.followUp.editUnavailableReason.map(L10n.diagnostic) ?? L10n.text("这条消息现在不能编辑")
            return
        }
        beginEdit(messageID)
    }
    func requestFork(_ messageID: String) {
        guard let point = forkPoint(messageID) else { failure = L10n.text("这一轮现在不能分叉"); return }
        forkRequest = point
    }

    func beginEdit(_ messageID: String) {
        guard editing == nil, let eligibility = editability(messageID), let message = message(eligibility.messageId),
              let revision = eligibility.revision else { return }
        failure = nil
        editing = HistoryEdit(message: message, inPlace: eligibility.inPlace, revision: revision, followingTurns: eligibility.followingTurns,
                              inPlaceUnavailable: snapshot?.followUp.editInPlaceUnavailableReason.map(L10n.diagnostic))
    }

    /// Sends the edited text with the original attachments. A history that
    /// changed meanwhile keeps the edit open against the new revision, to be
    /// confirmed again; a fork opens the new conversation.
    func submitEdit(_ text: String, placement: EditPlacement, execution: NextTurn? = nil, opened: @escaping (ConversationTarget) -> Void) {
        guard !submittingEdit, let edit = editing, let current = snapshot, let eligibility = editability(edit.id),
              placement == .fork || eligibility.inPlace else { return }
        submittingEdit = true
        act("编辑消息") {
            defer { self.submittingEdit = false }
            let attachments = try await self.preservedAttachments(of: edit.message, in: current)
            let turn = ComposedTurn(text: text, effort: execution?.deliveryChoice?.effort,
                                    permissionMode: execution?.deliveryChoice?.permissionMode,
                                    attachments: attachments.map { "composer:" + $0.id })
            let reference = BindingMessageReference(runtimeId: current.conversation.runtimeId, conversationId: current.conversation.id, messageId: edit.message.id)
            let requestedAt = self.transcriptVersion
            let submissionID = composerSubmissionId(nonce: UUID().uuidString.lowercased())
            self.editing?.deliverySubmissionID = submissionID
            self.composer.pendingEditSubmissionIDs.append(submissionID)
            self.composer.changed()
            let edited: EditedMessage
            do {
                edited = try await self.client.application(self.peer, operation: .conversationWrite) {
                    let context = ComposerContextKey.conversation(ownerId: try $0.composerOwnerId(), conversationId: reference.conversationId)
                    _ = try $0.manageComposerInputs(operation: .registerEditSubmission(
                        submissionId: submissionID, context: context, content: .init(text: text, attachments: attachments)))
                    return try $0.editMessageWithRuntime(message: reference, placement: placement, targetRuntimeId: execution?.runtimeId,
                                                         selection: execution?.deliveryModel, turn: turn, expectedRevision: edit.revision,
                                                         target: nil, submissionId: submissionID)
                }
            } catch BindingError.Diagnostic(_, _, _, _, _, .stale, _) {
                try await self.readFullTranscript(current, requestedAt: self.transcriptVersion)
                guard let eligibility = self.editability(edit.message.id), let revision = eligibility.revision else {
                    self.failure = self.snapshot?.followUp.editUnavailableReason.map(L10n.diagnostic)
                        ?? L10n.text("暂时无法确认原消息的编辑状态；编辑副本仍保留。")
                    return
                }
                self.editing?.revision = revision
                self.editing?.historyChanged = true
                self.editing?.deliverySubmissionID = nil
                return
            } catch {
                let receipt = try? await self.client.application(self.peer, operation: .conversationWrite) {
                    try $0.manageComposerInputs(operation: .querySubmission(submissionId: submissionID)).submission
                }
                if receipt?.status == .accepted {
                    self.editing = nil
                    try await self.readFullTranscript(current, requestedAt: self.transcriptVersion)
                    return
                }
                if receipt?.status != .notSent { self.editing?.deliveryUnconfirmed = true }
                throw error
            }
            switch edited.outcome {
            case .unknown(let failure, _):
                self.editing?.deliveryUnconfirmed = true
                if placement == .inPlace, edited.result.snapshot != nil {
                    self.apply(edited.result, requestedAt: requestedAt)
                }
                throw ContinuationIssue(detail: failure.message)
            case .notSent(let failure, _):
                self.editing?.deliveryUnconfirmed = false
                if placement == .inPlace, edited.result.snapshot != nil {
                    self.apply(edited.result, requestedAt: requestedAt)
                }
                throw ContinuationIssue(detail: failure.message)
            case .sent, .accepted: break
            }
            self.editing = nil
            if placement == .fork, let created = edited.result.snapshot {
                opened(ConversationTarget(created.conversation, peer: self.peer))
            } else {
                self.apply(edited.result, requestedAt: requestedAt)
            }
        }
    }

    func reconcileHistoryEdit() async {
        guard !submittingEdit else { return }
        for id in composer.pendingEditSubmissionIDs {
            let receipt = try? await client.application(peer, operation: .conversationWrite) {
                try $0.manageComposerInputs(operation: .querySubmission(submissionId: id)).submission
            }
            guard let status = receipt?.status, status != .registered, status != .dispatching else { continue }
            composer.pendingEditSubmissionIDs.removeAll { $0 == id }
            composer.changed()
            if !submittingEdit, editing?.deliverySubmissionID == id { applyHistoryEditReceipt(status) }
        }
    }

    private func applyHistoryEditReceipt(_ status: ComposerSubmissionStatus) {
        switch status {
        case .accepted:
            editing = nil
            if let snapshot { Task { try? await readFullTranscript(snapshot, requestedAt: transcriptVersion) } }
        case .notSent:
            editing?.deliverySubmissionID = nil
            editing?.deliveryUnconfirmed = false
        case .unknown:
            editing?.deliverySubmissionID = nil
            editing?.deliveryUnconfirmed = true
        default: break
        }
    }

    /// The original images and files are uploaded again so an edit never drops them.
    private func preservedAttachments(of original: DeliveredMessage, in current: DeliveredSnapshot) async throws -> [ComposerAttachment] {
        let attached = original.blocks.enumerated().filter { $0.element.isAttachment }
        guard !attached.isEmpty else { return [] }
        let runtime = current.contextRuntimeId, conversation = current.conversation.id
        var loaded: DeliveredMessage?
        if attached.contains(where: { if case .image(_, .data(.deferred)) = $0.element { true } else { false } }) {
            loaded = try await client.application(peer, operation: .conversationRead) {
                try $0.messagePayloads(runtimeId: runtime, conversationId: conversation, messageIds: [original.id])
            }.first { $0.id == original.id }
            if let loaded, loaded.stamp != original.stamp { throw MobileError.rejected(L10n.text("原消息已有更新，请重新打开编辑")) }
        }
        var references: [ComposerAttachment] = []
        for (index, block) in attached {
            let name = block.attachmentName(index)
            var bytes: Data?
            if case .image(_, .data(let payload)) = block {
                var inline: String?
                if case .inline(let text) = payload { inline = text }
                else if let loaded, loaded.blocks.indices.contains(index), case .image(_, .data(.inline(let text))) = loaded.blocks[index] { inline = text }
                if let inline {
                    guard let decoded = Data(base64Encoded: inline, options: .ignoreUnknownCharacters), !decoded.isEmpty else {
                        throw MobileError.rejected(L10n.text("无法保留原附件“{value}”：原图片数据无法解码", name))
                    }
                    bytes = decoded
                }
            }
            let content: Data
            if let bytes { content = bytes } else {
                content = try await client.application(peer, operation: .conversationRead) {
                    try $0.readAttachment(runtimeId: runtime, conversationId: conversation, messageId: original.id, blockIndex: UInt32(index)).bytes
                }
            }
            guard !content.isEmpty else { throw MobileError.rejected(L10n.text("无法保留原附件“{value}”：内容为空", name)) }
            references.append(try await client.application(peer, operation: .conversationWrite) {
                try $0.uploadComposerAttachment(name: name, bytes: content)
            })
        }
        return references
    }
}
