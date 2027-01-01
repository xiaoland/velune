import UIKit
import Combine

/// A selection keeps the peer alongside each conversation, including when the
/// same conversation appears in both its regular group and the pinned group.
@MainActor
struct SidebarSelection {
    let rows: [DeviceRow]

    init(_ rows: [DeviceRow]) {
        var seen = Set<ConversationTarget>()
        self.rows = rows.filter { seen.insert($0.target).inserted }
    }

    var latest: Self? {
        let current = rows.compactMap { row in
            row.browser.listed(row.listed.conversation.id).flatMap { listed in
                let current = DeviceRow(browser: row.browser, listed: listed)
                return current.target == row.target ? current : nil
            }
        }
        return current.count == rows.count ? Self(current) : nil
    }
    func refreshed() async -> Self? {
        if let latest { return latest }
        var current: [DeviceRow] = []
        for row in rows {
            guard let listed = await row.browser.menuRow(for: row.target) else { return nil }
            current.append(DeviceRow(browser: row.browser, listed: listed))
        }
        return Self(current)
    }

    var single: DeviceRow? { rows.count == 1 ? rows.first : nil }
    var batches: [[DeviceRow]] {
        Dictionary(grouping: rows, by: \.peer).sorted { $0.key < $1.key }.map(\.value)
    }
    struct Operation {
        let action: ConversationMenuAction
        let blocked: ConversationMenuBlock?
        let rows: [DeviceRow]
    }

    var operations: [Operation] {
        let projectBrowser = batches.count == 1 ? rows.first?.browser : nil
        return conversationMenuOperations(targets: rows.map { row in
            let browser = row.browser
            let listed = row.listed
            let value = listed.conversation
            let available = browser.isAvailable()
            return ConversationMenuTarget(
                manageable: !browser.isPreview && available && !browser.isManaging(value.id),
                canRename: value.canRename, cohub: browser.runtimes.first { $0.id == value.runtimeId }?.typeId == .cohub,
                deletable: value.canDelete,
                activity: available ? browser.active.first { $0.conversationId == value.id } : nil,
                companionAvailable: available,
                sideChatSupported: false, sideChatOpen: browser.sideChats[value.id] != nil,
                nested: value.parentConversationId != nil, project: listed.project,
                projectMoved: listed.moved,
                nativeId: !listed.nativeId.isEmpty, xurl: listed.agentsUri != nil, directory: value.cwd != nil,
                archived: listed.archived, pinned: listed.pinned, status: listed.status)
        }, projects: projectBrowser.map {
            ConversationMenuProjects(paths: $0.projects.map(\.path), folderPicker: false)
        }).map {
            Operation(action: $0.action, blocked: $0.blocked, rows: $0.targets.map { rows[Int($0)] })
        }
    }

    func operation(_ action: ConversationMenuAction) -> Operation? {
        operations.first { $0.action == action && $0.blocked == nil }
    }

    func stillApplies(_ original: Operation, using current: Self) -> Bool {
        current.rows.map(\.target) == rows.map(\.target) &&
            current.operation(original.action)?.rows.map(\.target) == original.rows.map(\.target)
    }

    var canRename: Bool { operation(.rename) != nil }
    var canDelete: Bool { operation(.delete) != nil }

    func available(_ action: SidebarOrganization) -> Bool { operation(action.command) != nil }

    var organization: [SidebarOrganization] { SidebarOrganization.allCases.filter(available) }

    @discardableResult
    func perform(_ action: SidebarOrganization) -> Bool {
        guard let operation = operation(action.command), let current = latest else { return false }
        return perform(action, observed: operation, using: current)
    }

    @discardableResult
    func perform(_ action: SidebarOrganization, observed: Operation, using current: Self) -> Bool {
        guard stillApplies(observed, using: current) else { return false }
        for batch in SidebarSelection(observed.rows).batches { batch[0].browser.organize(batch.map(\.listed), action.change) }
        return true
    }

    func rename() {
        if let observed = operation(.rename), let current = latest, stillApplies(observed, using: current), let row = single {
            row.browser.renaming = row.listed
        }
    }
}

private extension ConversationMenuGroup {
    /// Every row in the menu carries a symbol, so submenu titles line up with commands.
    var symbol: String {
        switch self {
        case .activity: "play.circle"
        case .archive: "archivebox"
        case .placement: "rectangle.split.2x1"
        case .organization: "folder"
        case .companion: "bubble.left.and.bubble.right"
        case .sharing: "square.and.arrow.up"
        case .details: "info.circle"
        case .tools: "wrench.and.screwdriver"
        case .close: "xmark"
        case .destructive: "trash"
        }
    }
}

enum SidebarOrganization: CaseIterable {
    case markRead, markUnread, pin, unpin, archive, unarchive

    var command: ConversationMenuAction {
        switch self {
        case .markRead: .markRead
        case .markUnread: .markUnread
        case .pin: .pin
        case .unpin: .unpin
        case .archive: .archive
        case .unarchive: .unarchive
        }
    }

    var title: String {
        switch self {
        case .markRead: L10n.text("标为已读")
        case .markUnread: L10n.text("标为未读")
        case .pin: L10n.text("置顶")
        case .unpin: L10n.text("取消置顶")
        case .archive: L10n.text("归档")
        case .unarchive: L10n.text("取消归档")
        }
    }
    var symbol: String {
        switch self {
        case .markRead: "envelope.open"
        case .markUnread: "envelope.badge"
        case .pin: "pin"
        case .unpin: "pin.slash"
        case .archive: "archivebox"
        case .unarchive: "tray.and.arrow.up"
        }
    }
    var change: ConversationOrganizationChange {
        switch self {
        case .markRead: .markRead
        case .markUnread: .markUnread
        case .pin: .pin
        case .unpin: .unpin
        case .archive: .archive
        case .unarchive: .unarchive
        }
    }
}

private func conversationMenuBlockReason(_ blocked: ConversationMenuBlock) -> String {
    switch blocked {
    case .archiveUnavailable: L10n.text("请先处理待答事项或等待运行结束")
    case .stopUnavailable: L10n.text("当前没有可停止的回合")
    case .stopElsewhere: L10n.text("会话正在其他位置运行，这里不能停止")
    default: L10n.text("会话当前无法整理")
    }
}

@MainActor
enum ConversationMenu {
    typealias Items = [ConversationMenuAction: UIMenuElement]

    static func make(_ selection: SidebarSelection, actions: SidebarActions, surface: ConversationMenuSurface,
                     additional: Items = [:], companion: (Set<ConversationMenuAction>) -> Items,
                     host: UIViewController?, deviceName: @escaping (String) -> String, delete: @escaping () -> Void) -> UIMenu {
        let resolved = selection.operations
        let enabled = resolved.filter { $0.blocked == nil }
        var items = additional.merging(companion(Set(enabled.map(\.action)))) { _, item in item }
        let stops: [(DeviceRow, ConversationActivityFact)] = enabled.first { $0.action == .stop }?.rows.compactMap { row in
            guard let observed = row.browser.stoppableActivity(row.listed.conversation.id) else { return nil }
            return (row, observed)
        } ?? []
        let count = UInt32(selection.rows.count)
        if let operation = resolved.first(where: { $0.action == .stop }), let blocked = operation.blocked {
            let confirmation = conversationMenuConfirmation(action: .stop, selectionCount: count) != nil
            items[.stop] = UIAction(title: confirmation ? L10n.text("停止所选会话…") : L10n.text("停止"),
                                    subtitle: conversationMenuBlockReason(blocked), image: UIImage(systemName: "stop.circle"), attributes: .disabled) { _ in }
        } else if !stops.isEmpty {
            let confirmation = conversationMenuConfirmation(action: .stop, selectionCount: count) != nil
            items[.stop] = UIAction(title: confirmation ? L10n.text("停止所选会话…") : L10n.text("停止"), image: UIImage(systemName: "stop.circle")) { _ in
                let stop = { for (row, observed) in stops { row.browser.stop(row.listed, observed: observed) } }
                if confirmation {
                    let detail = stops.map { row, _ in
                        L10n.text("{0}（{1}）", row.target.title, deviceName(row.peer))
                    }.joined(separator: "\n")
                    presentConfirmation(from: host, title: L10n.text("停止所选会话？"), message: detail,
                                        action: L10n.text("停止"), perform: stop)
                } else { stop() }
            }
        }
        if let observed = enabled.first(where: { $0.action == .rename }), let row = observed.rows.first {
            items[.rename] = UIAction(title: L10n.text("重命名…"), image: UIImage(systemName: "pencil")) { _ in
                Task {
                    if let current = await selection.refreshed(), selection.stillApplies(observed, using: current) {
                        row.browser.renaming = row.listed
                    }
                }
            }
        }
        for operation in resolved {
            guard let action = SidebarOrganization.allCases.first(where: { $0.command == operation.action }) else { continue }
            let symbol = UIImage(systemName: action.symbol)
            if let blocked = operation.blocked {
                guard conversationMenuShowsBlocked(action: operation.action),
                      operation.rows.contains(where: { !$0.browser.isPreview }) else { continue }
                items[action.command] = UIAction(title: action.title, subtitle: conversationMenuBlockReason(blocked), image: symbol, attributes: .disabled) { _ in }
            } else {
                items[action.command] = UIAction(title: action.title, image: symbol) { _ in
                    Task {
                        if let current = await selection.refreshed() {
                            selection.perform(action, observed: operation, using: current)
                        }
                    }
                }
            }
        }
        if selection.batches.count == 1, let browser = selection.rows.first?.browser {
            items.merge(projectItems(selection, enabled: enabled, browser: browser, host: host)) { _, new in new }
        }
        if let row = selection.single {
            if surface == .row {
                func open(_ mode: OpenPlacement) { if selection.latest != nil { actions.open(row, mode) } }
                items[.openNewTab] = UIAction(title: L10n.text("新标签页"), image: UIImage(systemName: "plus.square.on.square")) { _ in open(.newTab) }
                items[.openRight] = UIAction(title: L10n.text("右侧拆分"), image: UIImage(systemName: "rectangle.split.2x1")) { _ in open(.split(.horizontal)) }
                items[.openBelow] = UIAction(title: L10n.text("下方拆分"), image: UIImage(systemName: "rectangle.split.1x2")) { _ in open(.split(.vertical)) }
                if let newWindow = actions.openInNewWindow {
                    items[.openNewWindow] = UIAction(title: L10n.text("在新窗口中打开"), image: UIImage(systemName: "macwindow.badge.plus")) { _ in
                        if selection.latest != nil { newWindow(row) }
                    }
                }
            }
            let listed = row.listed
            let copies: [(ConversationMenuAction, String, String?)] = [
                (.copyNativeId, L10n.text("会话 ID"), listed.nativeId),
                (.copyXurl, "xURL", listed.agentsUri),
                (.copyDirectory, L10n.text("工作目录"), listed.conversation.cwd),
                (.copyTitle, L10n.text("拷贝标题"), row.target.title),
            ]
            for (command, title, text) in copies where command == .copyTitle || enabled.contains(where: { $0.action == command }) {
                items[command] = UIAction(title: title, image: UIImage(systemName: "doc.on.doc")) { _ in
                    Task {
                        guard await selection.refreshed() != nil else { return }
                        UIPasteboard.general.string = text
                    }
                }
            }
        }
        if enabled.contains(where: { $0.action == .delete }) {
            let title = count == 1 ? L10n.text("删除…") : L10n.text("删除所选会话…")
            items[.delete] = UIAction(title: title, image: UIImage(systemName: "trash"), attributes: .destructive) { _ in delete() }
        }
        if selection.single != nil, let host {
            items[.info] = UIAction(title: L10n.text("会话信息"), image: UIImage(systemName: "info.circle")) { [weak host] _ in
                Task {
                    guard let host, let row = await selection.refreshed()?.single else { return }
                    SessionInfoNavigation.present(SessionInfoModel.make(for: row),
                                                  title: L10n.text("会话信息"), from: host)
                }
            }
        }
        return render(surface, count: count, items: items)
    }

    static func render(_ surface: ConversationMenuSurface, count: UInt32, items: Items) -> UIMenu {
        var groups: [[UIMenuElement]] = []
        for section in conversationMenuSections(surface: surface, selectionCount: count, available: Array(items.keys)) {
            if groups.isEmpty || section.dividerBefore { groups.append([]) }
            let children = section.actions.compactMap { items[$0] }
            if let title = section.submenuTitle {
                groups[groups.count - 1].append(UIMenu(title: L10n.text(title), image: UIImage(systemName: section.group.symbol), children: children))
            } else {
                groups[groups.count - 1].append(contentsOf: children)
            }
        }
        return UIMenu(children: groups.map { UIMenu(options: .displayInline, children: $0) })
    }

    static func presentConfirmation(from host: UIViewController?, title: String, message: String?,
                                    action: String, perform: @escaping () -> Void) {
        guard let host, host.presentedViewController == nil else { return }
        let alert = UIAlertController(title: title, message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: action, style: .destructive) { _ in perform() })
        host.present(alert, animated: true)
    }

    private static func projectItems(_ selection: SidebarSelection, enabled: [SidebarSelection.Operation],
                                     browser: ConversationBrowserModel,
                                     host: UIViewController?) -> Items {
        func move(_ operation: SidebarSelection.Operation, to path: String?) {
            Task {
                guard let latest = await selection.refreshed(), selection.stillApplies(operation, using: latest),
                      path == nil || browser.projects.contains(where: { $0.path == path }) else { return }
                browser.organize(operation.rows.map(\.listed), .moveToProject(path: path))
            }
        }
        var items: Items = [:]
        if let operation = enabled.first(where: { $0.action == .moveToProject }) {
            let paths = conversationMenuProjectDestinations(current: operation.rows.map { $0.listed.project },
                                                            paths: browser.projects.map(\.path))
            let names = paths.map { browser.projectName($0) }
            let counts = Dictionary(grouping: names, by: { $0 }).mapValues(\.count)
            items[.moveToProject] = UIAction(title: L10n.text("移到项目"), image: UIImage(systemName: "folder")) { _ in
                guard let host, host.presentedViewController == nil else { return }
                let alert = UIAlertController(title: L10n.text("移到项目"), message: nil, preferredStyle: .alert)
                alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
                for (path, name) in zip(paths, names) {
                    let folder = browser.projects.first { $0.path == path }?.primaryFolder ?? ""
                    let title = counts[name] == 1 || folder.isEmpty ? name : L10n.text("{0}（{1}）", name, folder)
                    alert.addAction(UIAlertAction(title: title, style: .default) { _ in move(operation, to: path) })
                }
                host.present(alert, animated: true)
            }
        }
        if let operation = enabled.first(where: { $0.action == .resetProject }) {
            items[.resetProject] = UIAction(title: L10n.text("移回自动归属的项目"), image: UIImage(systemName: "arrow.uturn.backward")) { _ in move(operation, to: nil) }
        }
        return items
    }

}

/// Rename and delete confirmations belong to the window, so closing a menu
/// cannot lose them.
@MainActor
final class ManagementDialogs {
    private weak var host: UIViewController?
    private let deleted: ([ListedConversation], String) -> Void
    private var watches: [String: [AnyCancellable]] = [:]

    init(host: UIViewController, deleted: @escaping ([ListedConversation], String) -> Void) {
        self.host = host
        self.deleted = deleted
    }

    func follow(_ browsers: [ConversationBrowserModel]) {
        watches = watches.filter { peer, _ in browsers.contains { $0.peer == peer } }
        for browser in browsers where watches[browser.peer] == nil {
            watches[browser.peer] = [
                browser.$renaming.sink { [weak self, weak browser] row in
                    guard let row, let browser else { return }
                    DispatchQueue.main.async { self?.rename(row, in: browser) }
                },
                browser.$deleting.sink { [weak self, weak browser] rows in
                    guard !rows.isEmpty, let browser else { return }
                    DispatchQueue.main.async { self?.confirmDelete(rows, in: browser) }
                },
            ]
        }
    }

    private func present(_ alert: UIAlertController) {
        var top = host
        while let next = top?.presentedViewController { top = next }
        top?.present(alert, animated: true)
    }

    private func rename(_ row: ListedConversation, in browser: ConversationBrowserModel) {
        let alert = UIAlertController(title: L10n.text("重命名会话"), message: nil, preferredStyle: .alert)
        alert.addTextField { $0.text = row.conversation.title.localizedText; $0.placeholder = L10n.text("会话名称"); $0.clearButtonMode = .whileEditing }
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel) { _ in browser.renaming = nil })
        alert.addAction(UIAlertAction(title: L10n.text("重命名"), style: .default) { _ in
            let title = alert.textFields?.first?.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            browser.renaming = nil
            guard !title.isEmpty else { return }
            let target = ConversationTarget(row, peer: browser.peer)
            Task {
                guard let current = await browser.menuRow(for: target),
                      SidebarSelection([DeviceRow(browser: browser, listed: current)]).canRename else { return }
                browser.rename(current, title: title)
            }
        })
        present(alert)
    }

    private func confirmDelete(_ rows: [ListedConversation], in browser: ConversationBrowserModel) {
        guard let host else { return }
        let selection = SidebarSelection(rows.map { DeviceRow(browser: browser, listed: $0) })
        Self.confirmDelete(selection, from: host, deviceName: { _ in browser.context() }, deleted: deleted) {
            browser.deleting = []
        }
    }

    static func confirmDelete(_ selection: SidebarSelection, from host: UIViewController,
                              deviceName: @escaping (String) -> String, deleted: @escaping ([ListedConversation], String) -> Void,
                              finished: @escaping () -> Void = {}) {
        guard let observed = selection.operation(.delete) else { finished(); return }
        let count = selection.rows.count
        let title = count == 1 ? L10n.text("删除会话？") : L10n.text("删除 {value} 个会话？", count)
        let names = selection.rows.map { L10n.text("{0}（{1}）", $0.target.title, deviceName($0.peer)) }.joined(separator: "\n")
        let message = L10n.text("将永久删除所选 {value} 个会话，以及它们在各代理中的关联会话数据。此操作无法撤销。", count)
        let alert = UIAlertController(title: title, message: names + "\n\n" + message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel) { _ in finished() })
        alert.addAction(UIAlertAction(title: L10n.text("删除"), style: .destructive) { _ in
            Task {
                defer { finished() }
                guard let latest = await selection.refreshed(), selection.stillApplies(observed, using: latest) else { return }
                for batch in SidebarSelection(observed.rows).batches {
                    let browser = batch[0].browser
                    let rows = batch.map(\.listed)
                    // An open tab would keep reading a conversation that is going away. The list row carries a failure.
                    deleted(rows, browser.peer)
                    browser.delete(rows)
                }
            }
        })
        var top = host
        while let next = top.presentedViewController, !next.isBeingDismissed { top = next }
        top.present(alert, animated: true)
    }
}

/// Grouping, sorting, filters and archived conversations. The menu is built
/// each time it opens, from the preferences then, and not touched while open.
@MainActor
enum SidebarOptionsMenu {
    static func make(controller: WorkspaceController) -> UIMenu {
        UIMenu(children: [UIDeferredMenuElement.uncached { [weak controller] completion in
            guard let controller else { return completion([]) }
            var options = filterItems(controller: controller)
            if controller.usesDocks {
                options.append(controller.positionMenu(for: .list, symbol: "rectangle.3.group"))
                options.append(UIAction(title: L10n.text("隐藏会话列表"), image: UIImage(systemName: "xmark")) { [weak controller] _ in
                    controller?.perform(.showList)
                })
            }
            completion(options)
        }])
    }

    static func filterItems(controller: WorkspaceController) -> [UIMenuElement] {
        let device = UIDevice.current.userInterfaceIdiom == .pad ? deviceMenu(controller: controller) : nil
        var options = items(lists: controller.lists, device: device)
        if controller.canPerform(.selectSidebarRows) {
            options.insert(UIAction(title: WorkspaceCommand.selectSidebarRows.title, image: UIImage(systemName: "checkmark.circle")) { [weak controller] _ in
                controller?.perform(.selectSidebarRows)
            }, at: 0)
        }
        return options
    }

    static func state(_ values: [Bool]) -> UIMenuElement.State {
        guard values.contains(true) else { return .off }
        return values.contains(false) ? .mixed : .on
    }

    static func picker<Value: Equatable>(_ title: String, symbol: String? = nil, current: [Value], _ choices: [(String, Value)],
                                         inline: Bool = false, set: @escaping (Value) -> Void) -> UIMenu {
        let selected = choices.filter { current.contains($0.1) }
        let summary = selected.count > 1 ? L10n.text("各设备不同") : selected.first?.0
        return UIMenu(title: title, subtitle: inline ? nil : summary, image: symbol.flatMap { UIImage(systemName: $0) }, options: inline ? .displayInline : [], children: choices.map { name, value in
            UIAction(title: name, state: state(current.map { $0 == value })) { _ in set(value) }
        })
    }

    private static func items(lists: DeviceLists, device: UIMenu?) -> [UIMenuElement] {
        var result: [UIMenuElement] = []
        let preferences = lists.presentationPreference.map { [$0] } ?? []
        // Switching devices must still be possible when the current host is offline.
        var filters: [UIMenuElement] = device.map { [$0] } ?? []
        if !preferences.isEmpty { filters += filterItems(lists) }
        if !filters.isEmpty { result.append(UIMenu(options: .displayInline, children: filters)) }
        if !preferences.isEmpty {
            var ordering: [UIMenuElement] = [
                picker(L10n.text("分组"), current: preferences.map(\.grouping), [(L10n.text("不分组"), .none), (L10n.text("按项目"), .project), (L10n.text("按代理"), .runtime), (L10n.text("状态"), .status)], inline: true) { value in
                    lists.update { $0.grouping = value }
                },
            ]
            if preferences.contains(where: { $0.grouping == .runtime || $0.grouping == .project }) {
                ordering.append(picker(L10n.text("组排序"), current: preferences.map(\.groupSort), [(L10n.text("创建时间"), .activity), (L10n.text("手动"), .manual)], inline: true) { value in
                    lists.update { $0.groupSort = value }
                })
            }
            result.append(UIMenu(title: L10n.text("列表显示"), image: UIImage(systemName: "arrow.up.arrow.down"), children: ordering))
        }
        let archived = state(lists.visible.map(\.showsArchived))
        result.append(UIMenu(options: .displayInline, children: [
            UIAction(title: L10n.text("显示已归档会话"), image: UIImage(systemName: "archivebox"), state: archived) { _ in lists.setShowsArchived(archived != .on) },
            UIAction(title: L10n.text("刷新"), image: UIImage(systemName: "arrow.clockwise")) { _ in Task { await lists.refresh() } },
        ]))
        return result
    }
}
