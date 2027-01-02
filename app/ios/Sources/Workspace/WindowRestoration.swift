import Foundation

struct PendingComposerCreation: Codable { var inputID: String; var ownerID: String; var runtimeID: String; var conversationID: String; var choices: ComposerTargetChoices? = nil; var submissionID: String? = nil }

struct PendingComposerSubmission: Codable {
    var id: String
    var ownerID: String
    var conversationID: String?
    var original: ComposerInput
    var problemAttempt: UInt64? = nil

    var registration: ComposerSubmissionRegistration {
        .init(submissionId: id, context: conversationID.map { .conversation(ownerId: ownerID, conversationId: $0) } ?? .newConversation,
              inputId: original.id, expectedRevision: original.revision, content: original.content)
    }
}

struct ComposerState: Codable {
    var composerSchema: Int? = 2
    var sharedTarget: ComposerTarget?
    var unboundTarget: ComposerTargetChoices?
    var pickedModels: Set<String>?
    var targetPending: Bool?
    var targetBaseline: UInt64?
    var legacyTarget: ComposerTargetChoices?
    var text = ""
    var selection: ModelSelection?
    var following = true
    var offset: CGFloat = 0
    var destination: DraftDestination?
    var choices: [String: TurnChoice]?
    var sharedInput: ComposerInput?
    var composerPending: Bool?
    var composerBaseline: UInt64?
    var legacyInput: ComposerInputContent?
    var composerUnbound: Bool?
    var composerDirectoryRevision: UInt64?
    var pendingCreation: PendingComposerCreation?
    var pendingSubmission: PendingComposerSubmission?
    var pendingSubmissionChecks: [PendingComposerSubmission]?
    var pendingEditSubmissionIDs: [String]?
    var composerBindingRevision: UInt64?
    var composerBindingBaseline: UInt64?
    var windowChoice: WindowExecutionChoice?

    func legacyChoices(defaultRuntime: String? = nil) -> ComposerTargetChoices {
        .init(runtimeId: destination?.runtime ?? defaultRuntime, runtimeOwnerId: nil,
              choices: (choices ?? [:]).map { .init(ownerId: "", runtimeId: $0.key, choice: $0.value) },
              choiceEdited: true)
    }
}

struct DraftDestination: Codable {
    var runtime: String
    var cwd: String?
    var project: String?
    var projectName: String?
    var awaitingProjectAgent: Bool?
    var temporary: Bool?
}

struct BrowserIntent: Codable, Equatable {
    var preferences: ConversationBrowserPreferences?
    var archived: Bool

    func apply(to application: VeluneApplication) throws -> ConfigurationSnapshot {
        if let view = preferences {
            let page = try application.setConversationBrowserPreferences(preferences: view)
            if page.showsArchived == archived { return page }
        }
        return try application.showArchivedConversations(archived: archived)
    }

    func applyingEdit(from before: Self, to after: Self) -> Self {
        var result = self
        if let previous = before.preferences, let edited = after.preferences, previous != edited {
            result.preferences = mergeConversationBrowserEdit(before: previous, after: edited, recent: preferences ?? previous)
        }
        if before.archived != after.archived { result.archived = after.archived }
        return result
    }
}

struct WindowListIntent: Codable {
    static let recentKey = "sidebar.recentIntent"
    var peers: [String: BrowserIntent] = [:]
    var collapsedForks: Set<String> = []
    var filter: String?
    var allDevicePresentation: ListPresentation?

    static func recent(in defaults: UserDefaults) -> Self {
        if let data = defaults.data(forKey: recentKey), let intent = try? JSONDecoder().decode(Self.self, from: data) { return intent }
        return Self(collapsedForks: Set(defaults.stringArray(forKey: "sidebar.collapsedForks") ?? []))
    }
}

struct ListPresentation: Codable, Equatable {
    var grouping: ConversationBrowserGrouping
    var groupSort: ConversationGroupSort
    var attentionFirst: Bool

    init(_ preferences: ConversationBrowserPreferences) {
        grouping = preferences.grouping
        groupSort = preferences.groupSort
        attentionFirst = preferences.attentionFirst
    }

    func apply(to preferences: inout ConversationBrowserPreferences) {
        preferences.grouping = grouping
        preferences.groupSort = groupSort
        preferences.attentionFirst = attentionFirst
    }
}

struct WindowExecutionChoice: Codable {
    let peer: String
    let destination: DraftDestination
    let choice: TurnChoice?
    let kind: RuntimeKind?
}

struct NamedWorkspaceWindow: Codable {
    let id: String
    let name: String
}

struct WindowInterface: Codable {
    var sidebarVisible = true
    var inspectorVisible = false
    var inspectorPanel = ConversationPanel.outline
}

struct WindowRecord: Codable {
    var peer: String?
    var selected: ConversationTarget?
    var composers: [String: ComposerState] = [:]
    var drafts: [String: ConversationTarget] = [:]
    var layouts: [String: WorkspaceLayout]?
    var workspace: WorkspaceLayout?
    var listIntent: WindowListIntent?
    var executionChoice: WindowExecutionChoice?
    var projectAgents: [String: [String: String]]?
    var namedWindow: NamedWorkspaceWindow?
    var interface: WindowInterface?

    func restoredLayout() -> WorkspaceLayout {
        if var workspace { workspace.assign(peer: peer ?? ""); return workspace }
        guard let peer else { return WorkspaceLayout() }
        var layout = layouts?[peer] ?? selected.map { WorkspaceLayout(showing: $0) } ?? WorkspaceLayout()
        layout.assign(peer: peer)
        for (other, saved) in (layouts ?? [:]).sorted(by: { $0.key < $1.key }) where other != peer {
            var saved = saved
            saved.assign(peer: other)
            layout.prependClosedTabs(from: saved)
        }
        return layout
    }

    /// Fields this version no longer has are ignored: an update that retires one
    /// must not cost the window its tabs and drafts.
    static func decode(_ value: Any) throws -> Self {
        guard let data = value as? Data else { throw CocoaError(.coderReadCorrupt) }
        let record = try JSONDecoder().decode(Self.self, from: data)
        guard record.composers.values.allSatisfy({ $0.composerSchema == nil || $0.composerSchema == 2 }) else {
            throw CocoaError(.coderReadCorrupt, userInfo: [NSLocalizedDescriptionKey: L10n.text("输入区内容的版本不受支持")])
        }
        return record
    }
}

extension WindowRecord {
    /// Tabs and drafts must decode. List view, panels and the default agent are
    /// easy to choose again, so an unreadable one only falls back on its own.
    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        self.init(peer: try values.decodeIfPresent(String.self, forKey: .peer),
                  selected: try values.decodeIfPresent(ConversationTarget.self, forKey: .selected),
                  composers: try values.decode([String: ComposerState].self, forKey: .composers),
                  drafts: try values.decode([String: ConversationTarget].self, forKey: .drafts),
                  layouts: try values.decodeIfPresent([String: WorkspaceLayout].self, forKey: .layouts),
                  workspace: try values.decodeIfPresent(WorkspaceLayout.self, forKey: .workspace),
                  listIntent: try? values.decodeIfPresent(WindowListIntent.self, forKey: .listIntent),
                  executionChoice: try? values.decodeIfPresent(WindowExecutionChoice.self, forKey: .executionChoice),
                  projectAgents: try? values.decodeIfPresent([String: [String: String]].self, forKey: .projectAgents),
                  namedWindow: try values.decodeIfPresent(NamedWorkspaceWindow.self, forKey: .namedWindow),
                  interface: try? values.decodeIfPresent(WindowInterface.self, forKey: .interface))
    }
}

struct TabHandoff {
    let record: WindowRecord
    let detachFromSource: @MainActor () -> Void
}

@MainActor
struct WindowRestoration {
    private static let namedPrefix = "workspace.named."
    private let defaults: UserDefaults
    private let key: String

    static func restore(route: WindowRoute, defaults: UserDefaults,
                        handoff: () -> TabHandoff? = { nil }) -> (WindowRecord, Self) {
        let key = "workspace." + route.id
        var routeTarget = route.target
        if routeTarget?.peer.isEmpty == true, let peer = route.peer { routeTarget?.peer = peer }
        var initial = WindowRecord(peer: route.peer, workspace: routeTarget.map { WorkspaceLayout(showing: $0) } ?? WorkspaceLayout())
        var recent = WindowListIntent.recent(in: defaults)
        if let peer = route.peer { recent.filter = peer }
        initial.listIntent = route.inheritedList.flatMap { try? JSONDecoder().decode(WindowListIntent.self, from: $0) }
            ?? recent
        func finish(_ error: Error? = nil) {
            guard route.peer != "preview" else { return }
            ProblemStore.shared.finishSynchronous(key: "window-restore:" + route.id, source: "恢复窗口", context: route.id, error: error)
        }
        do {
            let restoration = Self(defaults: defaults, key: key)
            if let value = defaults.object(forKey: key) {
                var record = try WindowRecord.decode(value)
                if record.listIntent == nil {
                    recent.filter = record.workspace == nil ? nil : record.peer
                    record.listIntent = recent
                }
                if let entry = record.namedWindow { record.namedWindow = restoration.namedRecord(entry.id)?.namedWindow }
                finish()
                return (record, restoration)
            }
            if let id = route.namedWindow, let record = restoration.namedRecord(id) {
                finish()
                return (record, restoration)
            }
            if let move = handoff() {
                try restoration.save(move.record)
                move.detachFromSource()
                finish()
                return (move.record, restoration)
            }
            return (initial, restoration)
        } catch {
            // Keep the unreadable bytes aside and go on saving, so one bad record
            // costs one restore instead of every later one.
            defaults.set(defaults.object(forKey: key), forKey: "workspace.unreadable." + route.id)
            finish(MobileError.rejected(L10n.text("上次的窗口内容无法读取，已另存备份。这次从空窗口开始，之后会照常保存。{value}", error.localizedDescription)))
            return (initial, Self(defaults: defaults, key: key))
        }
    }

    func save(_ record: WindowRecord) throws {
        let bytes = try JSONEncoder().encode(record)
        if let entry = record.namedWindow { defaults.set(bytes, forKey: Self.namedPrefix + entry.id) }
        defaults.set(bytes, forKey: key)
    }

    func discardIntent() {
        guard let value = defaults.object(forKey: key), (try? WindowRecord.decode(value)) != nil else { return }
        defaults.removeObject(forKey: key)
    }

    private func namedRecord(_ id: String) -> WindowRecord? {
        guard UUID(uuidString: id) != nil, let value = defaults.object(forKey: Self.namedPrefix + id),
              let record = try? WindowRecord.decode(value), record.namedWindow?.id == id else { return nil }
        return record
    }

    func namedWindows() -> [NamedWorkspaceWindow] {
        defaults.dictionaryRepresentation().keys
            .filter { $0.hasPrefix(Self.namedPrefix) }
            .compactMap { namedRecord(String($0.dropFirst(Self.namedPrefix.count)))?.namedWindow }
            .sorted { ($0.name, $0.id) < ($1.name, $1.id) }
    }

    func deleteNamed(_ id: String) {
        guard namedRecord(id) != nil else { return }
        defaults.removeObject(forKey: Self.namedPrefix + id)
    }

    static func namedWindow(inScene session: String, defaults: UserDefaults) -> String? {
        guard let id = defaults.string(forKey: "workspace.scene." + session),
              let value = defaults.object(forKey: "workspace." + id) else { return nil }
        return (try? WindowRecord.decode(value))?.namedWindow?.id
    }

    static func discardIntent(id: String, defaults: UserDefaults) {
        Self(defaults: defaults, key: "workspace." + id).discardIntent()
    }
}
