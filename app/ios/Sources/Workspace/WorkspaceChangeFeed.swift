import Foundation

@MainActor
final class WorkspaceChangeFeed {
    private static var peers: [String: Peer] = [:]
    private let openModels: (String) -> [ConversationModel]
    private var modes: [String: Mode] = [:]
    var onChange: (() -> Void)?

    private enum Mode: Equatable { case connecting, push, legacy }

    init(openModels: @escaping (String) -> [ConversationModel]) {
        self.openModels = openModels
    }

    func pushActive(_ peer: String) -> Bool { modes[peer] == .push }
    func usesLegacyReads(_ peer: String) -> Bool { modes[peer] == .legacy }

    private func setMode(_ mode: Mode, peer: String) {
        guard modes[peer] != mode else { return }
        modes[peer] = mode
        onChange?()
    }

    func follow(_ browsers: [ConversationBrowserModel]) async {
        let subscriptions = browsers.filter { !$0.isPreview && !$0.peer.isEmpty }.map { browser in
            let peer = Self.peers[browser.peer] ?? Peer(id: browser.peer)
            Self.peers[browser.peer] = peer
            return (peer, peer.add(window: self, browser: browser))
        }
        defer { for (peer, id) in subscriptions { peer.remove(id) } }
        let (lifetime, continuation) = AsyncStream<Void>.makeStream()
        defer { continuation.finish() }
        for await _ in lifetime {}
    }

    private final class Subscription {
        let window: WorkspaceChangeFeed
        let browser: ConversationBrowserModel
        var lastFullRead = Date.distantPast

        init(window: WorkspaceChangeFeed, browser: ConversationBrowserModel) {
            self.window = window
            self.browser = browser
        }
    }

    @MainActor
    private final class Peer {
        let id: String
        let client = RemoteClient()
        var subscriptions: [UUID: Subscription] = [:]
        var runner: Task<Void, Never>?
        var mode = Mode.connecting
        private enum Read: Hashable {
            case transcript(ObjectIdentifier)
            case composer(ObjectIdentifier)
            case list(ObjectIdentifier)
        }
        private var reads: [Read: Task<Void, Never>] = [:]
        private var pending = Set<Read>()

        init(id: String) { self.id = id }

        func add(window: WorkspaceChangeFeed, browser: ConversationBrowserModel) -> UUID {
            let key = UUID()
            subscriptions[key] = Subscription(window: window, browser: browser)
            window.setMode(mode, peer: id)
            if runner == nil { runner = Task { await follow() } }
            return key
        }

        func remove(_ key: UUID) {
            if let removed = subscriptions.removeValue(forKey: key),
               !subscriptions.values.contains(where: { $0.window === removed.window }) {
                removed.window.setMode(.connecting, peer: id)
            }
            discardClosedReads(keeping: openModels)
        }

        private var openModels: [ConversationModel] {
            var seen = Set<ObjectIdentifier>()
            return subscriptions.values.flatMap { $0.window.openModels(id) }
                .filter { seen.insert(ObjectIdentifier($0)).inserted }
        }

        private func discardClosedReads(keeping active: [ConversationModel]) {
            guard !reads.isEmpty else { return }
            let models = Set(active.map(ObjectIdentifier.init))
            let browsers = Set(subscriptions.values.map { ObjectIdentifier($0.browser) })
            for key in reads.keys {
                switch key {
                // A rejected delta disables the cursor until the replacement arrives.
                // Let this single, version-checked read finish even if the window hides.
                case .transcript: continue
                case .composer(let id):
                    if models.contains(id) { continue }
                case .list(let id):
                    if browsers.contains(id) { continue }
                }
                reads.removeValue(forKey: key)?.cancel()
                pending.remove(key)
            }
        }

        // Directory and composer notifications invalidate state. Any number arriving
        // during a read need just one follow-up read of the latest revision.
        private func refresh(_ key: Read, _ read: @escaping @MainActor () async -> Void) {
            guard reads[key] == nil else {
                pending.insert(key)
                return
            }
            reads[key] = Task {
                while !Task.isCancelled {
                    pending.remove(key)
                    await read()
                    guard !Task.isCancelled else { return }
                    if !pending.contains(key) {
                        reads[key] = nil
                        return
                    }
                }
            }
        }

        func setMode(_ next: Mode) {
            mode = next
            for subscription in subscriptions.values {
                subscription.window.setMode(next, peer: id)
            }
        }

        func follow() async {
            var list: UInt64 = 0
            var composer: UInt64 = 0
            var runtimeModels: UInt64 = 0
            var retry = 250
            var watchOffset = 0
            var connected = false
            defer {
                runner = nil
                WorkspaceChangeFeed.peers.removeValue(forKey: id)
                client.close()
            }
            while !subscriptions.isEmpty {
                do {
                    #if DEBUG
                    if Acceptance.pollingOnly {
                        connected = false
                        await followLegacy(until: { !Acceptance.pollingOnly })
                        continue
                    }
                    #endif

                    let models = openModels
                    let watching = models.filter { reads[.transcript(ObjectIdentifier($0))] == nil }
                    var identities = Set<ConversationWatch>()
                    let uniqueWatches = watching.compactMap(\.watch).filter { identities.insert($0).inserted }
                    if watchOffset >= uniqueWatches.count { watchOffset = 0 }
                    let watches = Array((uniqueWatches.dropFirst(watchOffset) + uniqueWatches.prefix(watchOffset)).prefix(8))
                    if !uniqueWatches.isEmpty { watchOffset = (watchOffset + watches.count) % uniqueWatches.count }
                    let repairing = watching.count < models.count
                    let problemWork = await ProblemStore.shared.begin()
                    let notice = try await client.application(id, operation: .conversationRead) {
                        try $0.awaitChangesWithData(list: list, composer: composer, conversations: watches,
                                                    topics: [DataCursor(topic: .runtimeModels, cursor: runtimeModels)],
                                                    waitMs: repairing ? 250 : 2_500)
                    }
                    let reconnected = !connected
                    connected = true
                    setMode(.push)
                    retry = 250

                    let recipients = Array(subscriptions.values)
                    let active = openModels
                    discardClosedReads(keeping: active)
                    // Repeated reconnects must not keep rescanning every runtime's history.
                    for subscription in recipients where subscription.lastFullRead == .distantPast ||
                        (reconnected && Date.now.timeIntervalSince(subscription.lastFullRead) > 30) {
                        subscription.lastFullRead = .now
                        subscription.browser.requestRefresh()
                    }
                    for model in active {
                        let key = Read.transcript(ObjectIdentifier(model))
                        guard reads[key] == nil, let watch = model.watch else { continue }
                        if let change = notice.conversations.first(where: {
                            watch.runtimeId == $0.runtimeId && watch.conversationId == $0.conversationId && watch.since == $0.since
                        }), let repair = model.applyChange(change.update, for: watch, observation: change.observation, work: problemWork) {
                            refresh(key, repair)
                        }
                    }
                    let nextModels = notice.topics.first { $0.topic == .runtimeModels }?.cursor ?? runtimeModels
                    if notice.composer != composer || nextModels != runtimeModels || reconnected {
                        for model in active {
                            refresh(.composer(ObjectIdentifier(model))) {
                                model.composer.catalog.hostChanges.send(())
                                await model.composer.loadModels(mode: .observe)
                                await model.composer.pollComposer(recoverSubmission: true)
                            }
                        }
                    }
                    if notice.list != list {
                        for browser in recipients.map(\.browser) {
                            refresh(.list(ObjectIdentifier(browser))) { await browser.readListChange() }
                        }
                    }
                    list = notice.list
                    composer = notice.composer
                    runtimeModels = nextModels
                } catch {
                    connected = false
                    setMode(.connecting)
                    list = 0; composer = 0; runtimeModels = 0
                    try? await Task.sleep(for: .milliseconds(retry))
                    retry = min(retry * 2, 4_000)
                }
            }
        }

        private func followLegacy(until: () -> Bool) async {
            setMode(.legacy)
            while !subscriptions.isEmpty && !until() {
                let recipients = Array(subscriptions.values)
                for subscription in recipients { await subscription.browser.refresh() }
                try? await Task.sleep(for: .seconds(5))
                if recipients.contains(where: { $0.browser.failed }) { return }
            }
        }
    }
}
