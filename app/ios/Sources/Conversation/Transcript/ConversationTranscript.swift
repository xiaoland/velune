import Foundation

extension ConversationSummary {
    func organizationReference(markingRead: Bool) -> ConversationReference {
        ConversationReference(runtimeId: runtimeId, conversationId: id, nativeReadState: nativeReadState,
                              displayedActivityUnixMs: markingRead && nativeReadState == nil && contentVersion == nil ? updatedAtUnixMs : nil,
                              displayedContentVersion: markingRead ? contentVersion : nil)
    }
}

struct TranscriptReadPresentation: Equatable {
    let rowID: String
    let messageID: String
    let reference: ConversationReference
}

extension DeliveredSnapshot {
    var localReadPresentation: TranscriptReadPresentation? {
        guard conversation.contentVersion != nil || conversation.updatedAtUnixMs != nil || conversation.nativeReadState != nil,
              let newest = conversation.contentVersion?.messageId ?? messageIds.last else { return nil }
        let reference = conversation.organizationReference(markingRead: true)
        for item in transcriptItems.reversed() {
            switch item {
            case .message(let rowID, let messageID) where messageID == newest:
                return .init(rowID: rowID, messageID: newest, reference: reference)
            case .work(let turnID, let segmentID) where transcriptTurns.contains(where: { $0.id == turnID && $0.segments.contains { $0.id == segmentID && $0.workMessageIds.contains(newest) } }):
                return .init(rowID: "work:" + segmentID, messageID: newest, reference: reference)
            default: continue
            }
        }
        return nil
    }
}

struct ConversationTranscript {
    private(set) var snapshot: DeliveredSnapshot?
    private var messages: [String: DeliveredMessage] = [:]
    private var payloads: [String: DeliveredMessage] = [:]
    private(set) var requestVersion: UInt64 = 0
    var observationCursor: UInt64 = 0
    private(set) var needsFullSnapshot = false
    private var workIntent: [String: Bool] = [:]

    var workStatus: TranscriptWorkStatus? {
        guard let snapshot else { return nil }
        switch snapshot.runState {
        case .running, .elsewhere:
            let latest = snapshot.messageIds.last.flatMap { messages[$0] }
            if let text = Self.standaloneWorkStatus(latest) { return TranscriptWorkStatus(text: text, isLive: true) }
            let turn = snapshot.transcriptTurns.last?.segments.last
            let placeholder: TranscriptLive? = latest?.role == .assistant ? nil : .awaiting
            switch turn?.isRunning == true ? turn?.live : placeholder {
            case .toolCalls:
                return TranscriptWorkStatus(text: L10n.text("等待工具调用结束"), isLive: true)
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

    var watch: ConversationWatch? {
        guard !needsFullSnapshot, let current = snapshot else { return nil }
        return ConversationWatch(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, since: current.cursor, observationCursor: observationCursor)
    }

    mutating func install(_ next: DeliveredSnapshot, requestedAt: UInt64) -> Bool {
        let disposition = classifyTranscriptDelivery(installed: snapshot?.deliveryPosition,
            incoming: next.deliveryPosition, deltaBase: next.base, requestIsCurrent: requestedAt == requestVersion)
        switch disposition {
        case .ignore: return false
        case .readFull: needsFullSnapshot = true; return false
        case .applyDelta, .replace: break
        }
        let fresh = Dictionary(next.messages.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        let ids = Set(next.messageIds)
        let nextMessages = disposition == .replace ? fresh : messages.merging(fresh) { _, new in new }.filter { ids.contains($0.key) }
        guard ids.count == next.messageIds.count, fresh.count == next.messages.count,
              ids.isSuperset(of: fresh.keys), nextMessages.count == ids.count else {
            needsFullSnapshot = true
            return false
        }
        payloads = snapshot?.sharesDeliveryGeneration(with: next) == true
            ? payloads.filter { id, loaded in nextMessages[id]?.stamp == loaded.stamp }
            : [:]
        needsFullSnapshot = false
        requestVersion &+= 1
        messages = nextMessages
        if let previous = snapshot, previous.conversation.id == next.conversation.id {
            let answered = Set(next.transcriptTurns.flatMap(\.segments).filter { $0.reply != nil }.map(\.id))
            for segment in previous.transcriptTurns.flatMap(\.segments) where segment.isRunning && segment.reply == nil
                    && !segment.workSteps.isEmpty && answered.contains(segment.id) && workIntent[segment.id] == nil {
                workIntent[segment.id] = true
            }
        }
        if snapshot?.conversation.id != next.conversation.id || snapshot?.contextRuntimeId != next.contextRuntimeId { observationCursor = 0 }
        snapshot = next
        return true
    }

    func message(_ id: String) -> DeliveredMessage? { payloads[id] ?? messages[id] }

    func showsWork(_ turn: TranscriptWorkPresentation, hasOpenGroup: Bool) -> Bool {
        workIntent[turn.id] ?? (hasOpenGroup || turn.defaultsToExpandedWork)
    }

    mutating func setWork(_ turn: TranscriptWorkPresentation, expanded: Bool) {
        workIntent[turn.id] = expanded
    }

    mutating func cachePayloads(_ loaded: [DeliveredMessage], for requestedSnapshot: DeliveredSnapshot) -> Bool {
        guard snapshot?.sharesDeliveryGeneration(with: requestedSnapshot) == true else { return false }
        for message in loaded where messages[message.id]?.stamp == message.stamp {
            payloads[message.id] = message
        }
        return true
    }

    private static func standaloneWorkStatus(_ message: DeliveredMessage?) -> String? {
        if let message, let block = message.blocks.last {
            if case .runtimeFailure(let failure, _, let retry?) = block {
                return failure.title + L10n.text("，") + retry.activityLabel
            }
            if case .contextCompaction = block, !message.completed { return L10n.text("正在压缩上下文") }
        }
        return nil
    }

}

struct TranscriptWorkStatus: Equatable {
    let text: String
    let isLive: Bool
}

private extension TranscriptWorkPresentation {
    var defaultsToExpandedWork: Bool { isRunning || outcome != .completed }
}

private extension RuntimeRetry {
    var activityLabel: String {
        switch self {
        case .native: L10n.text("代理正在重试")
        case .waiting(let attempt, let maximum, let at):
            L10n.text("第 {0}/{1} 次重试将于 {2} 开始", attempt, maximum,
                      Date(timeIntervalSince1970: Double(at) / 1000).formatted(date: .omitted, time: .standard))
        case .attempted(let attempt, let maximum): L10n.text("已发起第 {0}/{1} 次重试", attempt, maximum)
        case .exhausted(let attempts): L10n.text("重试 {value} 次后仍未恢复", attempts)
        case .cancelled: L10n.text("已停止重试")
        case .recovered: L10n.text("已恢复")
        }
    }
}

private extension DeliveredSnapshot {
    var deliveryPosition: TranscriptDeliveryPosition {
        .init(contextRuntimeId: contextRuntimeId, conversationId: conversation.id, cursor: cursor)
    }

    func sharesDeliveryGeneration(with other: Self) -> Bool {
        contextRuntimeId == other.contextRuntimeId && conversation.id == other.conversation.id &&
            cursor.generation == other.cursor.generation
    }
}
