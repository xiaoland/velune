import Foundation

/// Compile together with app/ios/Sources/Workspace/WorkspaceChangeFeed.swift.
/// The host can advance while a tab is fetching a replacement transcript, a
/// composer is synchronizing and the directory is still refreshing.
@main @MainActor struct CheckWorkspaceChanges {
    static func main() async {
        let a = ConversationModel("live")
        let b = ConversationModel("repair")
        let browser = ConversationBrowserModel()
        let feed = WorkspaceChangeFeed { _ in [a, b] }
        let follow = Task { await feed.follow([browser]) }
        let host = RemoteClient.host
        a.composer.blocked = false
        host.through = 1
        await until("directory, composer and repair must start independently") {
            browser.directory.active && b.composer.active && b.fullRead.active
        }

        host.through = 4
        await until("live conversation was blocked by another read") { a.received == [1, 2, 3, 4] }
        precondition(b.received.isEmpty && b.fullRead.calls == 1)
        precondition(browser.directory.calls == 1 && b.composer.calls == 1)
        b.fullRead.blocked = false
        browser.directory.blocked = false
        b.composer.blocked = false
        await until("a change during a read must be picked up after it finishes") {
            b.received == [1] && browser.directory.calls == 2 && b.composer.calls == 2
        }

        // The wait already in flight can omit the recovering tab. The next
        // one must include it with the cursor returned by the full read.
        host.through = 6
        await until("recovered conversation failed to catch up") { b.received.last == 6 && a.received.last == 6 }
        precondition(b.fullRead.calls == 1 && host.lastWait == 2_500)
        b.composer.blocked = true
        host.through = 7
        await until("composer did not start") { b.composer.active }
        follow.cancel()
        await follow.value
        host.through = 8
        await until("the last window left a refresh or subscription running") { !b.composer.active && host.closed }
        print("PASS iOS independent transcript delivery, refresh coalescing and recovery")
    }

    static func until(_ failure: String, _ condition: () -> Bool) async {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition() {
            precondition(ContinuousClock.now < deadline, failure)
            try? await Task.sleep(for: .milliseconds(2))
        }
    }
}

@MainActor final class Read {
    var blocked = true
    var active = false
    var calls = 0

    func run() async {
        precondition(!active, "A newer revision started a second concurrent read")
        active = true
        calls += 1
        defer { active = false }
        while blocked && !Task.isCancelled { try? await Task.sleep(for: .milliseconds(2)) }
    }

    func pollComposer() async { await run() }
}

@MainActor final class ConversationBrowserModel {
    let isPreview = false, failed = false, peer = "host"
    let directory = Read()
    func requestRefresh() {}
    func refresh() async {}
    func readListChange() async { await directory.run() }
}

@MainActor final class ConversationModel {
    let composer = Read(), fullRead = Read()
    var watch: ConversationWatch?
    var received = [UInt64]()

    init(_ id: String) { watch = ConversationWatch(conversationId: id, since: 0) }

    func applyChange(_ revision: UInt64, for target: ConversationWatch) -> (@MainActor () async -> Void)? {
        precondition(target == watch && target.since < revision)
        if target.conversationId == "repair" && target.since == 0 {
            return { [self] in
                await fullRead.run()
                accept(revision)
            }
        }
        accept(revision)
        return nil
    }

    private func accept(_ revision: UInt64) {
        received.append(revision)
        watch?.since = revision
    }
}

struct ConversationWatch: Hashable {
    let runtimeId = "r"
    let conversationId: String
    var since: UInt64
}

struct Change {
    let runtimeId: String, conversationId: String
    let since: UInt64, update: UInt64
}

struct Notice {
    let list: UInt64, composer: UInt64
    let conversations: [Change]
}

@MainActor final class Host {
    var revision: UInt64 = 0, through: UInt64 = 0
    var lastWait: UInt32 = 0
    var closed = false

    func awaitChangesWithData(list: UInt64, composer: UInt64, conversations: [ConversationWatch],
                              topics: [Int], waitMs: UInt32) throws -> Notice {
        revision += 1
        lastWait = waitMs
        return Notice(list: revision, composer: revision, conversations: conversations.map {
            Change(runtimeId: $0.runtimeId, conversationId: $0.conversationId, since: $0.since, update: revision)
        })
    }
}

@MainActor final class RemoteClient {
    enum Operation { case conversationRead }
    static let host = Host()

    func application<T>(_ peer: String, operation: Operation, _ body: @escaping (Host) throws -> T) async throws -> T {
        while Self.host.revision >= Self.host.through { try await Task.sleep(for: .milliseconds(2)) }
        return try body(Self.host)
    }

    func close() { Self.host.closed = true }
}
