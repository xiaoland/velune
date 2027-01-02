import Combine
import Foundation
import VeluneBindings

@MainActor
final class ConversationProjection: ObservableObject {
    @Published var snapshot: ConversationSnapshot?
    private(set) var epoch: UInt64 = 0
    private(set) var pollPending = false
    var nativeUserMessageWakePending = false
    var needsResync = false
    private(set) var observationCursor: UInt64 = 0
    private(set) var observationFailure: String?
    var pollConnectionFailed = false

    func acceptObservation(_ observation: VeluneBindings.ConversationObservation) {
        observationCursor = observation.cursor
        observationFailure = observation.failure.map { L10n.diagnostic($0.message) }
    }

    func resetObservation() {
        observationCursor = 0
        observationFailure = nil
        pollConnectionFailed = false
    }
    private let observationQueue = DispatchQueue(label: "local.velune.observation", qos: .userInitiated)
    let payloadQueue = DispatchQueue(label: "local.velune.payloads", qos: .userInitiated)
    var payloadPending = false
    var payloadDemand: Set<String> = []
    var loadedPayloads: [String: DeliveredMessage] = [:]

    struct ProjectionScope {
        let storeGeneration: Int
        let navigationID: UUID
        let source: String?
        let conversationID: String?
        let context: String?
        let cursor: TranscriptCursor?
        let epoch: UInt64
        var destination: String?
    }
    enum PolledSnapshot: Sendable {
        case absent, unchanged
        case complete(ConversationSnapshot)
        case changes(base: TranscriptCursor, header: ConversationSnapshot, order: [String], changed: [DeliveredMessage])
    }
    struct PollDelivery: Sendable {
        let snapshot: PolledSnapshot
        let observation: VeluneBindings.ConversationObservation?
    }

    func poll(transport: Transport, waiting: Bool = false,
              completed: @escaping (String, Result<PollDelivery, Error>) -> Void) {
        guard !pollPending, let current = snapshot else { return }
        let runtimeID = current.conversation.runtimeID, selected = current.conversation.id
        let since = needsResync ? nil : current.cursor
        needsResync = false
        nativeUserMessageWakePending = false
        pollPending = true
        let acknowledgedObservation = observationCursor
        observationQueue.async { [weak self] in
            ProblemWork.run(transport: transport) {
                let result = Result { () throws -> PollDelivery in
                    guard let since else {
                        let snapshot: PolledSnapshot = try transport.snapshot(runtimeID: runtimeID, conversationID: selected).snapshot.map { .complete(BindingMapping.snapshot($0)) } ?? .absent
                        return PollDelivery(snapshot: snapshot, observation: nil)
                    }
                    let watch = ConversationWatch(runtimeId: current.contextRuntimeID, conversationId: selected, since: since,
                                                  observationCursor: acknowledgedObservation)
                    let change = try transport.waitForChanges(conversations: [watch], waitMs: waiting ? 2_500 : 250).conversations.first {
                        $0.runtimeId == watch.runtimeId && $0.conversationId == watch.conversationId && $0.since == since
                    }
                    let snapshot: PolledSnapshot
                    switch change?.update ?? .unchanged {
                    case .absent: snapshot = .absent
                    case .unchanged: snapshot = .unchanged
                    case .changed(let incoming):
                        if let base = incoming.base {
                            snapshot = .changes(base: base, header: BindingMapping.snapshotHeader(incoming), order: incoming.messageIds, changed: incoming.messages)
                        } else {
                            snapshot = .complete(BindingMapping.snapshot(incoming))
                        }
                    }
                    return PollDelivery(snapshot: snapshot, observation: change?.observation)
                }
                ProblemWork.complete {
                    self?.pollPending = false
                    completed(runtimeID, result)
                }
            }
        }
    }

    enum Delivery {
        case install(ConversationSnapshot), remove, ignore, resync
    }

    func scope(generation: Int, navigationID: UUID, context: String?, destination: String?) -> ProjectionScope {
        ProjectionScope(storeGeneration: generation, navigationID: navigationID, source: snapshot?.conversation.runtimeID,
            conversationID: snapshot?.conversation.id, context: context, cursor: snapshot?.cursor,
            epoch: epoch, destination: destination)
    }

    func matches(_ scope: ProjectionScope, context: String?) -> Bool {
        scope.epoch == epoch && scope.conversationID == snapshot?.conversation.id
            && scope.source == snapshot?.conversation.runtimeID && scope.context == context && scope.cursor == snapshot?.cursor
    }

    private func deliveryPosition(_ value: ConversationSnapshot) -> TranscriptDeliveryPosition? {
        value.cursor.map {
            TranscriptDeliveryPosition(contextRuntimeId: value.contextRuntimeID, conversationId: value.conversation.id, cursor: $0)
        }
    }

    func offer(_ incoming: ConversationSnapshot?, scope: ProjectionScope, context: String?) -> Delivery {
        let baseCurrent = matches(scope, context: context)
        guard let incoming else { return baseCurrent ? .remove : .resync }
        let sameIdentity = incoming.conversation.id == scope.conversationID && incoming.conversation.runtimeID == scope.source
        guard sameIdentity || (scope.destination == incoming.conversation.id && baseCurrent) else { return .ignore }
        guard snapshot?.conversation.id == incoming.conversation.id || baseCurrent else { return .ignore }
        if let position = deliveryPosition(incoming) {
            switch classifyTranscriptDelivery(installed: snapshot.flatMap(deliveryPosition), incoming: position,
                deltaBase: nil, requestIsCurrent: baseCurrent) {
            case .replace: break
            case .ignore: return .ignore
            case .applyDelta, .readFull: return .resync
            }
        } else if !baseCurrent {
            return .resync
        }
        return .install(incoming)
    }

    func mergeDelta(base: TranscriptCursor, header: ConversationSnapshot, order: [String], changed: [DeliveredMessage],
                    scope: ProjectionScope, context: String?) -> Delivery {
        guard let current = snapshot, let position = deliveryPosition(header) else { return .resync }
        switch classifyTranscriptDelivery(installed: deliveryPosition(current), incoming: position,
            deltaBase: base, requestIsCurrent: matches(scope, context: context)) {
        case .applyDelta: break
        case .ignore: return .ignore
        case .replace, .readFull: return .resync
        }
        let ids = Set(order), changedIDs = Set(changed.map(\.id))
        guard ids.count == order.count, changedIDs.count == changed.count, ids.isSuperset(of: changedIDs) else { return .resync }
        var known = Dictionary(current.messages.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        for message in changed { known[message.id] = message }
        let messages = order.compactMap { known[$0] }
        guard messages.count == order.count else { return .resync }
        var complete = header
        complete.messages = messages
        return .install(complete)
    }

    func clearDelivery() {
        resetObservation()
        nativeUserMessageWakePending = false
        epoch &+= 1
        payloadDemand.removeAll()
        loadedPayloads.removeAll()
    }

    func prepare(_ incoming: ConversationSnapshot, coreDelivery: Bool) -> ConversationSnapshot {
        if coreDelivery { epoch &+= 1 }
        if incoming.conversation.id != snapshot?.conversation.id || incoming.contextRuntimeID != snapshot?.contextRuntimeID {
            payloadDemand.removeAll()
            resetObservation()
        }
        if incoming.conversation.id != snapshot?.conversation.id || incoming.contextRuntimeID != snapshot?.contextRuntimeID
            || incoming.cursor?.generation != snapshot?.cursor?.generation {
            loadedPayloads.removeAll()
        }
        var value = incoming
        value.messages = withLoadedPayloads(value.messages)
        payloadDemand.formIntersection(value.messages.filter(\.hasDeferredPayload).map(\.id))
        return value
    }

    func demandPayloads(_ ids: [String]) {
        let deferred = Set(snapshot?.messages.filter(\.hasDeferredPayload).map(\.id) ?? [])
        payloadDemand.formIntersection(deferred)
        payloadDemand.formUnion(Set(ids).intersection(deferred))
    }

    private func nextPayloadBatch() -> [String: UInt64] {
        guard !payloadPending, let snapshot else { return [:] }
        let deferred = Dictionary(snapshot.messages.filter(\.hasDeferredPayload).map { ($0.id, $0.stamp) }, uniquingKeysWith: { first, _ in first })
        payloadDemand.formIntersection(deferred.keys)
        let wanted = Array(payloadDemand.prefix(32))
        payloadDemand.subtract(wanted)
        return Dictionary(uniqueKeysWithValues: wanted.map { ($0, deferred[$0]!) })
    }

    func readPayloads(transport: Transport, snapshot: ConversationSnapshot, scope: ProjectionScope,
                      completed: @escaping (Result<[DeliveredMessage], Error>, ProjectionScope, [String: UInt64]) -> Void) {
        let stamps = nextPayloadBatch()
        guard !stamps.isEmpty else { return }
        let runtimeID = snapshot.contextRuntimeID, conversationID = snapshot.conversation.id
        payloadPending = true
        payloadQueue.async { [weak self] in
            ProblemWork.run(transport: transport) {
                let result = Result {
                    try transport.messagePayloads(runtimeID: runtimeID, conversationID: conversationID, messageIDs: Array(stamps.keys))
                }
                ProblemWork.complete {
                    self?.payloadPending = false
                    completed(result, scope, stamps)
                }
            }
        }
    }

    func consumePayloads(_ result: Result<[DeliveredMessage], Error>, scope: ProjectionScope, stamps: [String: UInt64],
                         generation: Int, navigationID: UUID) throws -> ConversationSnapshot? {
        guard navigationID == scope.navigationID, let current = snapshot, current.conversation.id == scope.conversationID,
              current.conversation.runtimeID == scope.source else { return nil }
        let deferred = current.messages.filter(\.hasDeferredPayload)
        guard generation == scope.storeGeneration,
              current.contextRuntimeID == scope.context, current.cursor?.generation == scope.cursor?.generation,
              current.cursor != nil || epoch == scope.epoch else {
            payloadDemand.formUnion(deferred.filter { stamps[$0.id] != nil }.map(\.id))
            return nil
        }
        for message in try result.get() where stamps[message.id] == message.stamp {
            loadedPayloads[message.id] = message
        }
        payloadDemand.formUnion(deferred.filter { stamps[$0.id] != nil && stamps[$0.id] != $0.stamp }.map(\.id))
        return current
    }

    private func withLoadedPayloads(_ messages: [DeliveredMessage]) -> [DeliveredMessage] {
        guard !loadedPayloads.isEmpty else { return messages }
        var retained: [String: DeliveredMessage] = [:]
        let merged = messages.map { message -> DeliveredMessage in
            guard let loaded = loadedPayloads[message.id], loaded.stamp == message.stamp else { return message }
            retained[message.id] = loaded
            return loaded
        }
        loadedPayloads = retained
        return merged
    }

}
