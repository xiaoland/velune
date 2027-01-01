#if DEBUG
import UIKit

enum SidebarAcceptance {
    static func report(_ snapshot: NSDiffableDataSourceSnapshot<String, SidebarSnapshot.Item>,
                       presentation: SidebarSnapshot, selected: Set<SidebarSnapshot.Item>,
                       searching: Bool) -> [[String: Any]] {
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
                            "subagentRunning": display.activity.subagent, "managing": display.managing]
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
}
#endif
