#if VELUNE_DEV_CHECKS
import AppKit
import Combine
import VeluneBindings

extension ConversationStore {
    static func checkPendingSendCancellation(_ inspect: (ConversationWindowModel) -> Void) {
        let window = ConversationWindowModel(application: DeviceStore.preview(), kind: .workspace)
        let store = window.focused.store
        let cancellation = VeluneSendCancellation()
        let previous = PendingDelivery(.queue)
        store.beginDelivery(previous)
        precondition(!store.executionStarting && store.composerRequest == .queueing)
        let sending = PendingDelivery(.send(cancellation))
        store.beginDelivery(sending)
        store.finishDelivery(previous)
        store.checkAccess.isLoading = true
        precondition(store.executionStarting && store.canCancel && !store.canSend)
        inspect(window)
        precondition(cancellation.isCancelled() && store.isStopping && !store.canCancel,
                     "发送等待期间原生停止按钮必须直接设置取消信号，不能等待操作队列")
        if let value = store.checkAccess.snapshot { store.checkAccess.apply(value) }
        precondition(store.isStopping, "创建会话的迟到空闲快照不能撤销取消意图")
        store.finishDelivery(sending)
        store.checkAccess.isLoading = false
        store.checkAccess.stopRequested = false
        precondition(!store.executionStarting && store.pendingSendCancellation == nil)
        FileHandle.standardError.write(Data("PASS pending send: native stop remains enabled during loading, cancellation immediate and late idle snapshot preserved\n".utf8))
    }

    func prepareSyntheticComposerTargetForAdmissionCheck() {
        precondition(!isPreview && !checkAccess.started && device.composerInputs.ownerID == "preview"
                     && device.composerInputs.state == nil && checkAccess.composerTargetRequestID == nil
                     && !checkAccess.hasPendingModelCatalogReads,
                     "合成提交检查不能混用真实输入权威或在途运行时请求")
        precondition(device.runtimeTypes.allSatisfy { !$0.sessionOptions },
                     "合成提交检查不能触发原生会话选项请求")
        let model = RuntimeModel(selection: .native(providerId: "sample", modelId: "sample-native"), name: "Synthetic",
                                 reasoningEfforts: [], isDefault: true)
        for runtime in device.enabledRuntimeInstances { checkAccess.seedModelCatalog(.ready([model]), runtimeID: runtime.id) }
        guard let request = checkAccess.composerTargetRequest else {
            preconditionFailure("合成提交检查必须先采纳完整会话快照")
        }
        checkAccess.preparePreviewComposerTarget(request)
        precondition(composerTargetIssue == nil && checkAccess.composerTargetRequestID == nil
                     && !checkAccess.hasPendingModelCatalogReads,
                     "合成目标必须通过原有执行配置解析且不启动运行时请求")
    }
}

extension ConversationStore {
    static func checkOutgoingAdmissionLifecycle(home: URL, inspect: (ConversationWindowModel, String) -> Void) {
        precondition(!MacNativePersistenceGate.isEnabled)
        precondition(home.path.hasPrefix("/tmp/") || home.path.hasPrefix("/private/tmp/"))
        let device = DeviceStore.preview()
        let window = ConversationWindowModel(application: device, kind: .workspace)
        let store = window.focused.store
        let summary = ConversationSummary(id: "queue-fixture", title: .native("合成提交与队列"), updatedAtUnixMs: nil,
            createdAtUnixMs: nil, runtimeId: "sample-instance", cwd: nil, canRename: false, canDelete: false,
            parentConversationId: nil, nativeReadState: nil)
        let history = DeliveredMessage(id: "history-user", role: .user, blocks: [.text(text: "已有原生用户消息，始终保留。")])
        func snapshot(_ sequence: UInt64, queue: [QueuedMessage] = [], sent: [DeliveredMessage] = [],
                      runState: RunState = .running) -> DeliveredSnapshot {
            let messages = [history] + sent
            var followUp = FollowUp()
            followUp.queue = queue
            return DeliveredSnapshot(cursor: .init(generation: 701, sequence: sequence), base: nil,
                messageIds: messages.map(\.id), messages: messages, conversation: summary,
                contextRuntimeId: "sample-instance", resourceId: nil, modelRecordKey: nil, runState: runState,
                transcriptTurns: [], usage: .init(), transcriptItems: messages.map { .message(id: "message:" + $0.id, messageId: $0.id) },
                transcriptOutline: messages.map { .init(id: "message:" + $0.id, messageId: $0.id) },
                transcriptMessageIdentities: messages.map { .init(id: "message:" + $0.id, messageId: $0.id) },
                messageIdentityConfirmations: [], pendingInteractions: [],
                actions: .init(inputAccess: .editable, canSend: runState == .idle, canCancel: runState == .running, canSwitch: false),
                followUp: followUp, subAgents: [], collaborators: [])
        }
        func apply(_ value: DeliveredSnapshot) { store.checkAccess.apply(BindingMapping.snapshot(value)) }
        func assertTranscript(_ messages: [DeliveredMessage]) {
            precondition(store.transcript.rows.map(\.message.id) == messages.map(\.id),
                         "transcript must contain exactly the projected messages in order")
        }
        func enqueueFixture(_ operation: @escaping () throws -> SnapshotResult, consumeReceipt: @escaping (Result<SnapshotResult, Error>) -> Void) {
            let scope = store.checkAccess.projectionScope()
            store.checkAccess.enqueue(operation, consumeReceipt: consumeReceipt) { value in
                store.checkAccess.applySnapshotResult(value, scope: scope)
            }
        }
        func receipt(_ id: String, _ value: SnapshotResult, beforeProjection: (() -> Void)? = nil) {
            var consumed = false
            enqueueFixture({ value }, consumeReceipt: { result in
                guard case .accepted = store.checkAccess.settleSubmission(id, result: result, conversationID: summary.id)
                else { preconditionFailure("synthetic receipt failed") }
                beforeProjection?()
                consumed = true
            })
            let end = Date().addingTimeInterval(8)
            while !consumed, Date() < end { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
            precondition(consumed && !store.checkAccess.isLoading, "synthetic business receipt must settle")
        }
        apply(snapshot(1))
        let queueInput = window.composer(for: window.focused)
        queueInput.fillIfEmpty("仅排队：尚未派发，不应进入消息列表。", attachments: [])
        let queuedDraft = queueInput.captureDraft()
        let queued = store.checkAccess.outgoing.begin(text: queueInput.submission, attachments: [], queued: true)
        let queuedDelivery = PendingDelivery(.queue)
        store.beginDelivery(queuedDelivery)
        precondition(store.pendingQueuedMessages.isEmpty && store.followUp.queue.isEmpty)
        precondition(ComposerContext(tab: window.focused, model: queueInput).submission().action == .queueing && !ComposerContext(tab: window.focused, model: queueInput).submission().enabled)
        assertTranscript([history])
        inspect(window, "pending-queue-input-retained")
        let canonical = QueuedMessage(id: "queue-A", submissionId: queued, text: "仅排队：尚未派发，不应进入消息列表。", attachments: [])
        receipt(queued, SnapshotResult(snapshot: snapshot(2, queue: [canonical]), submissionReceipt: .queued(queueId: canonical.id))) {
            store.finishDelivery(queuedDelivery)
            queuedDraft.clearIfUnchanged()
            precondition(queueInput.isEmpty, "successful queue admission consumes the unchanged captured input")
            precondition(store.followUp.queue.isEmpty, "receipt consumer must precede projection installation")
            precondition(store.pendingQueuedMessages.isEmpty,
                         "queue receipt must use its own projection, not the old Store snapshot")
        }
        precondition(store.followUp.queue.map(\.id) == [canonical.id])
        inspect(window, "accepted-queue")

        apply(snapshot(3))
        let racing = store.checkAccess.outgoing.begin(text: "忙闲竞态：核心将这次发送实际接纳为排队。", attachments: [], sendingFrom: store.checkAccess.snapshot)
        let racingDelivery = PendingDelivery(.send(VeluneSendCancellation()))
        store.beginDelivery(racingDelivery)
        precondition(store.transcript.previews.first?.id == racing && store.transcript.previews.first?.status == .sending)
        assertTranscript([history])
        let find = TranscriptFind()
        find.query = "忙闲竞态"
        precondition(find.matches(in: store.transcript).isEmpty, "pending submission cannot appear in history search")
        precondition(ComposerContext(tab: window.focused, model: queueInput).submission().action == .sending)
        inspect(window, "sending-without-native-message")
        let raced = QueuedMessage(id: "queue-race", submissionId: racing, text: "忙闲竞态：核心将这次发送实际接纳为排队。", attachments: [])
        apply(snapshot(4, queue: [raced]))
        precondition(store.pendingQueuedMessages.isEmpty && store.followUp.queue.count == 1,
                     "poll-before-ACK must transfer the same submission only to the queue")
        assertTranscript([history])
        inspect(window, "poll-before-ack")
        let dispatched = DeliveredMessage(id: "native-dispatched", role: .user, blocks: [.text(text: raced.text)])
        apply(snapshot(5, sent: [dispatched]))
        receipt(racing, SnapshotResult(snapshot: snapshot(4, queue: [raced]), submissionReceipt: .queued(queueId: raced.id))) {
            store.finishDelivery(racingDelivery)
        }
        precondition(store.checkAccess.snapshot?.cursor?.sequence == 5 && store.followUp.queue.isEmpty && store.pendingQueuedMessages.isEmpty,
                     "late queued ACK must neither overwrite a newer dispatch nor resurrect its placeholder")
        assertTranscript([history, dispatched])
        inspect(window, "dispatched-late-ack")

        let failure = store.checkAccess.outgoing.begin(text: "已由轮询确认受理，迟到错误不得恢复草稿。", attachments: [], queued: true)
        let admitted = QueuedMessage(id: "queue-admitted", submissionId: failure, text: "已由轮询确认受理，迟到错误不得恢复草稿。", attachments: [])
        let releaseFailure = DispatchSemaphore(value: 0)
        var failureSettled = false, restoredDrafts = 0
        enqueueFixture({ () throws -> SnapshotResult in
            _ = releaseFailure.wait(timeout: .now() + 8)
            throw TransportError.rejected("合成 RPC 投影失败")
        }, consumeReceipt: { result in
            guard case .failure = result else { preconditionFailure("synthetic RPC must fail") }
            if case .interrupted = store.checkAccess.settleSubmission(failure, result: result, conversationID: summary.id) { restoredDrafts += 1 }
            failureSettled = true
        })
        apply(snapshot(6, queue: [admitted], sent: [dispatched]))
        releaseFailure.signal()
        let failureDeadline = Date().addingTimeInterval(8)
        while !failureSettled, Date() < failureDeadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(failureSettled && restoredDrafts == 0 && store.pendingQueuedMessages.isEmpty,
                     "poll-confirmed admission must forbid draft restoration after a real RPC-lane failure")
        inspect(window, "admitted-before-rpc-failure")

        let unavailable = store.checkAccess.outgoing.begin(text: "已受理，投影暂时不可用。", attachments: [], queued: true)
        receipt(unavailable, SnapshotResult(snapshot: nil, submissionReceipt: .queued(queueId: "queue-no-projection")))
        precondition(store.loadedConversationID == "queue-fixture" && store.checkAccess.snapshot?.cursor?.sequence == 6 && store.transcript.rows.count == 2,
                     "successful admission with unavailable projection must retain the current conversation and native transcript")
        precondition(store.pendingQueuedMessages.map(\.id) == ["queue-no-projection"])
        let recoveredQueue = QueuedMessage(id: "queue-no-projection", submissionId: unavailable, text: "已受理，投影暂时不可用。", attachments: [])
        apply(snapshot(7, queue: [admitted, recoveredQueue], sent: [dispatched]))
        precondition(store.pendingQueuedMessages.isEmpty && store.followUp.queue.count == 2)

        apply(snapshot(8))
        let immediateInput = "空闲即时派发：原生消息先于受理回执到达。"
        queueInput.fillIfEmpty(immediateInput, attachments: [])
        let immediateDraft = queueInput.captureDraft()
        let immediateToken = store.checkAccess.outgoing.begin(text: immediateInput, attachments: [], queued: true)
        let immediateDelivery = PendingDelivery(.queue)
        store.beginDelivery(immediateDelivery)
        let immediateNative = DeliveredMessage(id: "native-before-ack", role: .user, blocks: [.text(text: immediateInput)])
        apply(snapshot(9, sent: [immediateNative]))
        precondition(store.followUp.queue.isEmpty && store.pendingQueuedMessages.isEmpty,
                     "a queue intent dispatched while idle must not manufacture a queue row beside the native echo")
        assertTranscript([history, immediateNative])
        precondition(queueInput.submission == immediateInput)
        inspect(window, "immediate-native-before-ack")
        receipt(immediateToken, SnapshotResult(snapshot: snapshot(9, sent: [immediateNative]), submissionReceipt: .sending)) {
            store.finishDelivery(immediateDelivery)
            immediateDraft.clearIfUnchanged()
        }
        precondition(store.followUp.queue.isEmpty && queueInput.isEmpty)
        apply(snapshot(10, sent: [immediateNative], runState: .idle))
        let interrupted = store.checkAccess.outgoing.begin(text: "原生端尚未产生消息就停止。", attachments: [], sendingFrom: store.checkAccess.snapshot)
        let interruptedDelivery = PendingDelivery(.send(VeluneSendCancellation()))
        store.beginDelivery(interruptedDelivery)
        receipt(interrupted, SnapshotResult(snapshot: snapshot(11, sent: [immediateNative]), submissionReceipt: .sending)) {
            store.finishDelivery(interruptedDelivery)
        }
        precondition(store.checkAccess.snapshot?.runState == .running && store.transcript.previews.first?.id == interrupted
                     && store.transcript.previews.first?.status == .accepted)
        inspect(window, "accepted-without-native-message")
        apply(snapshot(12, sent: [immediateNative], runState: .idle))
        assertTranscript([history, immediateNative])
        precondition(store.transcript.previews.isEmpty && store.followUp.queue.isEmpty && store.pendingQueuedMessages.isEmpty)
        inspect(window, "stopped-without-native-message")

        // A send that ended without an answer stays in place, marked, until its receipt settles.
        for delivered in [true, false] {
            let unanswered = store.checkAccess.outgoing.begin(text: "连接中断，等待核对。", attachments: [], sendingFrom: store.checkAccess.snapshot)
            store.checkAccess.outgoing.markUnconfirmed(unanswered)
            precondition(store.transcript.previews.map(\.id) == [unanswered] && store.transcript.previews.first?.status == .unconfirmed)
            if delivered {
                inspect(window, "unconfirmed-message")
                store.checkAccess.outgoing.confirm(unanswered)
                precondition(store.transcript.previews.first?.status == .accepted)
            }
            store.checkAccess.outgoing.remove(unanswered)
            precondition(store.transcript.previews.isEmpty)
        }

        try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        let rejectedAttachment = home.appendingPathComponent("notes.txt")
        try! Data("isolated attachment".utf8).write(to: rejectedAttachment)
        let rejectedText = "运行时拒绝，恢复正文和附件。"
        queueInput.fillIfEmpty(rejectedText, attachments: [rejectedAttachment])
        let rejected = store.checkAccess.outgoing.begin(text: rejectedText, attachments: [rejectedAttachment.path], sendingFrom: store.checkAccess.snapshot)
        let rejectedDraft = queueInput.captureDraft()
        rejectedDraft.clearIfUnchanged()
        precondition(store.transcript.previews.first?.id == rejected && store.transcript.previews.first?.status == .sending
                     && store.transcript.previews.first?.blocks.contains(.file(path: rejectedAttachment.path)) == true
                     && store.transcript.userRows.count == 2)
        inspect(window, "sending-with-attachment")
        var rejectedSettled = false
        enqueueFixture({ throw TransportError.rejected("运行时明确拒绝此次输入") }, consumeReceipt: { result in
            guard case .interrupted(nil, .rejected) = store.checkAccess.settleSubmission(rejected, result: result, conversationID: summary.id)
            else { preconditionFailure("rejection must restore the draft") }
            precondition(rejectedDraft.restoreIfUnchanged())
            rejectedSettled = true
        })
        let rejectionDeadline = Date().addingTimeInterval(8)
        while !rejectedSettled, Date() < rejectionDeadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(rejectedSettled && queueInput.submission == rejectedText && queueInput.attachments == [rejectedAttachment])
        assertTranscript([history, immediateNative])
        inspect(window, "rejected-draft-restored")

        let early = store.checkAccess.outgoing.begin(text: immediateInput, attachments: [], sendingFrom: store.checkAccess.snapshot)
        precondition(store.transcript.previews.first?.id == early)
        let earlyNative = DeliveredMessage(id: "native-second-identical-input", role: .user, blocks: [.text(text: immediateInput)])
        apply(snapshot(13, sent: [immediateNative, earlyNative]))
        assertTranscript([history, immediateNative, earlyNative])
        precondition(store.transcript.previews.isEmpty)
        receipt(early, SnapshotResult(snapshot: snapshot(13, sent: [immediateNative, earlyNative]),
                                      submittedMessageId: earlyNative.id, submissionReceipt: .sending))
        assertTranscript([history, immediateNative, earlyNative])
        inspect(window, "identical-user-inputs")

        let handoff = OutgoingSubmissions()
        var source = BindingMapping.snapshot(snapshot(13))
        source.transcriptOutline = [.init(id: "history-only", messageId: history.id)]
        let creating = OutgoingSubmissions()
        _ = creating.begin(text: immediateInput, attachments: [])
        precondition(creating.previews.count == 1, "the first message must show before the new session has a snapshot")
        let token = handoff.begin(text: immediateInput, attachments: [], sendingFrom: source)
        guard case .accepted(_, .sending) = handoff.settle(token, result: .success(.init(snapshot: nil, submissionReceipt: .sending)),
                                                          conversationID: summary.id) else { preconditionFailure("missing admission") }
        handoff.reconcile(BindingMapping.snapshot(snapshot(14)))
        precondition(handoff.previews.count == 1)
        handoff.reconcile(BindingMapping.snapshot(snapshot(15, sent: [immediateNative, earlyNative])))
        precondition(handoff.previews.count == 1)
        handoff.reconcile(BindingMapping.snapshot(snapshot(16, sent: [immediateNative])))
        precondition(handoff.previews.isEmpty, "a re-keyed history must not show the new input twice")

        apply(snapshot(14))
        let firstSteer = store.checkAccess.outgoing.begin(text: "先插入本轮", attachments: [],
                                                         sendingFrom: store.checkAccess.snapshot, steering: true)
        let secondSteer = store.checkAccess.outgoing.begin(text: "再插入本轮", attachments: [],
                                                          sendingFrom: store.checkAccess.snapshot, steering: true)
        precondition(store.checkAccess.outgoing.previews.map(\.id) == [firstSteer, secondSteer])
        precondition(store.transcript.previews.map(\.id) == [firstSteer, secondSteer])
        inspect(window, "two-steers-in-flight")
        let secondPending = QueuedMessage(id: "cohub-queued:second", text: "再插入本轮", attachments: [], pendingSteer: true)
        receipt(secondSteer, SnapshotResult(snapshot: snapshot(15, queue: [secondPending]),
                                            submissionReceipt: .queued(queueId: secondPending.id)))
        precondition(store.transcript.previews.map(\.id) == [firstSteer])
        precondition(store.followUp.queue == [secondPending] && store.pendingQueuedMessages.isEmpty)
        inspect(window, "second-steer-queued")
        let firstPending = QueuedMessage(id: "cohub-queued:first", text: "先插入本轮", attachments: [], pendingSteer: true)
        receipt(firstSteer, SnapshotResult(snapshot: nil, submissionReceipt: .queued(queueId: firstPending.id)))
        precondition(store.transcript.previews.isEmpty && store.pendingQueuedMessages.map(\.id) == [firstPending.id])
        precondition(store.pendingQueuedMessages.allSatisfy(\.pendingSteer))
        apply(snapshot(16, queue: [firstPending, secondPending]))
        precondition(store.transcript.previews.isEmpty && store.pendingQueuedMessages.isEmpty)
        precondition(store.followUp.queue == [firstPending, secondPending])
        inspect(window, "both-steers-queued")

        let ledger = OutgoingSubmissions()
        func lateFailure(_ id: String) -> MessageSubmission.Outcome {
            ledger.settle(id, result: .failure(TransportError.unavailable), conversationID: summary.id)
        }
        let failed = ledger.begin(text: "同文请求", attachments: [])
        guard case .interrupted(nil, .rejected) = lateFailure(failed) else { fatalError("unadmitted failure must restore its original input") }
        let retry = ledger.begin(text: "同文请求", attachments: [])
        let another = ledger.begin(text: "同文请求", attachments: [])
        precondition(failed != retry && retry != another && ledger.queued.isEmpty)
        ledger.reconcile(BindingMapping.snapshot(snapshot(14, queue: [.init(id: "unrelated", submissionId: "another-client", text: "同文请求", attachments: [])])))
        guard case .interrupted(nil, .rejected) = lateFailure(retry) else { fatalError("unrelated queue rows do not acknowledge matching text") }
        ledger.reconcile(BindingMapping.snapshot(snapshot(15, queue: [.init(id: "after-close", submissionId: another, text: "同文请求", attachments: [])])))
        ledger.reset()
        guard case .accepted = lateFailure(another), ledger.queued.isEmpty else {
            fatalError("navigation must retain in-flight admission proof without leaking into the new view")
        }
        func firstTurnFailure(_ code: String) -> MessageSubmission.Outcome {
            let error = TransportError.diagnostic(failureClass: .outcomeUnknown, detail: "synthetic reply", code: code,
                                                  phase: "send", operationID: "test", userFacing: nil)
            let id = ledger.begin(text: "首轮", attachments: [])
            return ledger.settle(id, result: .failure(TransportError.operation("sendTurn", error)),
                                 conversationID: "draft", createdID: summary.id)
        }
        guard case .accepted(let acceptedID, nil) = firstTurnFailure("message_delivery_accepted"), acceptedID == summary.id,
              case .interrupted(let createdID, .deliveryUnknown) = firstTurnFailure("runtime_operation_indeterminate"),
              createdID == summary.id else { fatalError("首轮建会话后应区分已接纳与送达未知，并保留新会话身份") }
        if case .remove(let id, _) = OutgoingSubmissions.queuedCancellation(.queued(queueId: "cancel-exact")) {
            precondition(id == "cancel-exact")
        } else { preconditionFailure("queued cancellation must target its exact queue identity") }
        precondition(OutgoingSubmissions.queuedCancellation(.sending) == nil && OutgoingSubmissions.queuedCancellation(nil) == nil)
        let composer = ComposerModel()
        composer.fillIfEmpty("取消前的输入", attachments: [])
        let original = composer.captureDraft()
        precondition(!original.restoreIfUnchanged(), "还没有清空过输入，不能恢复")
        original.clearIfUnchanged()
        precondition(original.restoreIfUnchanged() && composer.savedDraft == original.draft,
                     "取消排队后恢复这次提交的正文和附件")
        let queuedAgain = composer.captureDraft()
        composer.restoreSavedDraft(.init(text: "中途改写", attachments: []))
        composer.restoreSavedDraft(queuedAgain.draft)
        queuedAgain.clearIfUnchanged()
        precondition(composer.savedDraft == queuedAgain.draft && !queuedAgain.restoreIfUnchanged(),
                     "重新输入相同文字也属于新的编辑，旧回执不能清空")
        let cancelled = composer.captureDraft()
        cancelled.clearIfUnchanged()
        composer.fillIfEmpty("较新的编辑", attachments: [])
        precondition(!cancelled.restoreIfUnchanged() && composer.submission == "较新的编辑",
                     "取消排队不能覆盖较新的编辑")
        composer.captureDraft().clearIfUnchanged()
        precondition(!cancelled.restoreIfUnchanged() && composer.isEmpty, "用户主动清空后也不能恢复旧内容")
        precondition(!MacNativePersistenceGate.isEnabled && !store.checkAccess.started && !window.acceptsWorkspacePersistence)
        store.close(); window.list.close()
    }
}
#endif
