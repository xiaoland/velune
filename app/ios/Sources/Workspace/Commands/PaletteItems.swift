import Foundation

enum PaletteMode: Equatable { case commands, conversations, archived, tabs, runtime, model, effort, permission }

struct PaletteItem: Identifiable {
    let id: String
    let title: String
    var detail: String? = nil
    var aliases: [String] = []
    var shortcut: String? = nil
    var checked = false
    var enabled = true
    var keepOpen = false
    let action: () -> Void
}

extension WorkspaceController {
    var palettePrompt: String {
        switch palette {
        case .conversations: L10n.text("打开会话")
        case .archived: L10n.text("搜索已归档会话")
        case .tabs: WorkspaceCommand.allTabs.title
        case .runtime: L10n.text("选择代理")
        case .model: L10n.text("选择模型")
        case .effort: L10n.text("选择推理强度")
        case .permission: L10n.text("选择权限模式")
        default: L10n.text("输入命令")
        }
    }

    func conversationPaletteItems(_ rows: [DeviceRow]) -> [PaletteItem] {
        let several = lists.showsMultipleDevices
        var seen = Set<ConversationTarget>()
        return rows.compactMap { row in
            let target = row.target
            guard seen.insert(target).inserted else { return nil }
            let listed = row.listed
            let path = target.cwd.map { URL(fileURLWithPath: $0).lastPathComponent }
            let device = several ? lists.deviceName(row.peer) : nil
            return PaletteItem(id: target.storageKey, title: listed.conversation.title.localizedText,
                               detail: [device, row.browser.runtimeName(target.runtime), path].compactMap { $0 }.joined(separator: L10n.text("，")),
                               aliases: [target.cwd ?? "", listed.nativeId] + (device.map { [$0] } ?? []),
                               checked: windowStore.selected == target) { [weak self] in self?.open(row) }
        }
    }

    func paletteItems(_ mode: PaletteMode) -> [PaletteItem] {
        switch mode {
        case .commands:
            return WorkspaceCommand.interfaceCommands.filter {
                $0 != .commandPalette && $0.tabPosition == nil &&
                    ($0 != .settings || !WorkspaceCommand.legacyInterface) && (![.steer, .sideChat].contains($0) || canPerform($0))
            }.map { command in
                PaletteItem(id: command.rawValue, title: command.title(for: model).replacingOccurrences(of: "…", with: ""), detail: L10n.text(command.menu.rawValue),
                            aliases: command.searchTerms, shortcut: command.shortcutTitle, enabled: canPerform(command)) { [weak self] in self?.perform(command) }
            }
        case .conversations:
            return conversationPaletteItems(lists.allRows)
        case .archived:
            return []
        case .tabs:
            return windowStore.focusedGroup.tabs.map { tab in
                PaletteItem(id: tab.id.uuidString, title: windowStore.tabTitle(tab, in: windowStore.focusedGroup),
                            checked: windowStore.focusedTab?.id == tab.id) { [weak self] in self?.windowStore.select(tab: tab.id) }
            }
        case .runtime, .model, .effort, .permission:
            guard let model else { return [] }
            return ExecutionMenu.choices(mode, model: model, workspace: self)
        }
    }
}

func effortAliases(_ effort: String) -> [String] {
    switch effort.lowercased() {
    case "minimal": [L10n.text("最低")]
    case "low": [L10n.text("低")]
    case "medium", "middle": [L10n.text("中")]
    case "high": [L10n.text("高")]
    case "xhigh": [L10n.text("极高")]
    case "max": [L10n.text("最高")]
    case "none": [L10n.text("关闭")]
    default: []
    }
}
