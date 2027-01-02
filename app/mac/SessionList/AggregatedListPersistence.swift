import Foundation
import VeluneBindings

struct WindowListIntent: Codable, Equatable {
    static let schema = 1
    var schema = WindowListIntent.schema
    var filter: String
    var collapsed: [String]
    var groupOrder: [String]
    var statusIdleExpanded: Bool?
    var viewMode: String? = nil
    var hiddenInboxBuckets: [String]? = nil
    var collapsedForks: [String]?
    var browser: ConversationBrowserPreferences? = nil
    var browsers: [String: ConversationBrowserPreferences]? = nil
    var archived: Bool? = nil
}

@MainActor final class AggregatedListPersistence {
    private(set) var intent = WindowListIntent(filter: "all", collapsed: [], groupOrder: [])
    private let url: URL?
    private let problemTransport: Transport?
    private let failed: (Error) -> Void
    private var pending: DispatchWorkItem?
    private var canWrite = true

    init(home: URL?, problemTransport: Transport? = nil, failed: @escaping (Error) -> Void) {
        self.failed = failed
        self.problemTransport = problemTransport
        url = home?.appendingPathComponent("mac-aggregated-list.json")
        guard let url, FileManager.default.fileExists(atPath: url.path) else { return }
        let attempt = ProblemWork.beforeSynchronousOperation(transport: problemTransport)
        let data = try? Data(contentsOf: url)
        let file = data.flatMap { try? JSONDecoder().decode(WindowListIntent.self, from: $0) }
        guard let file, file.schema == WindowListIntent.schema else {
            canWrite = ProblemWork.$current.withValue(attempt) { UnreadableStateFile.replaceWithDefaults(url, report: failed) }
            return
        }
        intent = file
    }

    func save(_ file: WindowListIntent) {
        intent = file
        guard canWrite, let url else { return }
        pending?.cancel()
        let work = DispatchWorkItem { [url, failed, problemTransport] in
            ProblemWork.run(transport: problemTransport) {
                do {
                    let data = try JSONEncoder().encode(file)
                    try data.write(to: url, options: .atomic)
                } catch {
                    ProblemWork.complete { failed(NSError(domain: "VelunePersistence", code: 2, userInfo: [NSLocalizedDescriptionKey: L10n.text("聚合列表设置保存失败：{value}", error.localizedDescription)])) }
                }
            }
        }
        pending = work
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 0.3, execute: work)
    }

    func saveChanges(from previous: WindowListIntent, to current: WindowListIntent) {
        var recent = intent
        if previous.filter != current.filter {
            if let browser = recent.browser {
                recent.browsers = [recent.filter: browser]
                recent.browser = nil
            }
            recent.filter = current.filter
        }
        if previous.groupOrder != current.groupOrder { recent.groupOrder = current.groupOrder }
        recent.collapsed = Self.applyToggles(from: previous.collapsed, to: current.collapsed, in: recent.collapsed)
        if previous.archived != current.archived { recent.archived = current.archived }
        if previous.statusIdleExpanded != current.statusIdleExpanded { recent.statusIdleExpanded = current.statusIdleExpanded }
        if previous.collapsedForks != current.collapsedForks {
            recent.collapsedForks = Self.applyToggles(from: previous.collapsedForks ?? [],
                                                    to: current.collapsedForks ?? [], in: recent.collapsedForks ?? [])
        }
        if recent != intent { save(recent) }
    }

    func saveBrowserChange(from before: ConversationBrowserPreferences, to after: ConversationBrowserPreferences, filter: String) {
        var recent = intent
        var browsers = recent.browsers ?? recent.browser.map { [recent.filter: $0] } ?? [:]
        browsers[filter] = mergeConversationBrowserEdit(before: before, after: after, recent: browsers[filter] ?? before)
        recent.browsers = browsers
        recent.browser = nil
        if recent != intent { save(recent) }
    }

    func normalizeFilter(pairedPeers: Set<String>) {
        let filter = AggregatedListModel.DeviceFilter(persisted: intent.filter)
        guard let peer = filter.peerID, !pairedPeers.contains(peer) else { return }
        var recent = intent
        if let browser = recent.browser {
            recent.browsers = [recent.filter: browser]
            recent.browser = nil
        }
        recent.filter = "all"
        save(recent)
    }

    private static func applyToggles(from before: [String], to after: [String], in recent: [String]) -> [String] {
        let prior = Set(before), next = Set(after)
        return recent.filter { !prior.contains($0) || next.contains($0) }
            + after.filter { !prior.contains($0) && !recent.contains($0) }
    }
}
