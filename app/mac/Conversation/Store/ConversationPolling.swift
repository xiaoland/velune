import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func requestProjectionResync() {
        projection.needsResync = true
        poll()
    }
    func poll() {
        device.refreshConversationObservation()
        guard started else { return }
        if ConversationWindowModel.isConversationStoreVisible(self) {
            retryOpeningIfNeeded()
        }
        pollProjection()
    }
    func readNativeUserMessage(for conversationID: String?) {
        guard let loadedConversationID, conversationID == nil || conversationID == loadedConversationID else { return }
#if VELUNE_DEV_CHECKS
        guard receivesOffscreenNativeWakesForCheck || ConversationWindowModel.isConversationStoreVisible(self) else { return }
#else
        guard ConversationWindowModel.isConversationStoreVisible(self) else { return }
#endif
        projection.nativeUserMessageWakePending = true
        pollProjection()
    }
    func pollProjection(waiting: Bool = false) {
        guard started, !composerTargetClosed, !isDraft, !isPreview, !isShuttingDown, pendingConversationID == nil, let transport else { return }
        let scope = projectionScope()
        let device = device
        projection.poll(transport: transport, waiting: waiting && !projection.nativeUserMessageWakePending) { [weak self] runtimeID, result in
            guard let conversationID = scope.conversationID else { return }
            let observationKey = "poll:\(runtimeID.utf8.count):\(runtimeID):\(conversationID)"
            let connectionKey = "poll-connection:\(runtimeID.utf8.count):\(runtimeID):\(conversationID)"
            switch result {
            case .success(let polled):
                device.clearActivityProblem(connectionKey)
                if let observation = polled.observation {
                    device.problemLog.observe(observation, key: observationKey, conversationID: conversationID)
                }
            case .failure(let failure):
                device.recordProblem(failure, source: L10n.text("读取会话"), activityKey: connectionKey, conversationID: conversationID)
            }
            guard let self else { return }
            defer {
                if self.projectionRetry == nil {
                    if self.projection.nativeUserMessageWakePending || self.projection.needsResync { self.poll() }
                    else { self.followProjection() }
                }
            }
            guard self.generation == scope.storeGeneration, !self.composerTargetClosed,
                  self.snapshot?.conversation.id == conversationID, self.projectionRuntimeID == scope.context,
                  self.navigationID == scope.navigationID else { return }
            switch result {
            case .success(let polled):
                self.projection.pollConnectionFailed = false
                if let observation = polled.observation { self.consumeObservation(observation, activityKey: observationKey, report: false) }
                self.consumePolledSnapshot(polled.snapshot, scope: scope)
            case .failure:
                self.projection.pollConnectionFailed = true
                self.scheduleProjectionRetry()
            }
        }
    }
    func consumeObservation(_ observation: VeluneBindings.ConversationObservation, activityKey: String, report: Bool = true) {
        if report { device.problemLog.observe(observation, key: activityKey, conversationID: loadedConversationID) }
        guard observation.cursor != projection.observationCursor else { return }
        objectWillChange.send()
        projection.acceptObservation(observation)
    }
    func scheduleProjectionRetry() {
        guard projectionRetry == nil else { return }
        projectionRetry = Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            guard let self, !Task.isCancelled else { return }
            self.projectionRetry = nil
            self.poll()
            if self.openingNeedsRetry { self.scheduleProjectionRetry() }
        }
    }
    func consumePolledSnapshot(_ polled: PolledSnapshot, scope: ProjectionScope) {
        guard generation == scope.storeGeneration, !composerTargetClosed else { return }
        switch polled {
        case .unchanged: break
        case .absent: installProjection(nil, scope: scope, preserveSelection: true)
        case .complete(let value):
            if installProjection(value, scope: scope, preserveSelection: true) { device.problemLog.observePreparation(value) }
        case .changes(let base, let header, let order, let changed):
            switch projection.mergeDelta(base: base, header: header, order: order, changed: changed, scope: scope, context: projectionRuntimeID) {
            case .install(let value):
                if installProjection(value, scope: scope, preserveSelection: true) { device.problemLog.observePreparation(value) }
            case .resync: projection.needsResync = true
            case .ignore, .remove: break
            }
        }
    }

    func loadPayloads(messageIDs: [String]) {
        guard !isPreview, !composerTargetClosed, pendingConversationID == nil, snapshot != nil else { return }
        projection.demandPayloads(messageIDs)
        drainPayloadDemand()
    }
    private func drainPayloadDemand() {
        guard !composerTargetClosed, !isShuttingDown, pendingConversationID == nil, let transport, let snapshot else { return }
        let device = device
        projection.readPayloads(transport: transport, snapshot: snapshot, scope: projectionScope()) { [weak self] result, scope, stamps in
            if let id = scope.conversationID {
                let activity = "message-payloads:\(id)"
                switch result {
                case .success: device.clearActivityProblem(activity)
                case .failure(let error):
                    device.recordProblem(error, source: L10n.text("读取消息内容"), activityKey: activity, presentWindow: false, conversationID: id)
                }
            }
            guard let self else { return }
            defer { self.drainPayloadDemand() }
            self.consumePayloads(result, scope: scope, stamps: stamps)
        }
    }
    func consumePayloads(_ result: Result<[DeliveredMessage], Error>, scope: ProjectionScope, stamps: [String: UInt64]) {
        guard !composerTargetClosed, pendingConversationID == nil else { return }
        do {
            let current = try projection.consumePayloads(result, scope: scope, stamps: stamps, generation: generation, navigationID: navigationID)
            apply(current, preserveSelection: true, coreDelivery: false, history: historyWindow)
        } catch {
            // The payload reader already reported the failed request.
        }
    }
}
