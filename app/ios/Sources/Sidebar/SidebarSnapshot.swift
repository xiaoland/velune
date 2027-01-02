import UIKit

/// A single publication owns both the rendered tree and the targets of its gestures.
/// Retain the new targets even if no visible item needs to be reconfigured.
@MainActor
struct SidebarSnapshot {
    enum Item: Hashable { case header(String), row(SidebarRowID), notice(SidebarNotice.ID) }

    /// What a row draws, so a publication that changes nothing it shows
    /// leaves the cell alone.
    struct RowDisplay: Equatable {
        let title: String
        let subtitle: String?
        let unread: Bool
        let failed: Bool
        let pinned: Bool
        let activity: ConversationBrowserModel.Activity
        let managing: Bool
        var managementFailure: String? = nil
        let device: String?
        let fork: ForkNode?
        var isSideChat = false
    }

    struct HeaderDisplay: Equatable {
        let title: String
        let device: String?
        let collapsed: Bool
        let count: Int
        let searching: Bool
        let summary: GroupSummary
    }

    private(set) var sections: [ListSection] = []
    private(set) var rows: [SidebarRowID: ListRow] = [:]
    // Leaf IDs deliberately have no entry in rows, so a gesture on a side chat
    // cannot select, archive, drag or delete its parent.
    private var sideParents: [SidebarRowID: DeviceRow] = [:]
    private(set) var displays: [SidebarRowID: RowDisplay] = [:]
    private(set) var headers: [String: HeaderDisplay] = [:]
    private(set) var notices: [SidebarNotice.ID: SidebarNotice] = [:]
    private(set) var snapshot = NSDiffableDataSourceSnapshot<String, Item>()

    init() {}

    init(lists: DeviceLists) {
        sections = lists.listSections
        let feedback = lists.notices(hasResults: sections.contains { !$0.rows.isEmpty })
        notices = Dictionary(uniqueKeysWithValues: feedback.map { ($0.id, $0) })
        if !feedback.isEmpty {
            snapshot.appendSections(["feedback"])
            snapshot.appendItems(feedback.map { .notice($0.id) }, toSection: "feedback")
        }
        for section in sections {
            snapshot.appendSections([section.id])
            snapshot.appendItems([.header(section.id)], toSection: section.id)
            headers[section.id] = HeaderDisplay(title: section.title, device: section.deviceLabel, collapsed: section.collapsed,
                                                    count: lists.searching ? section.rows.count : Int(section.total),
                                                    searching: lists.searching, summary: section.summary)
            guard !section.collapsed else { continue }
            var items: [Item] = []
            for row in section.rows {
                rows[row.id] = row
                displays[row.id] = Self.display(row, lists: lists)
                items.append(.row(row.id))
                if let fork = row.sideFork, let side = row.row.browser.sideChats[row.id.conversation] {
                    let id = SidebarRowID(peer: row.id.peer, group: row.id.group, conversation: side.sideChatId)
                    sideParents[id] = row.row
                    displays[id] = RowDisplay(title: side.firstQuestion.isEmpty ? L10n.text("侧聊") : side.firstQuestion,
                                                  subtitle: nil, unread: side.unread, failed: false, pinned: false, activity: .init(),
                                                  managing: false, device: nil, fork: fork, isSideChat: true)
                    items.append(.row(id))
                }
            }
            if let notice = lists.pageNotice(section) {
                notices[notice.id] = notice
                items.append(.notice(notice.id))
            }
            snapshot.appendItems(items, toSection: section.id)
        }
    }

    func sideChat(_ id: SidebarRowID) -> (parent: DeviceRow, activity: SideChatActivity)? {
        guard let parent = sideParents[id],
              let activity = parent.browser.sideChats[parent.listed.conversation.id],
              activity.sideChatId == id.conversation else { return nil }
        return (parent, activity)
    }

    func changes(from previous: Self) -> NSDiffableDataSourceSnapshot<String, Item>? {
        let old = previous.snapshot
        let changed = snapshot.itemIdentifiers.filter { item in
            guard old.indexOfItem(item) != nil else { return false }
            switch item {
            case .row(let id): return displays[id] != previous.displays[id]
            case .header(let id): return headers[id] != previous.headers[id]
            case .notice(let id): return notices[id] != previous.notices[id]
            }
        }
        guard !changed.isEmpty || old.sectionIdentifiers != snapshot.sectionIdentifiers
            || snapshot.sectionIdentifiers.contains(where: { old.itemIdentifiers(inSection: $0) != snapshot.itemIdentifiers(inSection: $0) })
        else { return nil }
        var update = snapshot
        update.reconfigureItems(changed)
        return update
    }

    private static func display(_ row: ListRow, lists: DeviceLists) -> RowDisplay {
        let listed = row.row.listed
        let id = listed.conversation.id
        let browser = row.row.browser
        let activity = browser.activity(id, status: listed.status)
        return RowDisplay(title: listed.conversation.title.localizedText, subtitle: row.subtitle, unread: activity.unread, failed: listed.failed,
                          pinned: listed.pinned, activity: activity, managing: browser.isManaging(id),
                          managementFailure: browser.managementFailure(id),
                          device: row.subtitle != nil && lists.showsMultipleDevices ? nil : lists.deviceName(browser.peer),
                          fork: row.fork)
    }
}
