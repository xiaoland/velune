import AppKit
import VeluneBindings

@MainActor enum ConversationMenu {
    typealias Action = ConversationMenuAction
    typealias Target = (store: ConversationStore, value: Conversation)

    struct Item {
        let action: Action
        let title: String
        let help: String?
        let perform: () -> Void

        init(_ action: Action, _ title: String, help: String? = nil, perform: @escaping () -> Void) {
            self.action = action
            self.title = title
            self.help = help
            self.perform = perform
        }
    }

    static func populate(_ menu: NSMenu, window: ConversationWindowModel, targets: [Target],
                         tabID: UUID? = nil, preview: (() -> Void)? = nil, refresh: @escaping () -> [Target]) {
        let refreshed = { uniqueTargets(refresh()) }
        let targets = uniqueTargets(targets)
        let projectDevice = (targets.first?.store.device).flatMap { device in
            targets.allSatisfy { $0.store.device === device } ? device : nil
        }
        let resolved = operations(targets, projects: projectDevice.map(projectFacts))
        var items = management(window: window, targets: targets, resolved: resolved, refresh: refreshed)
        items += activity(window: window, targets: targets, resolved: resolved, refresh: refreshed)
        if let target = targets.only {
            items += singleItems(window: window, target: target, fromTab: tabID != nil, resolved: resolved, refresh: refreshed)
            if let item = createProjectItem(target, refresh: refreshed) { items.append(item) }
        }
        if let projectDevice {
            items += projectItems(window: window, device: projectDevice, targets: targets, resolved: resolved, refresh: refreshed)
        }
        if targets.count == 1, let preview { items.append(previewItem(perform: preview)) }
        if let tabID {
            items += EditorTabMenu.conversationItems(window: window, tabID: tabID)
        }
        render(menu, surface: tabID == nil ? .row : .tab, count: targets.count, items: items)
    }

    private static func createProjectItem(_ target: Target, refresh: @escaping () -> [Target]) -> Item? {
        func seed(_ target: Target) -> ProjectLocationSeed? {
            ProjectLocationSeed(unassigned: target.value, on: target.store.device)
        }
        guard seed(target) != nil else { return nil }
        return Item(.createProject, L10n.text("用此文件夹创建项目…")) {
            guard let current = refresh().only, sameTargets([target], [current]), let location = seed(current) else { return }
            AuxiliaryWindows.shared.createProject(seed: location, preferred: current.store.device)
        }
    }

    static func previewItem(perform: @escaping () -> Void) -> Item {
        Item(.openSheet, L10n.text("在弹窗中打开"), perform: perform)
    }

    static func render(_ menu: NSMenu, surface: ConversationMenuSurface, count: Int, items: [Item]) {
        let indexed = Dictionary(items.map { ($0.action, $0) }, uniquingKeysWith: { _, last in last })
        let sections = conversationMenuSections(surface: surface, selectionCount: UInt32(count), available: Array(indexed.keys))
        for section in sections {
            if section.dividerBefore { menu.divider() }
            func fill(_ destination: NSMenu) {
                for action in section.actions {
                    guard let item = indexed[action] else { continue }
                    let command = destination.command(item.title, enabled: item.help == nil, help: item.help, item.perform)
                    if action == .openSheet { command.badge = NSMenuItemBadge(string: "␣") }
                }
            }
            if let key = section.submenuTitle { menu.group(L10n.text(key), fill) } else { fill(menu) }
        }
    }

    struct Operation {
        let action: Action
        let blocked: ConversationMenuBlock?
        let targets: [Target]
    }

    static func operations(_ targets: [Target], projects: ConversationMenuProjects? = nil) -> [Operation] {
        conversationMenuOperations(targets: targets.map { store, value in
            let device = store.device
            return ConversationMenuTarget(
                manageable: store.canManageConversations && (store.isPreview || device.transport != nil)
                    && !device.authenticationRunning
                    && !device.directory.management.contains { $0.conversations.contains(value.id) },
                canRename: store.canRenameConversation(value),
                cohub: device.runtimeInstances.first { $0.id == value.runtimeID }?.typeId == .cohub,
                deletable: value.canDelete, activity: device.observedActivity(value.id),
                companionAvailable: !device.isShuttingDown && !store.isSideChat,
                sideChatSupported: device.supportsSideChat(agentID: value.runtimeID),
                sideChatOpen: device.sideChats[value.id] != nil,
                nested: value.parentConversationID != nil,
                project: value.project, projectMoved: value.moved,
                nativeId: !store.isSideChat && !value.resolvedNativeID.isEmpty,
                xurl: !store.isSideChat && value.agentsURI != nil, directory: value.cwd != nil,
                archived: value.archived, pinned: value.pinned, status: value.status
            )
        }, projects: projects).map { operation in
            Operation(action: operation.action, blocked: operation.blocked,
                      targets: operation.targets.map { targets[Int($0)] })
        }
    }

    static func enabled(_ action: Action, targets: [Target]) -> Operation? {
        operations(targets).first { $0.action == action && $0.blocked == nil }
    }

    static func stillApplies(_ operation: Operation, to original: [Target], current: [Target],
                             projects: ConversationMenuProjects? = nil) -> Bool {
        guard sameTargets(original, current),
              let accepted = operations(current, projects: projects).first(where: {
                  $0.action == operation.action && $0.blocked == nil
              }) else { return false }
        return sameTargets(operation.targets, accepted.targets)
    }

    static func help(_ blocked: ConversationMenuBlock?) -> String? {
        switch blocked {
        case nil: nil
        case .managementUnavailable: L10n.text("会话当前无法整理")
        case .renameUnavailable: L10n.text("原生会话标题当前无法修改")
        case .archiveUnavailable: L10n.text("请先处理待答事项或等待运行结束")
        case .nativeIdUnavailable: L10n.text("尚无独立的原生会话 ID")
        case .xurlUnavailable: L10n.text("此代理的会话不支持 xURL 链接")
        case .deleteUnavailable: L10n.text("所选会话正在运行，或原生代理不支持删除")
        case .stopUnavailable: L10n.text("当前没有可停止的回合")
        case .stopElsewhere: L10n.text("会话正在其他位置运行，这里不能停止")
        }
    }

    static func title(_ action: Action, multiple: Bool = false) -> String {
        switch action {
        case .pin: L10n.text("置顶")
        case .unpin: L10n.text("取消置顶")
        case .markRead: L10n.text("标为已读")
        case .markUnread: L10n.text("标为未读")
        case .archive: L10n.text("归档")
        case .unarchive: L10n.text("取消归档")
        case .rename: L10n.text("重命名…")
        case .delete: multiple ? L10n.text("删除所选会话…") : L10n.text("删除…")
        default: preconditionFailure("Missing conversation management title")
        }
    }

    static func perform(_ operation: Operation, in window: ConversationWindowModel) {
        guard operation.blocked == nil else { return }
        let selected = operation.targets
        switch operation.action {
        case .rename:
            if let target = selected.only {
                window.renameTarget = .init(conversation: target.value, device: target.store.device)
            }
        case .delete:
            window.deleteTargets = selected.map { .init(conversation: $0.value, device: $0.store.device) }
        case .pin: organize(selected, .pin)
        case .unpin: organize(selected, .unpin)
        case .markRead: organize(selected, .markRead)
        case .markUnread: organize(selected, .markUnread)
        case .archive: organize(selected, .archive)
        case .unarchive: organize(selected, .unarchive)
        default: break
        }
    }

    private static func management(window: ConversationWindowModel, targets: [Target], resolved: [Operation],
                                   refresh: @escaping () -> [Target]) -> [Item] {
        resolved.compactMap { operation in
            switch operation.action {
            case .rename, .delete, .pin, .unpin, .markRead, .markUnread, .archive, .unarchive:
                return Item(operation.action, title(operation.action, multiple: targets.count > 1), help: help(operation.blocked)) {
                    guard stillApplies(operation, to: targets, current: refresh()) else { return }
                    perform(operation, in: window)
                }
            default: return nil
            }
        }
    }

    static func uniqueTargets(_ targets: [Target]) -> [Target] {
        struct Identity: Hashable {
            let device: ObjectIdentifier
            let runtime: String
            let id: String
        }
        var seen = Set<Identity>()
        return targets.filter { store, value in
            seen.insert(Identity(device: ObjectIdentifier(store.device), runtime: value.runtimeID, id: value.id)).inserted
        }
    }

    static func sameTargets(_ original: [Target], _ current: [Target]) -> Bool {
        original.count == current.count && zip(original, current).allSatisfy { first, second in
            first.store.device === second.store.device && first.value.id == second.value.id
                && first.value.runtimeID == second.value.runtimeID
        }
    }

    static func organize(_ targets: [Target], _ change: ConversationOrganizationChange) {
        for batch in Dictionary(grouping: targets, by: { ObjectIdentifier($0.store.device) }).values {
            batch.first?.store.organize(batch.map(\.value), change)
        }
    }
}

extension Collection {
    var only: Element? { count == 1 ? first : nil }
}
