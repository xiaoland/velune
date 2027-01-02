import AppKit
import Combine
import Foundation
import VeluneBindings

extension ConversationGroupKey {
    var stableID: String {
        switch self {
        case .pinned: "pinned"
        case .all: "all"
        case .runtime(let id): "runtime:\(id)"
        case .project(let path?): "project:\(path)"
        case .project(nil): "project:"
        case .status(let status): "status:\(status.stableID)"
        }
    }
}

extension AggregatedListModel {
    final class Row: Identifiable {
        let id: AggregatedRowID
        let device: Device
        let conversation: Conversation
        let activity: ConversationListActivity
        let subtitle: String?
        let fork: ConversationForkTree.Node?

        init(id: AggregatedRowID, device: Device, conversation: Conversation, activity: ConversationListActivity,
             subtitle: String? = nil, fork: ConversationForkTree.Node? = nil) {
            self.id = id
            self.device = device
            self.conversation = conversation
            self.activity = activity
            self.subtitle = subtitle
            self.fork = fork
        }
    }
    struct PageSource: Identifiable {
        let device: Device
        let group: ConversationGroup
        var id: String { device.id }
    }

    struct Section: Identifiable, Equatable {
        enum Contents {
            case device([Conversation])
            case project(rows: [Row], pages: [PageSource])
            case status(rows: [Row], pages: [PageSource])
        }

        let device: Device
        let group: ConversationGroup
        let title: String
        let contents: Contents
        var allowsPagination = true
        var key: ConversationGroupKey { group.key }
        var conversations: [Conversation] {
            switch contents {
            case .device(let conversations): conversations
            case .project(let rows, _), .status(let rows, _): rows.map(\.conversation)
            }
        }
        var statusRows: [Row]? {
            if case .status(let rows, _) = contents { return rows }
            return nil
        }
        var projectRows: [Row]? {
            if case .project(let rows, _) = contents { return rows }
            return nil
        }
        var contentRows: [Row]? { statusRows ?? projectRows }
        var pages: [PageSource] {
            if case .project(_, let sources) = contents { return sources }
            if case .status(_, let sources) = contents { return sources }
            return hasMore ? [PageSource(device: device, group: group)] : []
        }

        var id: String {
            if case .status = contents { return "status-list‖" + key.stableID }
            if case .project = contents { return "project-list‖" + key.stableID }
            return device.id + "‖" + key.stableID
        }
        func displayTitle(multipleDevices: Bool) -> String {
            if contentRows != nil { return title }
            if device.peerID == nil, case .project = key { return title }
            return multipleDevices ? "\(device.name) — \(title)" : title
        }
        var hasMore: Bool { allowsPagination && group.loaded < group.total }
        static func == (lhs: Self, rhs: Self) -> Bool { lhs.id == rhs.id }
    }

    func groupTitle(_ group: ConversationGroup, store: DeviceStore) -> String {
        if let name = group.name { return name }
        switch group.key {
        case .all: return L10n.text("会话")
        case .pinned: return L10n.text("置顶")
        case .runtime(let id): return store.runtimeInstances.first { $0.id == id }?.name ?? L10n.text("代理")
        case .project(let id?): return store.directory.projectNames[id]
        case .project(nil): return L10n.text("未归属")
        case .status(let status): return status.title
        }
    }

    func mergedProjectSections(_ sources: [Section], browser: ConversationBrowser) -> [Section] {
        func libraryID(_ section: Section) -> String? {
            guard case .project(let id?) = section.key,
                  section.device.store.directory.projectNames.contains(id) else { return nil }
            return id
        }
        var grouped: [String: [Section]] = [:]
        for section in sources {
            guard let id = libraryID(section) else { continue }
            grouped[id, default: []].append(section)
        }
        guard grouped.values.contains(where: { $0.count > 1 }) else { return sources }
        var emitted = Set<String>()
        var result: [Section] = []
        for section in sources {
            guard let id = libraryID(section), let matches = grouped[id] else {
                result.append(section)
                continue
            }
            guard emitted.insert(id).inserted else { continue }
            result.append(matches.count == 1 ? section : mergeProjectSection(matches, browser: browser))
        }
        return result
    }

    private func mergeProjectSection(_ sections: [Section], browser: ConversationBrowser) -> Section {
        let first = sections[0]
        var rows: [Row] = []
        var pages: [PageSource] = []
        var added = Set<AggregatedRowID>()
        for section in sections {
            let device = section.device
            if section.hasMore { pages.append(PageSource(device: device, group: section.group)) }
            for conversation in section.conversations {
                let rowSection = device.id + "‖" + section.key.stableID
                let id = AggregatedRowID(section: rowSection, conversation: conversation.id)
                guard added.insert(id).inserted else { continue }
                let activity = ConversationListActivity.read(conversation.id, on: device.store)
                let subtitle = showsMultipleDevices ? device.name : nil
                rows.append(Row(id: id, device: device, conversation: conversation, activity: activity, subtitle: subtitle))
            }
        }
        rows.sort { lhs, rhs in
            if !usesFullListSearch && !archived {
                let a = lhs.conversation.positions?.project ?? .max
                let b = rhs.conversation.positions?.project ?? .max
                if a != b { return a < b }
            }
            return createdDescending(lhs.conversation, rhs.conversation, tie: (lhs.device.id, rhs.device.id))
        }
        let unseen = pages.reduce(UInt32(0)) { $0 + ($1.group.total - $1.group.loaded) }
        let loaded = UInt32(rows.count)
        var signals: ConversationGroupSignals?
        for section in sections {
            guard let next = section.group.signals else { continue }
            if signals == nil {
                signals = next
            } else if var current = signals {
                current.waiting += next.waiting
                current.running += next.running
                current.backgroundRunning += next.backgroundRunning
                current.failed += next.failed
                current.unread += next.unread
                signals = current
            }
        }
        let group = ConversationGroup(key: first.key, name: first.group.name,
            total: loaded + unseen, loaded: loaded,
            latestActivityUnixMs: rows.compactMap { $0.conversation.createdAtUnixMs }.max(),
            collapsed: false, signals: signals)
        return Section(device: first.device, group: group, title: first.title,
                       contents: .project(rows: rows, pages: pages))
    }

    func statusSections(_ sources: [Section], browser: ConversationBrowser, primary: Device) -> [Section] {
        var rows: [ConversationGroupKey: [Row]] = [:]
        var pages: [ConversationGroupKey: [PageSource]] = [:]
        var added = Set<AggregatedRowID>()
        for section in sources {
            let device = section.device
            if section.hasMore { pages[section.key, default: []].append(PageSource(device: device, group: section.group)) }
            for conversation in section.conversations {
                let id = AggregatedRowID(section: device.id + "‖" + section.key.stableID, conversation: conversation.id)
                guard added.insert(id).inserted else { continue }
                let activity = ConversationListActivity.read(conversation.id, on: device.store)
                let context = statusContext(for: conversation, on: device)
                let subtitle = showsMultipleDevices ? "\(context) — \(device.name)" : context
                if device.store.isPreview && usesFullListSearch,
                   !conversation.title.localizedCaseInsensitiveContains(searchText),
                   !subtitle.localizedCaseInsensitiveContains(searchText) { continue }
                rows[section.key, default: []].append(Row(id: id, device: device, conversation: conversation, activity: activity, subtitle: subtitle))
            }
        }
        let keys: [ConversationGroupKey] = [.pinned] + ConversationStatusGroup.priority.map { .status(status: $0) }
        return keys.compactMap { key in
            let ordered = (rows[key] ?? []).sorted { lhs, rhs in
                if key == .pinned && !usesFullListSearch {
                    let a = lhs.conversation.positions?.pinned ?? .max
                    let b = rhs.conversation.positions?.pinned ?? .max
                    if a != b { return a < b }
                }
                return createdDescending(lhs.conversation, rhs.conversation, tie: (lhs.device.id, rhs.device.id))
            }
            let pageSources = pages[key] ?? []
            let unseen = pageSources.reduce(UInt32(0)) { $0 + ($1.group.total - $1.group.loaded) }
            let loaded = UInt32(ordered.count)
            guard loaded > 0 || unseen > 0 else { return nil }
            let group = ConversationGroup(key: key, name: nil, total: loaded + unseen, loaded: loaded,
                                          latestActivityUnixMs: ordered.compactMap { $0.conversation.createdAtUnixMs }.max(), collapsed: false)
            return Section(device: primary, group: group, title: groupTitle(group, store: primary.store),
                           contents: .status(rows: ordered, pages: pageSources))
        }
    }

    private func statusContext(for conversation: Conversation, on device: Device) -> String {
        let store = device.store
        if let id = conversation.project { return store.directory.projectNames[id] }
        return store.runtimeInstances.first { $0.id == conversation.runtimeID }?.name ?? L10n.text("代理")
    }

    func reorder(_ input: [Section]) -> [Section] {
        guard filter == .all, !groupOrder.isEmpty else { return input }
        var rank: [String: Int] = [:]
        for (index, id) in groupOrder.enumerated() { rank[id] = index }
        var ordered = input.filter { ConversationBrowser.orderable($0.key) }.enumerated().sorted { lhs, rhs in
            let l = rank[lhs.element.id] ?? groupOrder.count + lhs.offset
            let r = rank[rhs.element.id] ?? groupOrder.count + rhs.offset
            return l < r
        }.map(\.element).makeIterator()
        return input.map { ConversationBrowser.orderable($0.key) ? ordered.next()! : $0 }
    }
}
