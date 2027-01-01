#if DEBUG
import Combine
import UIKit

extension Acceptance {
    static func measureLatency(_ step: Step, controller: WorkspaceController?) async {
        guard let model = controller?.model, let current = model.snapshot else { return log("latency: no conversation") }
        let client = model.client, peer = model.peer, count = max(1, step.count ?? 20)
        let runtime = current.contextRuntimeId, conversation = current.conversation.id, cursor = current.cursor
        var samples: [Double] = []
        do {
            samples = try await withThrowingTaskGroup(of: [Double].self) { group in
                for _ in 0..<max(1, step.parallel ?? 1) {
                    group.addTask {
                        var loop: [Double] = []
                        for _ in 0..<count {
                            let started = ContinuousClock.now
                            _ = try await client.application(peer, operation: .conversationRead) {
                                try $0.snapshotUpdate(runtimeId: runtime, conversationId: conversation, since: cursor)
                            }
                            let elapsed = ContinuousClock.now - started
                            loop.append(Double(elapsed.components.seconds) * 1000 + Double(elapsed.components.attoseconds) / 1e15)
                        }
                        return loop
                    }
                }
                return try await group.reduce(into: []) { $0 += $1 }
            }
        } catch { return log("latency failed \(error)") }
        samples.sort()
        let at = { (q: Double) in Int(samples[min(samples.count - 1, Int(Double(samples.count) * q))].rounded()) }
        let paths = (try? await client.application(peer, operation: .conversationRead) { try $0.connectionStatus() })?.paths ?? []
        let path = paths.map { "\($0.kind)\($0.selected ? "*" : "") rtt=\($0.rttMicroseconds / 1000)ms" }.joined(separator: ", ")
        log("latency \(step.name ?? "snapshotUpdate") parallel=\(step.parallel ?? 1) n=\(samples.count) min=\(at(0)) p50=\(at(0.5)) p90=\(at(0.9)) max=\(Int(samples.last!.rounded())) ms paths=[\(path)]")
    }

    static func measureReads(_ step: Step, controller: WorkspaceController?) async {
        // How long opening (a history page) and going live (the full read) take for the focused conversation.
        guard let model = controller?.model, let current = model.snapshot else { return log("reads: no conversation") }
        let client = model.client, peer = model.peer
        let runtime = current.conversation.runtimeId, conversation = current.conversation.id
        func timed(_ body: @escaping (VeluneApplication) throws -> Void) async -> String {
            let started = ContinuousClock.now
            do { try await client.application(peer, operation: .conversationRead, body) }
            catch { return "failed(\(mobileError(error).prefix(40)))" }
            let elapsed = ContinuousClock.now - started
            return "\(Int(Double(elapsed.components.seconds) * 1000 + Double(elapsed.components.attoseconds) / 1e15))"
        }
        var history: [String] = [], full: [String] = []
        for _ in 0..<max(1, step.count ?? 3) {
            history.append(await timed { _ = try $0.readConversationHistoryPage(runtimeId: runtime, conversationId: conversation, before: nil) })
            full.append(await timed { _ = try $0.readConversation(runtimeId: runtime, conversationId: conversation) })
        }
        log("reads \(model.title.prefix(20)) historyPage=\(history) ms full=\(full) ms")
    }

    static func measureLists(_ step: Step, controller: WorkspaceController?) async {
        // How long the list takes from `text`'s device: the complete read and the indexed preview.
        guard let browser = controller?.lists.browsers.first(where: { $0.peer.hasPrefix(step.text ?? "") }) else { return log("lists: no device") }
        let client = browser.client, peer = browser.peer
        func timed(_ body: @escaping (VeluneApplication) throws -> String) async -> String {
            let started = ContinuousClock.now
            let detail: String
            do { detail = try await client.application(peer, operation: .configurationRead, body) }
            catch { return "failed(\(mobileError(error).prefix(40)))" }
            let elapsed = ContinuousClock.now - started
            return "\(Int(Double(elapsed.components.seconds) * 1000 + Double(elapsed.components.attoseconds) / 1e15))ms/\(detail)"
        }
        var full: [String] = [], indexed: [String] = []
        for _ in 0..<max(1, step.count ?? 2) {
            indexed.append(await timed { app in
                switch try app.readIndexedConversationDirectory() {
                case .complete(let snapshot): return "\(snapshot.conversations.count)"
                case .partial(let snapshot, _): return "\(snapshot.conversations.count) partial"
                case .unknown: return "nil"
                }
            })
            full.append(await timed { "\(try $0.list().conversations.count)" })
        }
        log("lists \(peer.prefix(8)) indexed=\(indexed) full=\(full)")
    }

    static func measureChanges(_ step: Step, controller: WorkspaceController?) async {
        guard let controller, let model = controller.model else { return log("until: no conversation") }
        let began = ContinuousClock.now, deadline = began + .seconds(step.seconds ?? 30)
        var cursor = model.snapshot?.cursor, updates: [Int] = [], first: Date?
        var previous = model.snapshot, differing: [String: Int] = [:]
        while ContinuousClock.now < deadline {
            if model.snapshot?.cursor != cursor {
                cursor = model.snapshot?.cursor; first = first ?? Date()
                if let before = previous, let after = model.snapshot {
                    let old = Dictionary(uniqueKeysWithValues: Mirror(reflecting: before).children.compactMap { child in child.label.map { ($0, String(describing: child.value)) } })
                    for child in Mirror(reflecting: after).children {
                        guard let label = child.label, label != "cursor", old[label] != String(describing: child.value) else { continue }
                        differing[label, default: 0] += 1
                    }
                }
                previous = model.snapshot
                let elapsed = ContinuousClock.now - began
                updates.append(Int(elapsed.components.seconds * 1000 + elapsed.components.attoseconds / 1_000_000_000_000_000))
            }
            if !updates.isEmpty, model.snapshot?.runState != .running { break }
            try? await Task.sleep(for: .milliseconds(10))
        }
        let gaps = zip(updates.dropFirst(), updates).map { $0 - $1 }
        let stamp = first.map { ISO8601DateFormatter.string(from: $0, timeZone: .current, formatOptions: [.withInternetDateTime, .withFractionalSeconds]) } ?? "-"
        log("until updates=\(updates.count) first=\(stamp) gaps=\(gaps) push=\(controller.pushActive(model.peer)) watched=\(model.watch != nil) differing=\(differing)")
    }

    static func countPublications(_ step: Step, controller: WorkspaceController?) async {
        // What republishes while nothing happens: each publication
        // rebuilds the views observing it, an open menu included.
        guard let controller else { return log("publishes: no workspace") }
        var counts: [String: Int] = [:]
        var bag: [AnyCancellable] = []
        func watch<P: Publisher>(_ label: String, _ publisher: P) where P.Failure == Never {
            bag.append(publisher.sink { _ in counts[label, default: 0] += 1 })
        }
        watch("controller", controller.objectWillChange)
        watch("devices", controller.windowStore.objectWillChange)
        watch("directory", controller.windowStore.directory.objectWillChange)
        watch("lists", controller.lists.objectWillChange)
        watch("problems", ProblemStore.shared.objectWillChange)
        if let model = controller.model {
            watch("model", model.objectWillChange)
            watch("composer", model.composer.objectWillChange)
        }
        for browser in controller.lists.browsers {
            let peer = String(browser.peer.prefix(8))
            watch("browser \(peer)", browser.objectWillChange)
            watch("browser \(peer) conversations", browser.$conversations.dropFirst())
            watch("browser \(peer) groups", browser.$groups.dropFirst())
            watch("browser \(peer) runtimes", browser.$runtimes.dropFirst())
            watch("browser \(peer) projects", browser.$projects.dropFirst())
            watch("browser \(peer) harnesses", browser.$harnesses.dropFirst())
            watch("browser \(peer) preferences", browser.$preferences.dropFirst())
            watch("browser \(peer) active", browser.$active.dropFirst())
            watch("browser \(peer) search", browser.$search.dropFirst())
            watch("browser \(peer) managing", browser.$writes.dropFirst())
            watch("browser \(peer) loadingGroups", browser.$loadingGroups.dropFirst())
        }
        watch("directory state", controller.windowStore.directory.$state.dropFirst())
        try? await Task.sleep(for: .seconds(step.seconds ?? 10))
        bag.removeAll()
        log("publishes \(Int(step.seconds ?? 10))s: " + counts.sorted { $0.value > $1.value }.map { "\($0.key)=\($0.value)" }.joined(separator: ", "))
    }
}
#endif
