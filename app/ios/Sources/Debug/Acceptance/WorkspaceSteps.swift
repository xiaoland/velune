#if DEBUG
import UIKit

extension Acceptance {
    static func placeTool(_ step: Step, workspace: WorkspaceViewController?) {
        guard let controller = workspace?.controller, controller.usesDocks,
              let name = step.name, let kind = ToolWindowKind(rawValue: name),
              let placement = step.placement, let place = ToolPlace(rawValue: placement),
              ToolChoice.all(for: kind).contains(where: { $0.place == place }) else {
            return log("tool: requires a regular-width iPad workspace and a valid name and placement")
        }
        controller.moveTool(kind, to: place)
        log("tool \(name) placement=\(placement)")
    }

    static func open(_ step: Step, controller: WorkspaceController?) {
        guard let controller, let title = step.text,
              let row = controller.lists.allRows.first(where: { $0.listed.conversation.title.displayText().contains(title) }) else { return log("open: no match \(step.text ?? "")") }
        let placement: OpenPlacement = switch step.placement {
        case "tab": .newTab
        case "right": .split(.horizontal)
        case "down": .split(.vertical)
        default: .current
        }
        controller.open(row, placement)
        log("open \(row.listed.conversation.title.displayText()) on \(row.peer.prefix(8))")
    }

    static func groupRows(_ step: Step, controller: WorkspaceController?) {
        // Groups the shown devices' lists: none, project, runtime or status.
        guard let controller else { return log("group: no workspace") }
        let grouping: ConversationBrowserGrouping? = switch step.name {
        case "none": ConversationBrowserGrouping.none
        case "project": .project
        case "runtime": .runtime
        case "status": .status
        default: nil
        }
        guard let grouping else { return log("group: unknown \(step.name ?? "")") }
        controller.lists.update { $0.grouping = grouping }
        log("group \(step.name ?? "")")
    }

    static func manageRow(_ step: Step, controller: WorkspaceController?) {
        guard let controller, let title = step.text,
              let found = controller.lists.allRows.first(where: { $0.listed.conversation.title.displayText().contains(title) }) else { return log("manage: no match \(step.text ?? "")") }
        let browser = found.browser, row = found.listed
        switch step.name {
        case "pin": browser.organize([row], .pin)
        case "unpin": browser.organize([row], .unpin)
        case "read": browser.organize([row], .markRead)
        case "unread": browser.organize([row], .markUnread)
        case "rename": browser.rename(row, title: step.placement ?? title)
        case "collapse": if let group = row.group { browser.setCollapsed(group, true) }
        case "expand": if let group = row.group { browser.setCollapsed(group, false) }
        default: return log("manage: unknown \(step.name ?? "")")
        }
        log("manage \(step.name ?? "") \(row.conversation.title.displayText())")
    }

    static func tapNotice(_ step: Step, root: RootViewController?) {
        // Taps the sidebar notice whose title or detail contains `text`, as a pointer click does.
        guard let workspace = root?.acceptanceWorkspace, let text = step.text else { return log("notice: no workspace sidebar") }
        log("notice \(text) tapped=\(workspace.acceptanceSidebar.acceptanceTapNotice(containing: text))")
    }

    static func focusPane(_ step: Step, controller: WorkspaceController?, workspace: WorkspaceViewController?) {
        guard let controller else { return log("pane: no workspace") }
        let ids = workspace?.acceptancePanes.acceptancePaneIDs ?? controller.windowStore.layout.groups.map(\.id)
        guard let index = Int(step.text ?? "0"), ids.indices.contains(index) else { return log("pane: invalid pane") }
        controller.windowStore.focus(group: ids[index])
        log("pane \(index)")
    }

    static func drop(_ step: Step, controller: WorkspaceController?, workspace: WorkspaceViewController?) {
        // What a drag ends with: the tab titled `text` (else the list's
        // conversation) dropped on pane `placement` (the focused one when
        // omitted) at `name`: center, left, right, top or bottom.
        guard let controller, let title = step.text, let peer = controller.windowStore.filter else { return log("drop: no target") }
        let panes = workspace?.acceptancePanes
        let ids = panes?.acceptancePaneIDs ?? controller.windowStore.layout.groups.map(\.id)
        let focused = panes?.acceptanceFocusedID ?? controller.windowStore.focusedGroup.id
        let requested = step.placement.map { Int($0) } ?? ids.firstIndex(of: focused)
        guard let index = requested, ids.indices.contains(index) else { return log("drop: invalid pane") }
        let group = ids[index]
        let zone: PaneDropZone = switch step.name {
        case "left": .edge(.leading)
        case "right": .edge(.trailing)
        case "top": .edge(.top)
        case "bottom": .edge(.bottom)
        default: .center
        }
        let tab: UUID?
        let row: DeviceRow?
        if let workspace {
            tab = workspace.acceptancePanes.acceptanceTab(titled: title, peer: peer)
            row = workspace.acceptanceSidebar.acceptanceRow(titled: title, peer: peer)
        } else {
            tab = controller.windowStore.layout.groups.flatMap(\.tabs).first {
                $0.target.peer == peer && controller.windowStore.title(of: $0.target).contains(title)
            }?.id
            row = controller.lists.allRows.first { $0.peer == peer && $0.listed.conversation.title.displayText().contains(title) }
        }
        let split = controller.windowStore.canSplit(tab: tab, beside: group)
        let destination: PaneDropZone = split ? zone : .center
        if let tab { controller.windowStore.drop(tab: tab, on: group, zone: destination) }
        else if let row { controller.drop(row, on: group, zone: destination) }
        else { return log("drop: no match \(title)") }
        log("drop \(tab == nil ? "row" : "tab") \(title) on pane \(index) \(step.name ?? "center") canSplit=\(split) accepted=true groups=\(controller.windowStore.layout.groups.count)")
    }

    static func closeTabs(_ step: Step, controller: WorkspaceController?) {
        guard let controller, let title = step.text else { return log("close: no workspace") }
        let tabs = controller.windowStore.layout.groups.flatMap(\.tabs).filter { controller.windowStore.title(of: $0.target).contains(title) }
        for tab in tabs { controller.windowStore.close(tab: tab.id) }
        log("close \(tabs.count) tab(s) \(title)")
    }

    static func resize(_ step: Step, controller: WorkspaceController?) {
        guard let controller, let shares = step.text?.split(separator: ",").compactMap({ Double($0) }) else { return log("resize: no shares") }
        controller.windowStore.resize(at: [], fractions: shares)
        log("resize \(shares)")
    }
}
#endif
