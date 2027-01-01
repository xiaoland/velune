import Foundation

// Contract stubs mirror only the generated shapes consumed by OutgoingMessage.
// The production implementation under test is compiled below, as in the other
// Catalyst UI checks.
struct ComposerAttachment: Equatable, Hashable {
    var id: String
    var name: String
    var bytes: UInt64
}
struct ComposerInputContent: Equatable, Hashable {
    var text: String
    var attachments: [ComposerAttachment]
}
enum MessageRole: Equatable, Hashable { case user, client, assistant, tool, system }
enum MessageDelivery: Equatable, Hashable { case confirmed, written, unconfirmed }
enum RunState: Equatable, Hashable { case idle, running, stopping, failed, elsewhere }
enum DeliveredImageSource: Equatable, Hashable { case path(path: String) }
enum DeliveredBlock: Equatable, Hashable {
    case text(text: String)
    case image(mediaType: String?, source: DeliveredImageSource)
    case file(path: String, bytes: UInt64? = nil)
    case agentSender(conversationId: String, runtimeName: String, title: String)
}
struct DeliveredMessage: Equatable, Hashable {
    var stamp: UInt64
    var completed: Bool
    var id: String
    var role: MessageRole
    var timestampUnixMs: Int64?
    var blocks: [DeliveredBlock]
    var delivery: MessageDelivery? = nil
}
struct TranscriptOutlineEntry: Equatable, Hashable { var id: String; var messageId: String }
struct MessageIdentityConfirmation: Equatable, Hashable { var previousId: String; var currentId: String }
struct QueuedMessage: Equatable, Hashable {
    var id: String
    var submissionId: String? = nil
    var text: String
    var attachments: [String]
    var pendingSteer: Bool = false
}
struct FollowUp: Equatable, Hashable { var queue: [QueuedMessage] }
struct DeliveredSnapshot: Equatable, Hashable {
    var runState: RunState
    var transcriptOutline: [TranscriptOutlineEntry]
    var followUp: FollowUp
    var messageIdentityConfirmations: [MessageIdentityConfirmation]
}

var failures = 0
func expect(_ condition: Bool, _ behavior: String) {
    if !condition {
        failures += 1
        FileHandle.standardError.write(Data("FAIL \(behavior)\n".utf8))
    }
}

func userMessage(_ id: String, _ text: String, attachmentPath: String? = nil) -> DeliveredMessage {
    var blocks: [DeliveredBlock] = [.text(text: text)]
    if let attachmentPath { blocks.append(.file(path: attachmentPath, bytes: 12)) }
    return DeliveredMessage(stamp: 1, completed: true, id: id, role: .user, timestampUnixMs: nil, blocks: blocks)
}

func snapshot(outline: [TranscriptOutlineEntry], queue: [QueuedMessage] = [], runState: RunState = .running,
              confirmations: [MessageIdentityConfirmation] = []) -> DeliveredSnapshot {
    DeliveredSnapshot(runState: runState, transcriptOutline: outline,
                      followUp: FollowUp(queue: queue), messageIdentityConfirmations: confirmations)
}

@main
struct CheckIOSOutgoing {
    static func main() {
        let initialMessage = userMessage("history", "历史")
        let baseOutline = [TranscriptOutlineEntry(id: "row-history", messageId: "history")]
        let base = snapshot(outline: baseOutline)
        let initialMessages = ["history": initialMessage]
        let attachment = ComposerAttachment(id: "file", name: "notes.txt", bytes: 12)
        let content = ComposerInputContent(text: "立即进正文", attachments: [attachment])

        var direct = OutgoingMessage(id: "submission:direct", content: content, snapshot: base, showsInTranscript: true)
        func lookup(_ messages: [String: DeliveredMessage]) -> (String) -> DeliveredMessage? { { messages[$0] } }
        expect(direct.reconciled(in: base, justAcknowledged: false, message: lookup(initialMessages)) == direct,
               "未收到传输回执时发送行必须保留")
        direct.receiptSettled = true
        expect(direct.reconciled(in: base, justAcknowledged: true, message: lookup(initialMessages)) == direct,
               "刚受理的回执应允许下一份快照带来原生回显")
        let terminal = snapshot(outline: baseOutline, runState: .idle)
        expect(direct.reconciled(in: terminal, justAcknowledged: false, message: lookup(initialMessages)) == nil,
               "终态快照没有回显时不能永久保留乐观行")

        let echo = userMessage("echo", "立即进正文", attachmentPath: "/tmp/nested/notes.txt")
        let echoOutline = baseOutline + [TranscriptOutlineEntry(id: "row-echo", messageId: "echo")]
        let echoed = snapshot(outline: echoOutline)
        let echoMessages = ["history": initialMessage, "echo": echo]
        expect(direct.reconciled(in: echoed, justAcknowledged: true, message: lookup(echoMessages)) == nil,
               "精确用户回显（含附件名）应替换乐观行")

        var early = OutgoingMessage(id: "submission:early", content: content, snapshot: base, showsInTranscript: true)
        var ledger = [early]
        ledger.reconcile(in: echoed, justAcknowledged: false, message: lookup(echoMessages))
        expect(ledger.count == 1 && ledger[0].echoVisible && ledger.previews.isEmpty,
               "回显先于回执到达时应隐藏重复行但保留发送账簿")
        early = ledger[0]
        early.receiptSettled = true
        ledger = [early]
        ledger.reconcile(in: echoed, justAcknowledged: true, message: lookup(echoMessages))
        expect(ledger.isEmpty, "迟到回执到达后已观察回显的发送应结清")

        let first = OutgoingMessage(id: "submission:first-steer", content: .init(text: "先插入", attachments: []),
                                    snapshot: base, showsInTranscript: true, steering: true)
        let second = OutgoingMessage(id: "submission:second-steer", content: .init(text: "再插入", attachments: []),
                                     snapshot: base, showsInTranscript: true, steering: true)
        ledger = [first, second]
        expect(ledger.previews.map(\.id) == [first.id, second.id],
               "连续两条插入本轮在飞行中不能互相覆盖")

        var missingQueue = OutgoingMessage(id: "submission:queued", content: .init(text: "排队内容", attachments: []),
                                           snapshot: base, showsInTranscript: false)
        missingQueue.pendingQueueId = "queue-missing"
        expect(missingQueue.queuedMessage?.id == "queue-missing" && missingQueue.queuedMessage?.submissionId == missingQueue.id,
               "排队回执缺少投影时应提供临时队列行")
        let canonicalQueued = QueuedMessage(id: "queue-missing", submissionId: missingQueue.id, text: "排队内容", attachments: [])
        ledger = [missingQueue]
        ledger.reconcile(in: snapshot(outline: baseOutline, queue: [canonicalQueued]), justAcknowledged: false, message: lookup(initialMessages))
        expect(ledger.isEmpty, "正式队列行出现后临时回执行应移除")

        var rekeyed = OutgoingMessage(id: "submission:rekeyed", content: .init(text: "立即进正文", attachments: []),
                                      snapshot: base, showsInTranscript: true)
        rekeyed.receiptSettled = true
        let rebound = snapshot(outline: [TranscriptOutlineEntry(id: "new-history", messageId: "history"),
                                         TranscriptOutlineEntry(id: "new-echo", messageId: "plain-echo")])
        let plainEcho = userMessage("plain-echo", "立即进正文")
        let reboundMessages = ["history": initialMessage, "plain-echo": plainEcho]
        expect(rekeyed.reconciled(in: rebound, justAcknowledged: false, message: lookup(reboundMessages)) == nil,
               "只读历史重排行号后，恰好多出的匹配用户行仍应识别为回显")

        let sameContent = ComposerInputContent(text: "同文请求", attachments: [])
        var firstSame = OutgoingMessage(id: "submission:first-same", content: sameContent, snapshot: base, showsInTranscript: true)
        var secondSame = OutgoingMessage(id: "submission:second-same", content: sameContent, snapshot: base, showsInTranscript: true)
        firstSame.receiptSettled = true
        firstSame.submittedMessageId = "same-1"
        secondSame.receiptSettled = true
        secondSame.submittedMessageId = "same-2"
        let same1 = userMessage("same-1", "同文请求")
        let sameSnapshot = snapshot(outline: baseOutline + [TranscriptOutlineEntry(id: "row-same-1", messageId: "same-1")])
        let sameMessages = ["history": initialMessage, "same-1": same1]
        ledger = [firstSame, secondSame]
        ledger.reconcile(in: sameSnapshot, justAcknowledged: true, message: lookup(sameMessages))
        expect(ledger.map(\.id) == [secondSame.id],
               "相同文本的两条发送必须按 submittedMessageId 分账，不能共享一条回显")

        if failures != 0 { exit(1) }
        print("PASS iOS outgoing submission ledger")
    }
}
