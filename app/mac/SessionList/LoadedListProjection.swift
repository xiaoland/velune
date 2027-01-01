import Foundation
import VeluneBindings

struct LoadedListInput {
    enum Source: Equatable {
        case directory(Int, overlay: Int)
        case search(Int)
    }

    struct Revision: Equatable {
        let store: ObjectIdentifier
        let reader: ObjectIdentifier?
        let source: Source
        let activity: [String: ConversationActivityFact]
    }

    let revision: Revision
    let rows: [Conversation]
    let window: LoadedConversationWindow

    init(revision: Revision, rows: [Conversation]) {
        self.revision = revision
        var unique: [Conversation] = []
        var seen = Set<String>()
        var sourceGroups: [String: [ConversationGroupKey]] = [:]
        for row in rows {
            if seen.insert(row.id).inserted { unique.append(row) }
            for group in row.sourceGroups where sourceGroups[row.id]?.contains(group) != true {
                sourceGroups[row.id, default: []].append(group)
            }
        }
        self.rows = unique
        window = LoadedConversationWindow(rows: unique.map { row in
            row.projectionFacts(activity: revision.activity[row.id], sourceGroups: sourceGroups[row.id] ?? [])
        })
    }
}

extension AggregatedListModel {
    func projectedSections(on device: Device, inScope: Bool) -> [Section] {
        let store = device.store
        let read = searches[device.id]
        let scope = scopedPreferences(for: device)
        let preferences = scope ?? browserPreferences ?? filteredDevice.store.directory.preferences ?? ConversationBrowser().preferences
        let searching = usesFullListSearch && !(groupsByStatus && store.isPreview)
        let source: LoadedListInput.Source
        var pages: [ConversationGroup]
        if searching {
            guard let read, let results = read.searchRead.results else { return [] }
            source = .search(read.searchRowsRevision)
            pages = read.currentSearch ? results.groups : []
        } else {
            source = .directory(store.directory.conversationRevision, overlay: scope == nil ? 0 : read?.windowRowsRevision ?? 0)
            if scope == nil && !archived {
                pages = store.directory.groups
            } else {
                pages = read?.currentList == true ? read?.scopedList.results?.groups ?? [] : []
            }
        }
        let revision = LoadedListInput.Revision(store: ObjectIdentifier(store), reader: read.map { ObjectIdentifier($0) },
            source: source, activity: store.activityFacts)
        let input: LoadedListInput
        if let loaded = loadedProjections[device.id], loaded.revision == revision {
            input = loaded
        } else {
            let rows = searching ? read?.searchRead.results?.conversations.filter { $0.group != nil } ?? []
                : windowRows(base: store.conversations, supplemental: scope == nil ? [] : read?.windowRows ?? [])
            input = LoadedListInput(revision: revision, rows: rows)
            loadedProjections[device.id] = input
        }
        return input.window.project(pages: pages, preferences: preferences, archived: archived,
                                    search: searching ? .matched : .none, deviceInScope: inScope).map { projected in
            let group = projected.group
            let members = projected.indices.map { index -> Conversation in
                var row = input.rows[Int(index)]
                row.group = group.key
                return row
            }
            return Section(device: device, group: group, title: groupTitle(group, store: store), contents: .device(members))
        }
    }

    private func windowRows(base: [Conversation], supplemental: [Conversation]) -> [Conversation] {
        guard !supplemental.isEmpty else { return base }
        var byID: [String: Conversation] = [:]
        var order: [String] = []
        func merge(_ conversation: Conversation, authoritative: Bool) {
            if var existing = byID[conversation.id] {
                for group in conversation.sourceGroups where !existing.sourceGroups.contains(group) {
                    existing.sourceGroups.append(group)
                }
                if authoritative {
                    var next = conversation
                    for group in existing.sourceGroups where !next.sourceGroups.contains(group) {
                        next.sourceGroups.append(group)
                    }
                    existing = next
                }
                byID[conversation.id] = existing
            } else {
                order.append(conversation.id)
                byID[conversation.id] = conversation
            }
        }
        for conversation in supplemental { merge(conversation, authoritative: false) }
        // The live directory owns facts for overlapping rows. A scoped window
        // contributes other loaded rows and descriptors for its own intent.
        for conversation in base { merge(conversation, authoritative: true) }
        return order.compactMap { byID[$0] }
    }
}

extension Conversation {
    func projectionFacts(activity: ConversationActivityFact? = nil,
                         sourceGroups: [ConversationGroupKey] = []) -> LoadedConversationFacts {
        LoadedConversationFacts(id: id, runtimeId: runtimeID, title: title, createdAtUnixMs: createdAtUnixMs,
            project: project, initiator: initiator, pinned: pinned,
            archived: archived, child: parentConversationID != nil,
            activity: activity, failed: failed, unread: unread, positions: positions, sourceGroups: sourceGroups)
    }
}
