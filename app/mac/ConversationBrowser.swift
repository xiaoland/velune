import Foundation
import UniformTypeIdentifiers
import VeluneBindings

struct ConversationBrowser {
    enum Grouping: String, CaseIterable, Identifiable {
        case none, runtime, project, status
        var id: Self { self }
        var title: String { switch self { case .none: L10n.text("不分组"); case .runtime: L10n.text("代理"); case .project: L10n.text("项目"); case .status: L10n.text("状态") } }
        var binding: ConversationBrowserGrouping {
            switch self { case .none: .none; case .runtime: .runtime; case .project: .project; case .status: .status }
        }
        init(_ value: ConversationBrowserGrouping) {
            self = switch value { case .none: .none; case .runtime: .runtime; case .project: .project; case .status: .status }
        }
    }
    enum GroupSort: String, CaseIterable, Identifiable {
        case activity, manual
        var id: Self { self }
        var title: String { self == .activity ? L10n.text("创建时间") : L10n.text("手动") }
    }
    enum InitiatorFilter: String, CaseIterable, Identifiable {
        case human, all, agent, automation
        var id: Self { self }
        var title: String {
            switch self { case .human: L10n.text("我发起的"); case .all: L10n.text("全部"); case .agent: L10n.text("代理发起的"); case .automation: L10n.text("自动化") }
        }
        var binding: ConversationInitiatorFilter? {
            switch self { case .human: nil; case .all: .all; case .agent: .agent; case .automation: .automation }
        }
        init(_ value: ConversationInitiatorFilter?) {
            self = switch value ?? .human { case .human: .human; case .all: .all; case .agent: .agent; case .automation: .automation }
        }
    }
    enum ProjectFilter: Hashable {
        case all, unspecified, path(String)
    }
    private(set) var preferences = ConversationBrowserPreferences(
        grouping: .none, runtimeId: nil,
        project: .all, collapsed: [], groupSort: .activity, groupOrder: [], initiator: nil
    )
    var grouping: Grouping {
        get { Grouping(preferences.grouping) }
        set { preferences.grouping = newValue.binding }
    }
    var runtimeID: String? {
        get { preferences.runtimeId }
        set { preferences.runtimeId = newValue }
    }
    var project: ProjectFilter {
        get {
            switch preferences.project {
            case .all: .all
            case .unspecified: .unspecified
            case .path(let path): .path(path)
            }
        }
        set {
            preferences.project = switch newValue {
            case .all: .all
            case .unspecified: .unspecified
            case .path(let path): .path(path: path)
            }
        }
    }
    var initiator: InitiatorFilter {
        get { InitiatorFilter(preferences.initiator) }
        set { preferences.initiator = newValue.binding }
    }
    var collapsed: [ConversationGroupKey] {
        get { preferences.collapsed }
        set { preferences.collapsed = newValue }
    }
    var groupSort: GroupSort {
        get { preferences.groupSort == .manual ? .manual : .activity }
        set { preferences.groupSort = newValue == .manual ? .manual : .activity }
    }
    var groupOrder: [ConversationGroupKey] {
        get { preferences.groupOrder }
        set { preferences.groupOrder = newValue }
    }
    mutating func restore(_ value: ConversationBrowserPreferences) { preferences = value }
    var hasFilters: Bool { runtimeID != nil || project != .all || initiator != .human }

    func isCollapsed(_ key: ConversationGroupKey) -> Bool { collapsed.contains(key) }
    mutating func setCollapsed(_ key: ConversationGroupKey, _ value: Bool) {
        if value { if !collapsed.contains(key) { collapsed.append(key) } } else { collapsed.removeAll { $0 == key } }
    }

    static func orderable(_ key: ConversationGroupKey) -> Bool {
        switch key { case .project, .runtime: true; case .pinned, .all, .status: false }
    }
    mutating func setGroupSort(_ value: GroupSort, shown: [ConversationGroupKey]) {
        if value == .manual { groupOrder += shown.filter { Self.orderable($0) && !groupOrder.contains($0) } }
        groupSort = value
    }

    mutating func move(_ key: ConversationGroupKey, before target: ConversationGroupKey?, shown: [ConversationGroupKey]) {
        let shown = shown.filter(Self.orderable)
        guard shown.contains(key), key != target else { return }
        var moved = shown.filter { $0 != key }
        moved.insert(key, at: target.flatMap { moved.firstIndex(of: $0) } ?? moved.count)
        guard moved != shown else { return }
        if groupSort == .manual {
            let order = groupOrder + shown.filter { !groupOrder.contains($0) }
            var next = moved.makeIterator()
            groupOrder = order.map { shown.contains($0) ? next.next()! : $0 }
        } else {
            groupOrder = moved + groupOrder.filter { !shown.contains($0) }
        }
        groupSort = .manual
    }


    /// The user-owned project's display name; `id` is a project library id, never a path.
    static func projectName(_ id: String, projects: [ConversationProject]) -> String {
        projects.first { $0.path == id }?.name ?? L10n.text("未知项目")
    }

    struct ProjectNames {
        private let known: [String: String]

        init(_ projects: [ConversationProject] = []) {
            known = Dictionary(projects.map { ($0.path, $0.name ?? L10n.text("未知项目")) }, uniquingKeysWith: { first, _ in first })
        }

        subscript(id: String) -> String { known[id] ?? L10n.text("未知项目") }
        func contains(_ id: String) -> Bool { known[id] != nil }
    }
}

enum ConversationLink {
    static var scheme: String { MacExecutionContext.admitted.conversationScheme }
    static func url(runtimeID: String, conversationID: String) -> URL {
        var components = URLComponents()
        components.scheme = scheme; components.host = "conversation"
        components.queryItems = [URLQueryItem(name: "runtime", value: runtimeID), URLQueryItem(name: "id", value: conversationID)]
        return components.url!
    }
    static func conversation(in url: URL) -> (runtimeID: String, conversationID: String)? {
        guard url.scheme == scheme, url.host == "conversation",
              let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems,
              let runtime = items.first(where: { $0.name == "runtime" })?.value, !runtime.isEmpty,
              let id = items.first(where: { $0.name == "id" })?.value, !id.isEmpty else { return nil }
        return (runtime, id)
    }

    static let dragType = UTType(exportedAs: "local.velune.conversation-link")
    static let groupDragType = UTType(exportedAs: "local.velune.conversation-group")
    static let dropTypes: [UTType] = [dragType, .url]

    static func itemProvider(runtimeID: String, conversationID: String) -> NSItemProvider {
        let data = url(runtimeID: runtimeID, conversationID: conversationID).dataRepresentation
        let provider = NSItemProvider()
        provider.registerDataRepresentation(forTypeIdentifier: dragType.identifier, visibility: .ownProcess) { (done: @escaping @Sendable (Foundation.Data?, Swift.Error?) -> Void) -> Progress? in
            done(data, nil)
            return nil
        }
        return provider
    }

    static func groupItemProvider() -> NSItemProvider {
        let provider = NSItemProvider()
        provider.registerDataRepresentation(forTypeIdentifier: groupDragType.identifier, visibility: .ownProcess) { (done: @escaping @Sendable (Foundation.Data?, Swift.Error?) -> Void) -> Progress? in
            done(Data(), nil)
            return nil
        }
        return provider
    }

    static func load(_ provider: NSItemProvider, then handle: @escaping @Sendable (URL) -> Void) {
        if provider.hasItemConformingToTypeIdentifier(dragType.identifier) {
            _ = provider.loadDataRepresentation(forTypeIdentifier: dragType.identifier) { data, _ in
                if let data, let url = URL(dataRepresentation: data, relativeTo: nil) { handle(url) }
            }
        } else {
            _ = provider.loadObject(ofClass: NSURL.self) { object, _ in
                if let url = object as? URL { handle(url) }
            }
        }
    }
}
