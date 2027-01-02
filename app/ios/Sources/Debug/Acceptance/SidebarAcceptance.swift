#if DEBUG
import UIKit

@MainActor
enum SidebarAcceptance {
    static func report(_ snapshot: NSDiffableDataSourceSnapshot<String, SidebarSnapshot.Item>,
                       presentation: SidebarSnapshot, selected: Set<SidebarSnapshot.Item>,
                       searching: Bool) -> [[String: Any]] {
        checkActivityUnreadMarks()
        return snapshot.sectionIdentifiers.map { section in
            let items: [[String: Any]] = snapshot.itemIdentifiers(inSection: section).compactMap { item in
                switch item {
                case .header: return nil
                case .notice(let id):
                    guard let notice = presentation.notices[id] else { return nil }
                    let kind: String
                    if case .page = id, !searching { kind = "more" } else { kind = "notice" }
                    return ["kind": kind, "title": notice.title, "detail": notice.detail ?? "",
                            "loading": notice.loading, "enabled": notice.action != nil]
                case .row(let id):
                    guard let display = presentation.displays[id] else { return nil }
                    return ["kind": "row", "id": id.conversation, "peer": id.peer,
                            "title": display.title, "subtitle": display.subtitle ?? "", "selected": selected.contains(item),
                            "pinned": display.pinned, "unread": display.unread, "failed": display.failed, "sideChat": display.isSideChat,
                            "running": display.activity.running, "waiting": display.activity.waiting, "depth": display.fork?.depth ?? 0,
                            "subagentRunning": display.activity.subagent, "runIndicator": String(describing: display.activity.indicator),
                            "managing": display.managing]
                }
            }
            let header = presentation.headers[section]
            let summary = header?.summary ?? GroupSummary()
            let counts = Dictionary(uniqueKeysWithValues: summary.present.map { (String(describing: $0), summary.counts[$0, default: 0]) })
            return ["id": section, "title": header?.title ?? "", "rows": items, "device": header?.device ?? "",
                    "collapsed": header?.collapsed ?? false, "count": header?.count ?? 0,
                    "signals": counts, "signalScope": summary.scope ?? ""]
        }
    }

    private static func checkActivityUnreadMarks() {
        var fact = ConversationActivityFact(contextRuntimeId: "runtime", conversationId: "conversation",
            runState: .idle, parentConversationId: nil, needsAttention: false, attentionCount: 0,
            nativeOnlyAttentionCount: 0, running: true, ownRunning: false, backgroundRunning: true,
            blocksIdleSubmission: false, stopTarget: nil, canStopBackground: true, resumable: false,
            backgroundTasksRunning: true)
        let cell = SidebarRowCell(frame: CGRect(x: 0, y: 0, width: 280, height: 44))
        func marks(_ status: ConversationActivityStatus, failed: Bool, selected: Bool) -> UIView {
            let projection = conversationListIndicator(activity: fact, status: status)
            let display = SidebarSnapshot.RowDisplay(
                title: "Activity", subtitle: nil, unread: projection.unread, failed: failed,
                pinned: true, activity: .init(running: fact.running, indicator: projection.activity, unread: projection.unread),
                managing: false, device: nil, fork: nil)
            cell.isSelected = selected
            let view = SidebarCells.rowMarks(display, group: .all)
            cell.accessories = [cell.leadingMark(view, fork: nil)]
            assert(view.frame.width == 18)
            return view
        }
        for waiting in [false, true] {
            fact.needsAttention = waiting
            fact.attentionCount = waiting ? 1 : 0
            let projection = conversationListIndicator(activity: fact, status: .unread)
            assert(projection.activity == (waiting ? .waiting : .backgroundTasks) && projection.unread)
            for selected in [false, true] {
                let view = marks(.unread, failed: selected, selected: selected)
                let activity = view.subviews.first { $0.accessibilityIdentifier == "conversation-list-activity" } as? UIImageView
                let badge = view.subviews.first { $0.accessibilityIdentifier == "conversation-list-unread" }
                assert(activity?.image != nil && activity?.center == CGPoint(x: 9, y: 11))
                assert(badge?.frame == CGRect(x: 10, y: 1, width: 8, height: 8))
                if let badge, let dot = badge.subviews.first {
                    assert(dot.frame == badge.bounds.insetBy(dx: 1, dy: 1))
                    for style in [UIUserInterfaceStyle.light, .dark] {
                        let traits = UITraitCollection(userInterfaceStyle: style)
                        assert(badge.backgroundColor?.resolvedColor(with: traits) == UIColor.systemBackground.resolvedColor(with: traits))
                        assert(dot.backgroundColor?.resolvedColor(with: traits) == (selected ? UIColor.systemRed : UIColor.tintColor).resolvedColor(with: traits))
                    }
                } else { assertionFailure("Unread badge needs a visible ring and dot") }
                let read = marks(.read, failed: false, selected: selected)
                assert(read.subviews.count == 1 && read.subviews.first?.accessibilityIdentifier == "conversation-list-activity")
            }
        }
        fact.needsAttention = false
        fact.backgroundRunning = false
        fact.running = false
        let unreadOnly = marks(.unread, failed: true, selected: false)
        assert(unreadOnly.subviews.count == 1 && (unreadOnly.subviews.first as? UIImageView)?.tintColor == .systemRed)
        let pinnedOnly = marks(.read, failed: false, selected: false)
        assert(pinnedOnly.subviews.count == 1 && pinnedOnly.subviews.first?.accessibilityIdentifier == nil)
        let group = ConversationGroupSignals(waiting: 0, running: 0, failed: 0, unread: 1, backgroundRunning: 1)
        assert(conversationGroupRunIndicator(signals: group) == .background)
        let header = UICollectionViewListCell()
        let summary = GroupSummary(counts: [.unread: 1], loadedOnly: 2)
        SidebarCells.header(header, .init(title: "Group", device: nil, collapsed: true, count: 2, searching: false, summary: summary))
        assert((header.contentConfiguration as? UIListContentConfiguration)?.secondaryText == summary.scope)
        assert(GroupSummary().scope == nil && GroupSummary(loadedOnly: 0).scope == L10n.text("未加载会话，状态未知"))
    }
}
#endif
