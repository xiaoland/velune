import Foundation

struct BrowserLoadedListProjection {
    struct Revision: Equatable {
        let searching: Bool
        let rows: Int
        let activity: Int
    }

    struct Intent: Equatable {
        let preferences: ConversationBrowserPreferences
        let archived: Bool
        let inScope: Bool
        let pageRevision: Int?
    }

    struct Section {
        let group: ConversationGroup
        let rows: [ListedConversation]
        let signalsLoadedOnly: UInt32?
    }

    let revision: Revision
    let rows: [ListedConversation]
    let window: LoadedConversationWindow
    var intent: Intent?
    var sections: [Section] = []
}

extension ConversationBrowserModel {
    func projectedSections(presentation: ConversationBrowserPreferences?, inScope: Bool,
                           archived: Bool, searching: Bool, query: String) -> [DeviceSection] {
        guard var intent = preferences ?? presentation else { return [] }
        if let presentation { ListPresentation(presentation).apply(to: &intent) }
        let matchesIntent = (isPreview ? preferences : receivedPreferences) == intent
            && (isPreview ? showsArchived : receivedArchive) == archived
        let pages: [ConversationGroup]
        if searching {
            guard self.query == query, let searchResults else { return [] }
            pages = receivedSearchRevision == viewRevision && matchesIntent ? searchResults.groups : []
        } else {
            pages = matchesIntent ? groups : []
        }
        let revision = BrowserLoadedListProjection.Revision(searching: searching,
            rows: searching ? searchRowsRevision : listRowsRevision, activity: activeRowsRevision)
        var input: BrowserLoadedListProjection
        if let previous = loadedListProjection, previous.revision == revision {
            input = previous
        } else {
            let source = searching ? searchResults?.conversations.filter { $0.group != nil } ?? [] : conversations
            var seen = Set<String>()
            var rows: [ListedConversation] = []
            var sourceGroups: [String: [ConversationGroupKey]] = [:]
            for row in source {
                if seen.insert(row.conversation.id).inserted { rows.append(row) }
                if let group = row.group, sourceGroups[row.conversation.id]?.contains(group) != true {
                    sourceGroups[row.conversation.id, default: []].append(group)
                }
            }
            input = BrowserLoadedListProjection(revision: revision, rows: rows, window: makeLoadedWindow(rows, sourceGroups: sourceGroups))
        }
        let key = BrowserLoadedListProjection.Intent(preferences: intent, archived: archived, inScope: inScope,
            pageRevision: pages.isEmpty ? nil : (searching ? searchRowsRevision : listGroupsRevision))
        if input.intent != key {
            let source = input.rows
            let projected = input.window.project(pages: pages, preferences: intent, archived: archived,
                search: searching ? .matched : .none, deviceInScope: inScope)
            input.sections = projected.map { section in
                let rows = section.indices.map { index in
                    var row = source[Int(index)]
                    row.group = section.group.key
                    return row
                }
                return .init(group: section.group, rows: rows, signalsLoadedOnly: section.signalsLoadedOnly)
            }
            input.intent = key
            loadedListProjection = input
        }
        return input.sections.map { DeviceSection(browser: self, group: $0.group, projectedRows: $0.rows, signalsLoadedOnly: $0.signalsLoadedOnly) }
    }

    private func makeLoadedWindow(_ rows: [ListedConversation], sourceGroups: [String: [ConversationGroupKey]]) -> LoadedConversationWindow {
        let facts = Dictionary(active.map { ($0.conversationId, $0) }, uniquingKeysWith: { first, _ in first })
        return LoadedConversationWindow(rows: rows.map { row in
            let session = row.conversation
            return LoadedConversationFacts(id: session.id, runtimeId: session.runtimeId, title: session.title.localizedText,
                createdAtUnixMs: session.createdAtUnixMs,
                project: row.project, initiator: session.initiator, pinned: row.pinned, archived: row.archived,
                child: session.parentConversationId != nil,
                activity: facts[session.id], failed: row.failed, unread: row.unread, positions: row.positions,
                sourceGroups: sourceGroups[session.id] ?? [])
        })
    }
}
