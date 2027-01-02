import SwiftUI

enum WorkspaceCommand: String, CaseIterable, Identifiable {
    case newConversation, newTab, newWindow, openConversation, reopenClosedTab, closeTab, closeWindow
    case find, searchConversations, selectSidebarRows, sidebarActions
    case settings
    case newConversationWindow, allTabs, archivedConversations, focusTranscript, attach, connectionSettings, diagnosticsSettings, telemetrySettings
    case submit, stop, stopSubAgents, continueTurn, compactContext, sessionControl, steer, sideChat, chooseRuntime, chooseModel, chooseEffort, choosePermission, nextAttention, reload
    case executionSettings, composerStatus, composerQuota, retainedInputs, previousInput, nextInput
    case splitRight, splitDown, closeSplit, back, forward, nextPane, previousPane, nextTab, previousTab, moveTabToNewWindow
    case selectTab1, selectTab2, selectTab3, selectTab4, selectTab5, selectTab6, selectTab7, selectTab8, selectTab9
    case commandPalette, showList, showOutline, inlineOutline, focusComposer, showAgents, showBackgroundTasks, bottomArea, editorOnly, latest, problems, devices, shortcutHelp

    var id: String { rawValue }

    enum Menu: String { case file = "文件", edit = "编辑", conversation = "会话", window = "窗口", view = "显示", help = "帮助" }

    var menu: Menu { definition.menu }
    var tabPosition: Int? { definition.tabPosition }
    var title: String { definition.title }
    var searchTerms: [String] { definition.searchTerms }
    var alternateShortcut: KeyboardShortcut? { definition.alternate }
    var shortcut: KeyboardShortcut? { shortcut(commandReturnSends: ConversationPreferences.commandReturnSends) }

    func shortcut(commandReturnSends: Bool) -> KeyboardShortcut? {
        let binding = definition
        if commandReturnSends && !Self.legacyInterface, let custom = binding.commandReturn { return custom }
        return binding.shortcut
    }

    @MainActor func title(for model: ConversationModel?) -> String {
        switch self {
        case .submit: model?.composer.primaryMode == .queue ? L10n.text("排队") : title
        case .stop: model?.stopTitle ?? title
        case .sessionControl: model?.controlMenuAction ?? title
        case .inlineOutline: model?.inlineOutline == true ? L10n.text("返回完整转录") : title
        default: title
        }
    }

    private struct Definition {
        let menu: Menu
        let title: String
        let searchTerms: [String]
        let shortcut: KeyboardShortcut?
        let alternate: KeyboardShortcut?
        let commandReturn: KeyboardShortcut?
        let tabPosition: Int?

        init(_ menu: Menu, _ title: String, _ englishName: String, shortcut: KeyboardShortcut? = nil,
             alternate: KeyboardShortcut? = nil, commandReturn: KeyboardShortcut? = nil,
             keywords: [String] = [], tabPosition: Int? = nil) {
            self.menu = menu
            self.title = title
            self.searchTerms = [englishName] + keywords
            self.shortcut = shortcut
            self.alternate = alternate
            self.commandReturn = commandReturn
            self.tabPosition = tabPosition
        }

        static func tab(_ position: Int) -> Self {
            let title = position == 9 ? L10n.text("转到组内最后一个标签页") : L10n.text("转到组内第{value}个标签页", String(position))
            return Self(.window, title, "Go to Tab \(position) in Group",
                        shortcut: KeyboardShortcut(KeyEquivalent(Character(String(position))), modifiers: .control), tabPosition: position)
        }
    }

    private var definition: Definition {
        switch self {
        case .newConversation:
            .init(.file, L10n.text("新建会话"), "New Conversation", shortcut: .init("n"), keywords: ["chat", "session"])
        case .newTab:
            .init(.file, L10n.text("新建标签页"), "New Tab", shortcut: .init("t"))
        case .newConversationWindow:
            .init(.file, L10n.text("在新窗口中新建会话"), "New Conversation in New Window",
                  shortcut: .init("n", modifiers: [.command, .shift]))
        case .openConversation:
            .init(.file, L10n.text("打开会话…"), "Open Conversation", shortcut: .init("p"),
                  keywords: ["quick open", "switch conversation", "切换会话"])
        case .reopenClosedTab:
            .init(.file, L10n.text("重新打开关闭的标签页"), "Reopen Closed Tab", shortcut: .init("t", modifiers: [.command, .shift]))
        case .closeTab:
            .init(.file, L10n.text("关闭标签页"), "Close Tab", shortcut: .init("w"))
        case .closeWindow:
            .init(.file, L10n.text("关闭窗口"), "Close Window", shortcut: .init("w", modifiers: [.command, .shift]))
        case .find:
            .init(.edit, L10n.text("查找…"), "Find", shortcut: .init("f"), keywords: ["search", "查找"])
        case .searchConversations:
            .init(.edit, L10n.text("搜索会话"), "Search Conversations", shortcut: .init("f", modifiers: [.command, .option]),
                  keywords: ["search", "list", "搜索", "列表"])
        case .selectSidebarRows:
            .init(.edit, L10n.text("选择多条会话"), "Select Multiple Conversations",
                  shortcut: .init("l", modifiers: [.command, .shift]))
        case .sidebarActions:
            .init(.edit, L10n.text("会话列表操作…"), "Conversation List Actions",
                  shortcut: .init("m", modifiers: [.command, .option]))
        case .attach:
            .init(.edit, L10n.text("添加附件"), "Add Attachment", shortcut: .init("o"))
        case .submit:
            .init(.conversation, L10n.text("发送"), "Send", commandReturn: .init(.return, modifiers: .command))
        case .stop:
            .init(.conversation, L10n.text("停止"), "Stop", shortcut: .init("."),
                  keywords: ["cancel", "interrupt", "abort", "中断", "取消"])
        case .stopSubAgents:
            .init(.conversation, L10n.text("停止全部后台工作"), "Stop All Background Work", keywords: ["subagent", "cancel"])
        case .continueTurn:
            .init(.conversation, L10n.text("继续"), "Continue", keywords: ["resume", "retry", "重试"])
        case .sessionControl:
            .init(.conversation, L10n.text("接管会话"), "Take Over Conversation", keywords: ["release", "control"])
        case .compactContext:
            .init(.conversation, L10n.text("压缩上下文"), "Compact context", keywords: ["compact", "压缩"])
        case .steer:
            .init(.conversation, L10n.text("插入本轮"), "Steer", shortcut: .init(.return, modifiers: .command),
                  commandReturn: .init(.return, modifiers: [.command, .option]), keywords: ["insert", "interrupt", "插入"])
        case .sideChat:
            .init(.conversation, L10n.text("打开侧聊"), "Open Side Chat")
        case .chooseRuntime:
            .init(.conversation, L10n.text("选择代理…"), "Choose Agent", shortcut: .init("r", modifiers: [.command, .control]),
                  keywords: ["switch runtime", "agent", "harness", "切换代理"])
        case .chooseModel:
            .init(.conversation, L10n.text("选择模型…"), "Choose Model", shortcut: .init("m", modifiers: [.command, .control]),
                  keywords: ["switch model", "llm", "切换模型"])
        case .chooseEffort:
            .init(.conversation, L10n.text("选择推理强度…"), "Choose Reasoning Effort",
                  shortcut: .init("e", modifiers: [.command, .control]), keywords: ["reasoning", "thinking", "切换推理强度", "思考"])
        case .choosePermission:
            .init(.conversation, L10n.text("选择权限模式…"), "Choose Permission Mode",
                  shortcut: .init("p", modifiers: [.command, .control]), keywords: ["approval", "sandbox", "切换权限", "审批"])
        case .executionSettings:
            .init(.conversation, L10n.text("执行设置…"), "Execution Settings")
        case .composerStatus:
            .init(.conversation, L10n.text("会话状态"), "Conversation Status")
        case .composerQuota:
            .init(.conversation, L10n.text("账户与额度"), "Account and Quota")
        case .retainedInputs:
            .init(.conversation, L10n.text("草稿"), "Drafts")
        case .previousInput:
            .init(.conversation, L10n.text("上一条历史输入"), "Previous Input", shortcut: .init(.upArrow))
        case .nextInput:
            .init(.conversation, L10n.text("下一条历史输入"), "Next Input", shortcut: .init(.downArrow))
        case .nextAttention:
            .init(.conversation, L10n.text("转到待处理的会话"), "Go to Next Conversation Needing Attention",
                  shortcut: .init("a", modifiers: [.command, .shift]),
                  keywords: ["pending", "waiting", "approval", "unread", "待处理", "未读"])
        case .reload:
            .init(.conversation, L10n.text("刷新当前会话"), "Reload", shortcut: .init("r"), keywords: ["refresh", "刷新"])
        case .newWindow:
            .init(.window, L10n.text("新建工作区窗口"), "New Window", shortcut: .init("n", modifiers: [.command, .option]))
        case .allTabs:
            .init(.window, L10n.text("选择组内标签页…"), "Tabs in Group")
        case .archivedConversations:
            .init(.window, L10n.text("已归档会话"), "Archived Conversations")
        case .problems:
            .init(.window, L10n.text("问题"), "Problems", shortcut: .init("m", modifiers: [.command, .shift]),
                  keywords: ["errors", "diagnostics", "issues", "错误"])
        case .splitRight:
            .init(.window, L10n.text("向右拆分"), "Split Right", shortcut: .init("d"), keywords: ["pane", "分屏"])
        case .splitDown:
            .init(.window, L10n.text("向下拆分"), "Split Down", shortcut: .init("d", modifiers: [.command, .shift]),
                  keywords: ["pane", "分屏"])
        case .closeSplit:
            .init(.window, L10n.text("关闭分屏"), "Close Split", keywords: ["pane", "分屏"])
        case .back:
            .init(.window, L10n.text("后退"), "Back", shortcut: .init("[", modifiers: .control))
        case .forward:
            .init(.window, L10n.text("前进"), "Forward", shortcut: .init("]", modifiers: .control))
        case .nextPane:
            .init(.window, L10n.text("下一个分屏"), "Next Pane", shortcut: .init("]"), keywords: ["pane", "分屏"])
        case .previousPane:
            .init(.window, L10n.text("上一个分屏"), "Previous Pane", shortcut: .init("["), keywords: ["pane", "分屏"])
        case .nextTab:
            .init(.window, L10n.text("下一个标签页"), "Next Tab", shortcut: .init(.rightArrow, modifiers: [.command, .option]),
                  alternate: .init("]", modifiers: [.command, .shift]))
        case .previousTab:
            .init(.window, L10n.text("上一个标签页"), "Previous Tab", shortcut: .init(.leftArrow, modifiers: [.command, .option]),
                  alternate: .init("[", modifiers: [.command, .shift]))
        case .moveTabToNewWindow:
            .init(.window, L10n.text("将标签页移到新窗口"), "Move Tab to New Window")
        case .selectTab1: .tab(1)
        case .selectTab2: .tab(2)
        case .selectTab3: .tab(3)
        case .selectTab4: .tab(4)
        case .selectTab5: .tab(5)
        case .selectTab6: .tab(6)
        case .selectTab7: .tab(7)
        case .selectTab8: .tab(8)
        case .selectTab9: .tab(9)
        case .commandPalette:
            .init(.view, L10n.text("命令…"), "Command Palette", shortcut: .init("k"),
                  alternate: .init("p", modifiers: [.command, .shift]))
        case .showList:
            .init(.view, L10n.text("显示／隐藏会话列表"), "Toggle Conversation List", shortcut: .init("1"),
                  keywords: ["sidebar", "侧栏"])
        case .showOutline:
            .init(.view, L10n.text("显示／隐藏会话大纲"), "Toggle Outline", shortcut: .init("2"))
        case .inlineOutline:
            .init(.view, L10n.text("只看用户消息"), "Show User Messages Only",
                  shortcut: .init("2", modifiers: [.command, .option]))
        case .focusComposer:
            .init(.view, L10n.text("转到输入区"), "Go to Composer", shortcut: .init("3"), keywords: ["input", "prompt", "输入框"])
        case .focusTranscript:
            .init(.view, L10n.text("转到消息"), "Go to Messages", shortcut: .init("0"))
        case .showAgents:
            .init(.view, L10n.text("显示／隐藏关联代理"), "Toggle Linked Agents", shortcut: .init("4"), keywords: ["subagent", "子代理"])
        case .showBackgroundTasks:
            .init(.view, L10n.text("显示／隐藏后台任务"), "Toggle Background Tasks",
                  keywords: ["background", "task", "shell", "后台", "任务"])
        case .bottomArea:
            .init(.view, L10n.text("显示／隐藏底部区域"), "Toggle Bottom Area", shortcut: .init("j"),
                  keywords: ["dock", "drawer", "底部区", "抽屉"])
        case .editorOnly:
            .init(.view, L10n.text("只显示编辑区"), "Editor Only", shortcut: .init(.return, modifiers: [.command, .shift]),
                  keywords: ["zen", "maximize", "专注"])
        case .latest:
            .init(.view, L10n.text("回到最新"), "Scroll to Latest", shortcut: .init(.downArrow, modifiers: [.command, .shift]))
        case .settings:
            .init(.view, L10n.text("设置…"), "Settings…", shortcut: Self.legacyInterface ? nil : .init(","),
                  keywords: ["preferences", "设置", "偏好"])
        case .devices:
            .init(.view, Self.legacyInterface ? L10n.text("设置…") : L10n.text("管理设备…"), "Manage Devices…",
                  shortcut: Self.legacyInterface ? .init(",") : nil, keywords: ["pair", "device", "配对", "设备"])
        case .connectionSettings:
            .init(.view, L10n.text("连接设置"), "Connection Settings")
        case .diagnosticsSettings:
            .init(.view, L10n.text("通用设置"), "General Settings", keywords: ["diagnostics", "诊断"])
        case .telemetrySettings:
            .init(.view, L10n.text("遥测设置"), "Telemetry Settings")
        case .shortcutHelp:
            .init(.help, L10n.text("快捷键速查"), "Keyboard Shortcuts", shortcut: .init("/"),
                  keywords: ["keys", "keybindings", "cheat sheet", "help", "快捷键"])
        }
    }

    var shortcutTitle: String? {
        shortcut.map(Self.describe)
    }

    var helpShortcutTitle: String? {
        if tabPosition != nil {
            guard self == .selectTab1, let first = shortcutTitle, let last = Self.selectTab9.shortcutTitle else { return nil }
            return first + "…" + last
        }
        guard let title = shortcutTitle else { return nil }
        if !Self.legacyInterface, let alternateShortcut { return title + " / " + Self.describe(alternateShortcut) }
        return title
    }

    static func describe(_ shortcut: KeyboardShortcut) -> String {
        var text = ""
        if shortcut.modifiers.contains(.control) { text += "⌃" }
        if shortcut.modifiers.contains(.option) { text += "⌥" }
        if shortcut.modifiers.contains(.shift) { text += "⇧" }
        if shortcut.modifiers.contains(.command) { text += "⌘" }
        let key: String = switch shortcut.key {
        case .return: "↩"
        case .leftArrow: "←"
        case .rightArrow: "→"
        case .upArrow: "↑"
        case .downArrow: "↓"
        case .escape: "⎋"
        default: String(shortcut.key.character).uppercased()
        }
        return text + key
    }
}
