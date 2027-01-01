#if DEBUG
import Foundation
import Combine

extension PreviewData {
    static func validateTranscript(_ model: ConversationModel, snapshot: DeliveredSnapshot,
                                   user: DeliveredMessage, assistant: DeliveredMessage, turn: TranscriptTurn) {
        let address = ConversationAddress(snapshot.conversation, peer: model.peer)
        assert((try? address.checked(snapshot)) == snapshot && (try? address.checked(nil)) == nil)
        var mismatch = snapshot
        mismatch.conversation.id += "-other"
        assert((try? address.checked(mismatch)) == nil && draft().target.address == nil)
        var synthetic = model.target
        synthetic.peer = "synthetic"
        let transcript = ConversationModel(client: RemoteClient(), target: synthetic)
        var transcriptChanges = 0
        let observation = transcript.objectWillChange.sink { _ in transcriptChanges += 1 }
        defer { observation.cancel() }
        transcript.merge(snapshot)
        var complete = snapshot
        complete.cursor.sequence = 3
        transcript.merge(complete)

        var delta = snapshot
        delta.base = snapshot.cursor
        delta.cursor.sequence = 2
        delta.messages = []
        transcript.merge(delta)
        assert(transcript.snapshot?.cursor == complete.cursor)
        assert(transcript.message(user.id) == user && transcript.message(assistant.id) == assistant)
        assert(transcript.watch?.since == complete.cursor)

        delta.cursor.sequence = 4
        delta.messageIds = [assistant.id]
        let watch = transcript.watch!
        let stale = ConversationWatch(runtimeId: watch.runtimeId, conversationId: watch.conversationId, since: snapshot.cursor)
        assert(transcript.applyChange(.changed(snapshot: delta), for: stale) == nil)
        assert(transcript.watch?.since == complete.cursor, "A delayed notice must not invalidate the current cursor")
        let repair = transcript.applyChange(.changed(snapshot: delta), for: watch)
        assert(repair != nil, "An incompatible delta must request the full transcript")
        assert(transcript.snapshot?.cursor == complete.cursor)
        assert(transcript.message(user.id) == user && transcript.message(assistant.id) == assistant)
        assert(transcript.watch == nil)

        delta.base = complete.cursor
        delta.messageIds.append("missing")
        transcript.merge(delta)
        assert(transcript.snapshot?.cursor == complete.cursor)
        assert(transcript.message(user.id) == user && transcript.message(assistant.id) == assistant)
        assert(transcriptChanges == 2)

        delta.messageIds = [assistant.id]
        transcript.merge(delta)
        assert(transcript.watch?.since == delta.cursor && transcriptChanges == 3)
        assert(transcript.message(user.id) == nil && transcript.message(assistant.id) == assistant,
               "A deletion delta must retain the unchanged assistant message")
        validateDelayedTranscriptBody(snapshot, message: assistant)
        validatePagedTranscript(snapshot, message: user)
        let viewport = CGRect(x: 0, y: 0, width: 300, height: 100)
        assert(transcriptRowEndVisible(CGRect(x: 0, y: -40, width: 300, height: 50), in: viewport))
        assert(!transcriptRowEndVisible(CGRect(x: 0, y: 0, width: 300, height: 101), in: viewport))
        assert(!transcriptRowEndVisible(CGRect(x: 0, y: 90, width: 300, height: 30), in: viewport))
        let reply = turn.segments[0].reply!
        let work = Array(assistant.blocks.prefix(Int(reply.start)))
        assert(work.count == 1)
        assert(work + transcriptBlocks(assistant, reply: reply) == assistant.blocks)
    }

    private static func validateDelayedTranscriptBody(_ snapshot: DeliveredSnapshot, message: DeliveredMessage) {
        var transcript = ConversationTranscript()
        var body = message
        body.blocks.append(.text(text: "按需加载的正文"))
        assert(transcript.install(snapshot, requestedAt: transcript.requestVersion))
        assert(transcript.cachePayloads([body], for: snapshot))
        assert(transcript.message(message.id) == body)

        let oldRequest = transcript.requestVersion
        var advanced = snapshot
        advanced.cursor.sequence += 1
        assert(transcript.install(advanced, requestedAt: oldRequest))
        assert(transcript.message(message.id) == body)

        var rebuilt = advanced
        rebuilt.cursor.generation += 1
        assert(!transcript.install(rebuilt, requestedAt: oldRequest))
        assert(transcript.watch == nil && transcript.message(message.id) == body)
        assert(transcript.install(rebuilt, requestedAt: transcript.requestVersion))
        assert(!transcript.cachePayloads([body], for: advanced))
        assert(transcript.message(message.id) == message)
    }

    private static func validatePagedTranscript(_ latest: DeliveredSnapshot, message: DeliveredMessage) {
        var displayed = latest
        displayed.conversation.updatedAtUnixMs = 10
        let local = displayed.localReadPresentation
        assert(local?.rowID == "reply:assistant" && local?.messageID == displayed.messageIds.last)
        assert(local?.reference.displayedActivityUnixMs == 10)
        displayed.transcriptItems.removeAll { item in
            if case .message(let id, _) = item { return id == local?.rowID }
            return false
        }
        let work = displayed.localReadPresentation
        assert(work?.rowID == "work:turn" && work?.messageID == displayed.messageIds.last)
        assert(work?.reference == local?.reference)
        var indexed = displayed.conversation
        indexed.updatedAtUnixMs = 20
        assert(indexed.organizationReference(markingRead: true).displayedActivityUnixMs == 20)
        assert(indexed.organizationReference(markingRead: false).displayedActivityUnixMs == nil)
        indexed.nativeReadState = .init(conversationId: indexed.id, revision: "synthetic", unread: true)
        assert(indexed.organizationReference(markingRead: true).nativeReadState == indexed.nativeReadState)
        assert(indexed.organizationReference(markingRead: true).displayedActivityUnixMs == nil)
        var transcript = ConversationTranscript()
        var first = latest
        first.olderCursor = "older"
        assert(transcript.install(first, requestedAt: transcript.requestVersion))
        assert(transcript.watch?.since == first.cursor)

        var live = first
        live.cursor.sequence += 1
        live.runState = .running
        live.base = first.cursor
        live.messages = []
        assert(transcript.install(live, requestedAt: transcript.requestVersion))
        assert(transcript.snapshot?.olderCursor == "older")

        var olderMessage = message
        olderMessage.id = "older-user"
        var expanded = live
        expanded.cursor.sequence += 1
        expanded.base = live.cursor
        expanded.olderCursor = nil
        expanded.messageIds = [olderMessage.id] + live.messageIds
        expanded.messages = [olderMessage]
        expanded.transcriptItems = [.message(id: olderMessage.id, messageId: olderMessage.id)] + live.transcriptItems
        assert(transcript.install(expanded, requestedAt: transcript.requestVersion))
        assert(transcript.snapshot?.messageIds == [olderMessage.id] + latest.messageIds)
        assert(transcript.message(olderMessage.id) == olderMessage && transcript.watch?.since == expanded.cursor)
        FileHandle.standardError.write(Data("PASS iOS paged transcript and MarkRead evidence\n".utf8))
    }
}
#endif
