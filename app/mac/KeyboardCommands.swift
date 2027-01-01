import AppKit

enum ShortcutCommand: String, CaseIterable, Identifiable {
    case newProject, newConversation, newConversationWindow, openConversation, newTab, newWindow, reopenClosedTab, closeTab, closeWindow
    case selectTab1, selectTab2, selectTab3, selectTab4, selectTab5, selectTab6, selectTab7, selectTab8, selectTab9
    case find
    case stop, stopSubAgents, continueTurn, compactContext, sideChat, attach, chooseRuntime, chooseModel, chooseEffort, choosePermission, chooseWorkingDirectory, nextAttention, reload
    case splitRight, splitDown, closeSplit, back, forward, nextPane, previousPane, nextTab, previousTab, moveTabToNewWindow, keepInFront
    case commandPalette, focusTranscript, showList, showOutline, focusComposer, showAgents, showBackgroundTasks, showSessionInfo, leftArea, rightArea, bottomArea, editorOnly, problems
    case zoomIn, zoomOut, resetZoom
    case shortcutHelp
    case globalShow, globalNewConversation

    var id: Self { self }
    static let numberedTabs = allCases.filter { $0.tabPosition != nil }
    var tabPosition: Int? { definition.tabPosition }
    static let zoomCommands: [Self] = [.zoomIn, .zoomOut, .resetZoom]
    static let laterDefaults: [Self] = zoomCommands + [.newConversationWindow, .leftArea]

    private var zoomStep: Int? {
        switch self {
        case .zoomIn: 1
        case .zoomOut: -1
        case .resetZoom: 0
        default: nil
        }
    }

    @MainActor var canPerformZoom: Bool {
        guard let step = zoomStep else { return false }
        let appearance = AppearancePreferences.shared
        return step == 0 ? appearance.values.zoomPercent != 100 : appearance.canAdjustZoom(by: step)
    }

    @MainActor func performZoom() {
        guard let step = zoomStep else { return }
        let appearance = AppearancePreferences.shared
        if step == 0 { appearance.resetZoom() } else { appearance.adjustZoom(by: step) }
    }

    enum Menu: String, CaseIterable, Identifiable {
        case file = "文件", edit = "编辑", conversation = "会话", window = "窗口", view = "显示", help = "帮助", global = "全局"
        var id: Self { self }
        var sectionTitle: String { self == .global ? L10n.text("全局（在其他应用中也有效）") : L10n.text("{value}菜单", L10n.text(rawValue)) }
    }

    var menu: Menu { definition.menu }
    var isGlobal: Bool { menu == .global }
    var title: String { definition.title }
    var standard: Shortcut? { definition.shortcut }
    var searchTerms: [String] {
        definition.searchTerms + ComposerSlashCommand.all.filter { $0.command == self }.map(\.name)
    }

    static func tool(_ kind: ToolWindowKind) -> ShortcutCommand {
        switch kind {
        case .list: .showList
        case .outline: .showOutline
        case .composer: .focusComposer
        case .agents: .showAgents
        case .backgroundTasks: .showBackgroundTasks
        case .sessionInfo: .showSessionInfo
        }
    }

    private struct Definition {
        let menu: Menu
        let title: String
        let searchTerms: [String]
        let shortcut: Shortcut?
        let tabPosition: Int?

        init(_ menu: Menu, _ title: String, _ englishName: String, shortcut: Shortcut? = nil,
             keywords: [String] = [], tabPosition: Int? = nil) {
            self.menu = menu
            self.title = title
            self.searchTerms = [englishName] + keywords
            self.shortcut = shortcut
            self.tabPosition = tabPosition
        }

        static func tab(_ position: Int) -> Self {
            Self(.conversation, L10n.text("转到组内第{value}个标签页", String(position)), "Go to Tab \(position) in Group",
                 shortcut: Shortcut(String(position), .control), tabPosition: position)
        }
    }

    private var definition: Definition {
        switch self {
        case .newProject:
            .init(.file, L10n.text("新建项目…"), "New Project", keywords: ["project", "folder", "项目"])
        case .newConversation:
            .init(.file, L10n.text("新建会话"), "New Conversation", shortcut: Shortcut("n"),
                  keywords: ["chat", "session"])
        case .newConversationWindow:
            .init(.file, L10n.text("在新窗口中新建会话"), "New Conversation in New Window",
                  shortcut: Shortcut("n", [.command, .shift]), keywords: ["chat", "session", "window", "独立窗口"])
        case .openConversation:
            .init(.file, L10n.text("打开会话…"), "Open Conversation", shortcut: Shortcut("p"),
                  keywords: ["quick open", "switch conversation", "切换会话"])
        case .newTab:
            .init(.file, L10n.text("新建标签页"), "New Tab", shortcut: Shortcut("t"))
        case .newWindow:
            .init(.file, L10n.text("新建窗口"), "New Window", shortcut: Shortcut("n", [.command, .option]))
        case .reopenClosedTab:
            .init(.file, L10n.text("重新打开关闭的标签页"), "Reopen Closed Tab", shortcut: Shortcut("t", [.command, .shift]))
        case .closeTab:
            .init(.file, L10n.text("关闭标签页"), "Close Tab", shortcut: Shortcut("w"))
        case .closeWindow:
            .init(.file, L10n.text("关闭窗口"), "Close Window", shortcut: Shortcut("w", [.command, .shift]))
        case .selectTab1: .tab(1)
        case .selectTab2: .tab(2)
        case .selectTab3: .tab(3)
        case .selectTab4: .tab(4)
        case .selectTab5: .tab(5)
        case .selectTab6: .tab(6)
        case .selectTab7: .tab(7)
        case .selectTab8: .tab(8)
        case .selectTab9: .tab(9)
        case .find:
            .init(.edit, L10n.text("查找…"), "Find", shortcut: Shortcut("f"), keywords: ["search", "搜索"])
        case .stop:
            .init(.conversation, L10n.text("停止"), "Stop", shortcut: Shortcut("escape", []),
                  keywords: ["cancel", "interrupt", "abort", "中断", "取消"])
        case .stopSubAgents:
            .init(.conversation, L10n.text("停止全部后台工作"), "Stop All Background Work",
                  keywords: ["subagent", "cancel"])
        case .continueTurn:
            .init(.conversation, L10n.text("继续"), "Continue", keywords: ["resume", "retry", "重试"])
        case .compactContext:
            .init(.conversation, L10n.text("压缩上下文"), "Compact context", keywords: ["compact", "压缩"])
        case .sideChat:
            .init(.conversation, L10n.text("侧聊"), "Side Chat",
                  keywords: ["btw", "side question", "aside", "旁问", "顺便问"])
        case .attach:
            .init(.conversation, L10n.text("添加附件…"), "Attach Files", shortcut: Shortcut("o"),
                  keywords: ["attachment", "upload", "file", "image", "文件", "图片"])
        case .chooseRuntime:
            .init(.conversation, L10n.text("选择代理…"), "Choose Agent", shortcut: Shortcut("r", [.command, .control]),
                  keywords: ["switch runtime", "agent", "harness", "切换代理"])
        case .chooseModel:
            .init(.conversation, L10n.text("选择模型…"), "Choose Model", shortcut: Shortcut("m", [.command, .control]),
                  keywords: ["switch model", "llm", "切换模型"])
        case .chooseEffort:
            .init(.conversation, L10n.text("选择推理强度…"), "Choose Reasoning Effort",
                  shortcut: Shortcut("e", [.command, .control]),
                  keywords: ["reasoning", "thinking", "切换推理强度", "思考"])
        case .choosePermission:
            .init(.conversation, L10n.text("选择权限模式…"), "Choose Permission Mode",
                  shortcut: Shortcut("p", [.command, .control]), keywords: ["approval", "sandbox", "切换权限", "审批"])
        case .chooseWorkingDirectory:
            .init(.conversation, L10n.text("选择工作目录…"), "Choose Working Directory",
                  keywords: ["cwd", "directory", "folder", "path", "change directory", "切换目录", "路径", "文件夹"])
        case .nextAttention:
            .init(.conversation, L10n.text("转到待处理的会话"), "Go to Next Conversation Needing Attention",
                  shortcut: Shortcut("a", [.command, .shift]),
                  keywords: ["pending", "waiting", "approval", "unread", "待处理", "未读"])
        case .reload:
            .init(.conversation, L10n.text("重新读取"), "Reload", shortcut: Shortcut("r"), keywords: ["refresh", "刷新"])
        case .splitRight:
            .init(.window, L10n.text("向右拆分"), "Split Right", shortcut: Shortcut("d"), keywords: ["pane", "分屏"])
        case .splitDown:
            .init(.window, L10n.text("向下拆分"), "Split Down", shortcut: Shortcut("d", [.command, .shift]),
                  keywords: ["pane", "分屏"])
        case .closeSplit:
            .init(.window, L10n.text("关闭分屏"), "Close Split", keywords: ["pane", "分屏"])
        case .back:
            .init(.conversation, L10n.text("后退"), "Back", shortcut: Shortcut("[", .control))
        case .forward:
            .init(.conversation, L10n.text("前进"), "Forward", shortcut: Shortcut("]", .control))
        case .nextPane:
            .init(.conversation, L10n.text("下一个分屏"), "Next Pane", shortcut: Shortcut("]"),
                  keywords: ["pane", "分屏"])
        case .previousPane:
            .init(.conversation, L10n.text("上一个分屏"), "Previous Pane", shortcut: Shortcut("["),
                  keywords: ["pane", "分屏"])
        case .nextTab:
            .init(.conversation, L10n.text("下一个标签页"), "Next Tab",
                  shortcut: Shortcut("rightArrow", [.command, .option]))
        case .previousTab:
            .init(.conversation, L10n.text("上一个标签页"), "Previous Tab",
                  shortcut: Shortcut("leftArrow", [.command, .option]))
        case .moveTabToNewWindow:
            .init(.window, L10n.text("将标签页移到新窗口"), "Move Tab to New Window")
        case .keepInFront:
            .init(.window, L10n.text("保持在最前面"), "Keep in Front", keywords: ["always on top", "pin", "置顶"])
        case .commandPalette:
            .init(.view, L10n.text("命令…"), "Command Palette", shortcut: Shortcut("k"), keywords: ["commands"])
        case .focusTranscript:
            .init(.view, L10n.text("转到消息"), "Go to Messages", shortcut: Shortcut("0"),
                  keywords: ["transcript", "消息列表"])
        case .showList:
            .init(.view, L10n.text("显示／隐藏会话列表"), "Toggle Conversation List", shortcut: Shortcut("1"),
                  keywords: ["sidebar", "侧栏"])
        case .showOutline:
            .init(.view, L10n.text("显示／隐藏会话大纲"), "Toggle Outline", shortcut: Shortcut("2"))
        case .focusComposer:
            .init(.view, L10n.text("转到输入区"), "Go to Composer", shortcut: Shortcut("3"),
                  keywords: ["input", "prompt", "输入框"])
        case .showAgents:
            .init(.view, L10n.text("显示／隐藏协作 Agent"), "Toggle Linked Agents", shortcut: Shortcut("4"),
                  keywords: ["subagent", "子代理"])
        case .showBackgroundTasks:
            .init(.view, L10n.text("显示／隐藏后台任务"), "Toggle Background Tasks",
                  keywords: ["background", "task", "shell", "后台", "任务"])
        case .showSessionInfo:
            .init(.view, L10n.text("显示／隐藏会话信息"), "Toggle Session Info",
                  keywords: ["info", "id", "token", "usage", "信息", "详情"])
        case .leftArea:
            .init(.view, L10n.text("显示／隐藏左侧区域"), "Toggle Left Sidebar", shortcut: Shortcut("s", [.command, .option]))
        case .rightArea:
            .init(.view, L10n.text("显示／隐藏右侧区域"), "Toggle Right Area", shortcut: Shortcut("b", [.command, .option]))
        case .bottomArea:
            .init(.view, L10n.text("显示／隐藏底部区域"), "Toggle Bottom Area", shortcut: Shortcut("j"))
        case .editorOnly:
            .init(.view, L10n.text("只显示编辑区"), "Editor Only", shortcut: Shortcut("return", [.command, .shift]),
                  keywords: ["zen", "maximize", "专注"])
        case .problems:
            .init(.window, L10n.text("问题"), "Problems", shortcut: Shortcut("m", [.command, .shift]),
                  keywords: ["errors", "diagnostics", "issues", "错误"])
        case .zoomIn:
            .init(.view, L10n.text("放大界面"), "Zoom In", shortcut: Shortcut("+"),
                  keywords: ["scale", "缩放", "字号", "间距"])
        case .zoomOut:
            .init(.view, L10n.text("缩小界面"), "Zoom Out", shortcut: Shortcut("-"),
                  keywords: ["scale", "缩放", "字号", "间距"])
        case .resetZoom:
            .init(.view, L10n.text("恢复默认缩放"), "Reset Zoom", shortcut: Shortcut("0", [.command, .option]),
                  keywords: ["scale", "缩放", "字号", "间距"])
        case .shortcutHelp:
            .init(.help, L10n.text("快捷键速查"), "Keyboard Shortcuts", shortcut: Shortcut("/"),
                  keywords: ["keys", "keybindings", "cheat sheet", "help", "快捷键"])
        case .globalShow:
            .init(.global, L10n.text("显示 Velune"), "Show Velune")
        case .globalNewConversation:
            .init(.global, L10n.text("新建会话（全局）"), "New Conversation (Global)")
        }
    }
}
