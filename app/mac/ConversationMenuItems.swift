import AppKit
import VeluneBindings

extension ConversationMenu {
    static func activity(window: ConversationWindowModel, targets: [Target], resolved: [Operation],
                         refresh: @escaping () -> [Target]) -> [Item] {
        let stops = resolved.first { $0.action == .stop }?.targets.compactMap { target in
            target.store.device.observedStop(target.value.id).map { (target.store.device, $0) }
        } ?? []
        var items: [Item] = []
        if let operation = resolved.first(where: { $0.action == .stop }), let blocked = operation.blocked {
            let multiple = conversationMenuConfirmation(action: .stop, selectionCount: UInt32(targets.count)) != nil
            items.append(Item(.stop, multiple ? L10n.text("停止所选会话…") : L10n.text("停止"), help: help(blocked)) {})
        } else if !stops.isEmpty {
            let stop = {
                guard sameTargets(targets, refresh()) else { return }
                for batch in Dictionary(grouping: stops, by: { ObjectIdentifier($0.0) }).values {
                    batch.first?.0.stopObserved(batch.map { $0.1 })
                }
            }
            let multiple = conversationMenuConfirmation(action: .stop, selectionCount: UInt32(targets.count)) != nil
            items.append(Item(.stop, multiple ? L10n.text("停止所选会话…") : L10n.text("停止")) {
                if multiple {
                    let detail = stops.map { device, activity in
                        let title = targets.first { $0.store.device === device && $0.value.id == activity.conversationId }?.value.title
                        let name = window.aggregated.devices.first { $0.store === device }?.name ?? device.peerID ?? L10n.text("本机")
                        return L10n.text("{0}（{1}）", title ?? activity.conversationId, name)
                    }.joined(separator: "\n")
                    ToolUI.confirm(in: window.window, title: L10n.text("停止所选会话？"), detail: detail,
                                   action: L10n.text("停止"), destructive: true, perform: stop)
                } else { stop() }
            })
        }
        guard let (store, target) = targets.only, target.parentConversationID == nil else { return items }
        let device = store.device
        let address = device.address(of: target.id)
        if resolved.contains(where: { $0.action == .resume }) {
            items.append(Item(.resume, L10n.text("继续")) {
                guard sameTargets(targets, refresh()), device.resumableConversations[target.id] != nil else { return }
                window.resumeFromList(address)
            })
        }
        if resolved.contains(where: { $0.action == .stopBackground }) {
            items.append(Item(.stopBackground, L10n.text("停止全部后台工作…")) {
                ToolUI.confirm(in: window.window, title: L10n.text("停止全部后台工作？"), detail: target.title,
                               action: L10n.text("停止"), destructive: true) {
                    guard sameTargets(targets, refresh()) else { return }
                    device.stopSubAgents(of: target.id)
                }
            })
        }
        return items
    }

    static func singleItems(window: ConversationWindowModel, target: Target, fromTab: Bool, resolved: [Operation],
                            refresh: @escaping () -> [Target]) -> [Item] {
        let (store, value) = target
        let device = store.device
        let address = device.address(of: value.id)
        let latest: () -> Bool = { sameTargets([target], refresh()) }
        var items: [Item] = []
        if !fromTab {
            items += [
                Item(.openNewTab, L10n.text("在新标签页中打开")) { if latest() { window.openInNewTab(address) } },
                Item(.openRight, L10n.text("在右侧拆分打开")) { if latest() { window.split(.horizontal, opening: address) } },
                Item(.openBelow, L10n.text("在下方拆分打开")) { if latest() { window.split(.vertical, opening: address) } },
                Item(.openNewWindow, L10n.text("在新窗口中打开")) { if latest() { window.openInNewWindow(address) } }
            ]
            if let move = EditorTabMenu.windowChoice(window: window, accepts: { window.canMoveConversation(to: $0, device: device) },
                                                    move: { latest() && window.moveConversation(address, to: $0) },
                                                    title: window.tab(showing: address) == nil ? L10n.text("在已有窗口中打开…") : L10n.text("移到窗口…")) {
                items.append(Item(.openExistingWindow, move.title, perform: move.perform))
            }
        }
        let contextRuntime = store.loadedConversationID == value.id ? store.projectionRuntimeID : nil
        let reason = store.isSideChat ? L10n.text("侧聊没有独立的原生会话。") : device.nativeOpenDisabledReason(value, contextRuntimeID: contextRuntime)
        items.append(Item(.openNative, L10n.text("在原生代理查看"), help: reason) {
            guard let current = refresh().only, sameTargets([target], [current]),
                  current.value.resolvedNativeID == value.resolvedNativeID,
                  device.nativeOpenDisabledReason(current.value, contextRuntimeID: contextRuntime) == nil else { return }
            device.openNative(value, contextRuntimeID: contextRuntime)
        })
        if resolved.contains(where: { $0.action == .temporaryMessage }) {
            items.append(Item(.temporaryMessage, L10n.text("发送临时消息…")) {
                if latest(), !device.isShuttingDown { window.openComposerSheet(address) }
            })
        }
        if resolved.contains(where: { $0.action == .endSideChat }), let side = device.sideChats[value.id] {
            items.append(Item(.sideChat, L10n.text("打开旁聊")) { if latest() { window.openSideChat(on: address) } })
            items.append(Item(.endSideChat, L10n.text("结束并删除旁聊…")) {
                guard latest(), device.sideChats[value.id]?.sideChatId == side.sideChatId else { return }
                window.confirmEndSideChat(side, on: device)
            })
        } else if resolved.contains(where: { $0.action == .sideChat }) {
            items.append(Item(.sideChat, L10n.text("旁聊")) { if latest() { window.openSideChat(on: address) } })
        }
        items.append(Item(.info, L10n.text("会话信息")) {
            if latest() { SessionInfoPopover.present(window: window, store: store, conversationID: value.id) }
        })
        items += copying(target: target, resolved: resolved, latest: latest)
        items += sharing(window: window, target: target, latest: latest)
        return items
    }

    private static func copying(target: Target, resolved: [Operation], latest: @escaping () -> Bool) -> [Item] {
        let (store, value) = target
        func copy(_ action: Action, _ label: String, _ text: String?, help: String? = nil) -> Item {
            Item(action, label, help: help) {
                guard latest(), let text else { return }
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(text, forType: .string)
            }
        }
        var items = [
            copy(.copyVeluneLink, L10n.text("Velune 链接"), ConversationLink.url(runtimeID: value.runtimeID, conversationID: value.id).absoluteString),
            copy(.copyTitle, L10n.text("标题"), value.title)
        ]
        for operation in resolved {
            switch operation.action {
            case .copyNativeId:
                items.append(copy(.copyNativeId, L10n.text("会话 ID"), value.resolvedNativeID, help: help(operation.blocked)))
            case .copyXurl:
                items.append(copy(.copyXurl, L10n.text("xURL 链接"), value.agentsURI,
                                  help: operation.blocked.map { _ in xurlHelp(value, sideChat: store.isSideChat) }))
            case .copyDirectory:
                items.append(copy(.copyDirectory, L10n.text("工作目录"), value.cwd))
            default: break
            }
        }
        return items
    }

    static func shareTarget(_ target: Target) -> LocalSessionShareTarget? {
        guard !target.store.isSideChat else { return nil }
        return LocalSessionShareTarget.local(target.value, device: target.store.device)
    }

    private static func sharing(window: ConversationWindowModel, target: Target, latest: @escaping () -> Bool) -> [Item] {
        guard let share = shareTarget(target) else { return [] }
        var items = [Item(.shareHapi, L10n.text("分享到 HAPI…")) { if latest() { window.hapiShareTarget = share } }]
        if let sharing = DeviceHub.shared?.mcpSessionSharing, sharing.enabled {
            items.append(Item(.shareMcp, L10n.text("通过 MCP 共享…"),
                              help: sharing.busy ? L10n.text("正在更新共享，请稍后再试") : nil) {
                if latest(), sharing.enabled, !sharing.busy { window.mcpShareTarget = share }
            })
        }
        return items
    }

    private static func xurlHelp(_ target: Conversation, sideChat: Bool) -> String {
        if sideChat { return L10n.text("侧聊没有独立的原生会话") }
        switch target.agentURIUnavailable {
        case .sideChat: return L10n.text("侧聊没有独立的原生会话")
        case .linkedConversation: return L10n.text("复合会话包含多个原生会话，请拷贝 Velune 链接")
        case .unsupportedRuntime: return L10n.text("此代理的会话不支持 xURL 链接")
        case .missingNativeId, nil: return L10n.text("没有可唯一定位的原生会话 ID")
        }
    }
}
