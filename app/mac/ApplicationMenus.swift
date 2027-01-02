import AppKit
import Combine
import VeluneBindings

@MainActor final class ApplicationMenus: NSObject, NSMenuDelegate, NSMenuItemValidation {
    private struct State {
        var enabled: Bool
        var title: String? = nil
        var checked = false
        var hidden = false
        var help: String? = nil
    }

    private struct Entry {
        let state: (Context) -> State
        let run: (Context) -> Void
    }

    private let auxiliary: AuxiliaryWindows
    private let windows = WorkspaceWindows.shared
    private let main = NSMenu()
    private let services = NSMenu(title: L10n.text("服务"))
    private var entries: [NSMenuItem: Entry] = [:]
    private var shortcutItems: [ShortcutCommand: NSMenuItem] = [:]
    private var conversationMenu: NSMenu?
    private var draftMenu: NSMenu?
    private var savedWindowsMenu: NSMenu?
    private var draftItems: [NSMenuItem] = []
    private let tracking = Tracking()
    private var bindings: [ShortcutCommand: Shortcut?] = [:]
    private var sendMode = SendMode.returnSends
    private var sendItem: NSMenuItem?
    private var steerItem: NSMenuItem?
    private var subscriptions: Set<AnyCancellable> = []
    private var context: Context { Context(key: windows.commandKeyWindow, window: windows.commandTarget) }

    init(auxiliary: AuxiliaryWindows) {
        self.auxiliary = auxiliary
        super.init()
    }

    func install(on app: NSApplication) {
        appMenu(addMenu("Velune", to: main))
        fileMenu(addMenu(L10n.text("文件"), to: main))
        editMenu(addMenu(L10n.text("编辑"), to: main))
        viewMenu(addMenu(L10n.text("显示"), to: main))
        let conversation = addMenu(L10n.text("会话"), to: main)
        conversationMenu = conversation
        populateConversationMenu(conversation)
        let window = addMenu(L10n.text("窗口"), to: main)
        windowMenu(window)
        let help = addMenu(L10n.text("帮助"), to: main)
        command(.shortcutHelp, in: help)
        app.mainMenu = main
        app.windowsMenu = window
        app.servicesMenu = services
        app.helpMenu = help

        let settings = KeyboardShortcutSettings.shared
        settings.$changed.observeChanges({ $0 }) { [weak self] changed in
            self?.bindings = changed
            self?.applyShortcuts()
        }.store(in: &subscriptions)
        settings.$sendMode.observeChanges({ $0 }) { [weak self] mode in
            self?.sendMode = mode
            self?.applyShortcuts()
        }.store(in: &subscriptions)
    }

    private func applyShortcuts() {
        guard tracking.isEmpty else { return }
        for (command, item) in shortcutItems {
            setShortcut(KeyboardShortcutSettings.shortcut(command, changed: bindings), on: item)
        }
        if let sendItem { setShortcut(sendMode == .commandReturnSends ? Shortcut("return") : nil, on: sendItem) }
        if let steerItem {
            setShortcut(Shortcut("return", sendMode == .returnSends ? .command : [.command, .option]), on: steerItem)
        }
    }

    private func setShortcut(_ shortcut: Shortcut?, on item: NSMenuItem) {
        let key = shortcut?.appKitKey ?? ""
        let mask = shortcut?.appKitModifiers ?? []
        if item.keyEquivalent != key { item.keyEquivalent = key }
        if item.keyEquivalentModifierMask != mask { item.keyEquivalentModifierMask = mask }
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard !tracking.contains(menu) else { return }
        let context = self.context
        if menu === draftMenu { updateDrafts(in: menu, context: context) }
        if menu === savedWindowsMenu {
            menu.removeAllItems()
            let saved = windows.namedWindows
            if saved.isEmpty {
                menu.addItem(NSMenuItem(title: L10n.text("没有已保存的窗口"), action: nil, keyEquivalent: ""))
            }
            for entry in saved {
                let item = NSMenuItem(title: entry.name, action: nil, keyEquivalent: "")
                let actions = NSMenu()
                actions.addItem(ClosureMenuItem(L10n.text("打开窗口")) { WorkspaceWindows.shared.openNamed(entry.id) })
                actions.addItem(ClosureMenuItem(L10n.text("删除")) { WorkspaceWindows.shared.confirmDelete(entry) })
                item.submenu = actions
                menu.addItem(item)
            }
        }
        for item in menu.items {
            guard let entry = entries[item] else { continue }
            let state = entry.state(context)
            if let title = state.title, item.title != title { item.title = title }
            if item.isEnabled != state.enabled { item.isEnabled = state.enabled }
            if item.isHidden != state.hidden { item.isHidden = state.hidden }
            let check: NSControl.StateValue = state.checked ? .on : .off
            if item.state != check { item.state = check }
            if item.toolTip != state.help {
                item.toolTip = state.help
                item.setAccessibilityHelp(state.help)
            }
        }
    }

    func menuWillOpen(_ menu: NSMenu) {
        let usesConversation = menu === conversationMenu || menu === draftMenu
        tracking.begin(menu, target: usesConversation ? context.target : nil)
    }

    func menuDidClose(_ menu: NSMenu) {
        tracking.end(menu)
        applyShortcuts()
    }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        guard let entry = entries[item] else { return false }
        if let menu = item.menu, tracking.contains(menu) { return item.isEnabled }
        return entry.state(context).enabled
    }

    @objc private func run(_ item: NSMenuItem) {
        guard let entry = entries[item] else { return }
        let context = self.context
        let state = entry.state(context)
        guard state.enabled, !state.hidden, tracking.permits(item, in: context, title: state.title) else { return }
        if let window = context.window, window.palette != nil,
           item.identifier.flatMap({ ShortcutCommand(rawValue: $0.rawValue) })?.opensPalette != true {
            guard window.preparePaletteExecution() else { return }
            window.closePalette()
        }
        entry.run(context)
    }

    private func addMenu(_ title: String, to parent: NSMenu) -> NSMenu {
        let menu = NSMenu(title: title)
        menu.delegate = self
        let item = NSMenuItem()
        item.title = title
        parent.addItem(item)
        parent.setSubmenu(menu, for: item)
        return menu
    }

    @discardableResult private func add(_ title: String, to menu: NSMenu, key: Shortcut? = nil,
                                        state: @escaping (Context) -> State = { _ in State(enabled: true) },
                                        run: @escaping (Context) -> Void) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: #selector(run(_:)), keyEquivalent: "")
        item.target = self
        setShortcut(key, on: item)
        entries[item] = Entry(state: state, run: run)
        menu.addItem(item)
        return item
    }

    private func responder(_ title: String, _ action: Selector, in menu: NSMenu,
                           key: Shortcut? = nil, target: AnyObject? = nil) {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
        item.target = target
        setShortcut(key, on: item)
        menu.addItem(item)
    }

    @discardableResult private func command(_ command: ShortcutCommand, in menu: NSMenu, title: String? = nil,
                                            state: ((Context) -> State)? = nil,
                                            run: ((Context) -> Void)? = nil) -> NSMenuItem {
        let item = add(title ?? command.title, to: menu,
                       state: state ?? { State(enabled: $0.window?.canPerform(command) == true) },
                       run: run ?? { context in context.window?.perform(command, for: context.tab?.store, in: context.key) })
        item.identifier = NSUserInterfaceItemIdentifier(command.rawValue)
        shortcutItems[command] = item
        return item
    }

    private func appMenu(_ menu: NSMenu) {
        let about = add(L10n.text("关于 Velune"), to: menu) { _ in Self.showAbout() }
        about.image = VeluneLogoImage.make(size: 16)
        for (title, name, suffix) in [
            (L10n.text("开源许可…"), "THIRD_PARTY_NOTICES", "md"),
            (L10n.text("Velune AGPL-3.0-only 许可证…"), "LICENSE", nil),
        ] {
            if let url = Bundle.main.url(forResource: name, withExtension: suffix, subdirectory: "ThirdParty") {
                add(title, to: menu) { _ in NSWorkspace.shared.open(url) }
            }
        }
        menu.addItem(.separator())
        add(L10n.text("设置…"), to: menu, key: Shortcut(",")) { [auxiliary] _ in auxiliary.showSettings() }
        menu.addItem(.separator())
        let item = NSMenuItem()
        item.title = services.title
        menu.addItem(item)
        menu.setSubmenu(services, for: item)
        menu.addItem(.separator())
        responder(L10n.text("隐藏 Velune"), #selector(NSApplication.hide(_:)), in: menu, key: Shortcut("h"), target: NSApp)
        responder(L10n.text("隐藏其他"), #selector(NSApplication.hideOtherApplications(_:)), in: menu,
                  key: Shortcut("h", [.command, .option]), target: NSApp)
        responder(L10n.text("全部显示"), #selector(NSApplication.unhideAllApplications(_:)), in: menu, target: NSApp)
        menu.addItem(.separator())
        if let delegate = NSApp.delegate as? VeluneApplicationDelegate {
            let cancel = add(L10n.text("取消自动退出"), to: menu, state: { [weak delegate] _ in
                let waiting = delegate?.isWaitingToQuit == true
                return State(enabled: waiting, hidden: !waiting)
            }) { [weak delegate] _ in delegate?.cancelPendingQuit() }
            cancel.isHidden = true
        }
        responder(L10n.text("退出 Velune"), #selector(NSApplication.terminate(_:)), in: menu, key: Shortcut("q"), target: NSApp)
    }

    private func fileMenu(_ menu: NSMenu) {
        command(.newProject, in: menu, state: { State(enabled: $0.window?.application.isShuttingDown != true) }) { [auxiliary] context in
            auxiliary.createProject(preferred: context.window?.focused.store.device)
        }
        command(.newConversation, in: menu)
        command(.newConversationWindow, in: menu, state: { State(enabled: $0.window?.canPerform(.newConversationWindow) ?? true) }) {
            if let window = $0.window { window.perform(.newConversationWindow) }
            else { WorkspaceWindows.shared.open(.single) }
        }
        command(.openConversation, in: menu)
        command(.newTab, in: menu)
        command(.newWindow, in: menu, state: { _ in State(enabled: true) }) { context in
            var seed = WindowSeed()
            seed.inheritedList = context.window?.aggregated.listIntent
            WorkspaceWindows.shared.open(.workspace, seed: seed)
        }
        command(.reopenClosedTab, in: menu)
        menu.addItem(.separator())
        command(.closeTab, in: menu, state: { context in
            guard let key = context.key else { return State(enabled: false) }
            if MessageEditingSession.owning(window: key) != nil { return State(enabled: true) }
            let parent = key.sheetParent ?? key
            let owner = WorkspaceWindows.shared.controllers.first { $0.window === parent }
            let blocked = owner?.sheets.blocksTabClose == true
            return State(enabled: !blocked, help: blocked ? L10n.text("请先完成或取消当前对话框") : nil)
        }) { context in
            if let edit = MessageEditingSession.owning(window: context.key) { edit.cancel() }
            else if let window = ConversationWindowModel.owning(window: context.key?.sheetParent ?? context.key) { window.perform(.closeTab, for: context.tab?.store, in: context.key) }
            else { context.key?.performClose(nil) }
        }
        command(.closeWindow, in: menu, state: { State(enabled: $0.key != nil) }) { $0.key?.performClose(nil) }
    }

    private func editMenu(_ menu: NSMenu) {
        responder(L10n.text("撤销"), NSSelectorFromString("undo:"), in: menu, key: Shortcut("z"))
        responder(L10n.text("重做"), NSSelectorFromString("redo:"), in: menu, key: Shortcut("z", [.command, .shift]))
        menu.addItem(.separator())
        responder(L10n.text("剪切"), #selector(NSText.cut(_:)), in: menu, key: Shortcut("x"))
        responder(L10n.text("拷贝"), #selector(NSText.copy(_:)), in: menu, key: Shortcut("c"))
        responder(L10n.text("粘贴"), #selector(NSText.paste(_:)), in: menu, key: Shortcut("v"))
        responder(L10n.text("删除"), #selector(NSText.delete(_:)), in: menu)
        responder(L10n.text("全选"), #selector(NSResponder.selectAll(_:)), in: menu, key: Shortcut("a"))
        menu.addItem(.separator())
        command(.find, in: menu, state: {
            State(enabled: $0.window != nil || NSApp.target(forAction: #selector(NSResponder.performTextFinderAction(_:))) != nil)
        }) { context in
            if let window = context.window { window.find(in: context.key, tab: context.tab ?? window.commandTab) }
            else {
                let find = NSMenuItem()
                find.tag = NSTextFinder.Action.showFindInterface.rawValue
                NSApp.sendAction(#selector(NSResponder.performTextFinderAction(_:)), to: nil, from: find)
            }
        }
    }

    private func viewMenu(_ menu: NSMenu) {
        command(.commandPalette, in: menu)
        menu.addItem(.separator())
        for (command, side, show, hide) in [
            (ShortcutCommand.leftArea, DockSide.left, L10n.text("显示左侧区域"), L10n.text("隐藏左侧区域")),
            (.rightArea, .right, L10n.text("显示右侧区域"), L10n.text("隐藏右侧区域")),
            (.bottomArea, .bottom, L10n.text("显示底部区域"), L10n.text("隐藏底部区域")),
        ] {
            self.command(command, in: menu, state: { context in
                let shown = context.window?.tools.isOpen(side) == true
                return State(enabled: context.window != nil, title: shown ? hide : show)
            })
        }
        command(.editorOnly, in: menu, state: {
            State(enabled: $0.window != nil, title: $0.window?.tools.isEditorOnly == true ? L10n.text("恢复停靠区域") : L10n.text("只显示编辑区"))
        })
        menu.addItem(.separator())
        command(.focusTranscript, in: menu)
        for kind in ToolWindowKind.allCases {
            let shortcut = ShortcutCommand.tool(kind)
            command(shortcut, in: menu, state: { context in
                guard let window = context.window else { return State(enabled: false, title: shortcut.title) }
                let title = kind == .composer ? shortcut.title : (window.shows(kind) ? L10n.text("隐藏{value}", kind.title) : L10n.text("显示{value}", kind.title))
                return State(enabled: window.canPerform(shortcut), title: title,
                             help: kind == .outline ? window.outlineDisabledReason : nil)
            })
        }
        menu.addItem(.separator())
        for kind in ToolWindowKind.allCases {
            let placement = addMenu(L10n.text("{value}位置", kind.title), to: menu)
            for choice in ToolChoice.all(for: kind) {
                add(choice.title, to: placement, state: {
                    State(enabled: $0.window != nil, checked: $0.window?.choice(for: kind) == choice.choice)
                }) { $0.window?.choose(choice.choice, for: kind) }
            }
        }
        menu.addItem(.separator())
        for zoom in ShortcutCommand.zoomCommands {
            command(zoom, in: menu, state: { _ in State(enabled: zoom.canPerformZoom) }) { _ in zoom.performZoom() }
        }
        menu.addItem(.separator())
        responder(L10n.text("显示／隐藏边栏"), #selector(NSSplitViewController.toggleSidebar(_:)), in: menu,
                  key: Shortcut("s", [.command, .control]))
        responder(L10n.text("显示／隐藏工具栏"), #selector(NSWindow.toggleToolbarShown(_:)), in: menu)
        responder(L10n.text("自定工具栏…"), #selector(NSWindow.runToolbarCustomizationPalette(_:)), in: menu)
        responder(L10n.text("进入／退出全屏幕"), #selector(NSWindow.toggleFullScreen(_:)), in: menu,
                  key: Shortcut("f", [.command, .control]))
    }

    private func populateConversationMenu(_ menu: NSMenu) {
        sendItem = add(L10n.text("发送消息"), to: menu, state: { context in
            let submission = context.input?.submission(for: .menu)
            return State(enabled: submission?.canSubmitDraft == true, title: submission?.action == .queue ? L10n.text("排队") : L10n.text("发送消息"))
        }) { $0.window?.send() }
        add(L10n.text("忽略每日上限并发送"), to: menu, state: { context in
            guard let input = context.input, input.offersDailyException else { return State(enabled: false, hidden: true) }
            let submission = input.submission(for: .menu)
            return State(enabled: submission.canSubmitDraft,
                         title: submission.action == .queue ? L10n.text("忽略每日上限并排队") : L10n.text("忽略每日上限并发送"))
        }) { $0.input?.send(ignoreDailyLimit: true) }
        steerItem = add(L10n.text("插入本轮"), to: menu, state: {
            State(enabled: $0.input?.canSteer(attachments: .cached) == true)
        }) { $0.input?.steer() }
        command(.continueTurn, in: menu, state: {
            State(enabled: $0.input?.submission(for: .menu).canResume == true)
        })
        for shortcut in [ShortcutCommand.compactContext, .sideChat, .attach] { command(shortcut, in: menu) }
        let drafts = addMenu(L10n.text("草稿"), to: menu)
        draftMenu = drafts
        add(L10n.text("新建草稿"), to: drafts, state: { State(enabled: $0.input?.store.isSideChat == false) }) {
            if let tab = $0.tab { $0.window?.newComposerDraft(for: tab) }
        }
        add(L10n.text("通过 MCP 共享…"), to: menu, state: {
            let sharing = DeviceHub.shared?.mcpSessionSharing
            let visible = $0.share != nil && sharing?.enabled == true
            return State(enabled: visible && sharing?.busy == false, hidden: !visible)
        }) { $0.window?.mcpShareTarget = $0.share }
        add(L10n.text("分享到 HAPI…"), to: menu, state: { State(enabled: $0.share != nil, hidden: $0.share == nil) }) {
            $0.window?.hapiShareTarget = $0.share
        }
        menu.addItem(.separator())
        for shortcut in [ShortcutCommand.chooseRuntime, .chooseModel, .chooseEffort, .choosePermission, .chooseWorkingDirectory] {
            command(shortcut, in: menu)
        }
        menu.addItem(.separator())
        for shortcut in [ShortcutCommand.back, .forward, .nextAttention] { command(shortcut, in: menu) }
        command(.reload, in: menu, state: {
            State(enabled: $0.window?.canPerform(.reload) == true, help: $0.store?.reloadDisabledReason)
        })
        menu.addItem(.separator())
        command(.stop, in: menu, state: {
            State(enabled: $0.window?.canPerform(.stop) == true, title: $0.store?.stopTitle ?? L10n.text("停止"), help: $0.store?.stopHelp)
        })
        command(.stopSubAgents, in: menu)
        add(L10n.text("释放会话控制权"), to: menu, state: { context in
            guard let command = context.store?.controlCommand else { return State(enabled: false, hidden: true) }
            return State(enabled: command.enabled, title: context.store?.activeTakeover != nil ? L10n.text("正在接管…") : command.title)
        }) { context in
            guard let store = context.store, let command = store.controlCommand else { return }
            store.changeControl(command, in: context.key)
        }
        menu.addItem(.separator())
        conversationManagement(in: menu)
    }

    private func conversationManagement(in menu: NSMenu) {
        add(L10n.text("从最近完成的轮次创建分叉…"), to: menu, state: { State(enabled: $0.forkPoint != nil) }) {
            $0.tab?.forkMessageID = $0.forkPoint
        }
        for action: ConversationMenuAction in [.rename, .archive, .markRead, .delete] {
            let resolve: (Context) -> ConversationMenu.Operation? = { context in
                guard let store = context.store,
                      let value = action == .markRead ? store.displayedReadTarget : context.conversation else { return nil }
                let target: ConversationMenu.Target = (store, value)
                return ConversationMenu.operations([target]).first { $0.action == action }
            }
            add(ConversationMenu.title(action), to: menu, state: { context in
                guard let operation = resolve(context) else { return State(enabled: false) }
                return State(enabled: operation.blocked == nil, help: ConversationMenu.help(operation.blocked))
            }) { context in
                guard let operation = resolve(context), let window = context.window else { return }
                ConversationMenu.perform(operation, in: window)
            }
        }
    }

    private func updateDrafts(in menu: NSMenu, context: Context) {
        for item in draftItems {
            entries[item] = nil
            menu.removeItem(item)
        }
        draftItems = []
        guard let window = context.window, let input = context.input, !input.store.isSideChat else { return }
        let alternatives = input.draftAlternatives
        guard !alternatives.isEmpty else { return }
        let separator = NSMenuItem.separator()
        menu.addItem(separator)
        draftItems.append(separator)
        for alternative in alternatives {
            let item = add(composerDraftLabel(alternative), to: menu, state: { [weak window, weak tab = input.tab] in
                State(enabled: window != nil && tab != nil && $0.window === window && $0.tab === tab)
            }) { context in
                if let tab = context.tab { context.window?.selectComposerDraft(alternative, for: tab) }
            }
            draftItems.append(item)
        }
    }

    private func windowMenu(_ menu: NSMenu) {
        responder(L10n.text("最小化"), #selector(NSWindow.performMiniaturize(_:)), in: menu, key: Shortcut("m"))
        responder(L10n.text("缩放"), #selector(NSWindow.performZoom(_:)), in: menu)
        responder(L10n.text("全部移到前面"), #selector(NSApplication.arrangeInFront(_:)), in: menu, target: NSApp)
        menu.addItem(.separator())
        add(L10n.text("保存窗口"), to: menu, state: { State(enabled: $0.window?.kind == .workspace) }) { context in
            guard let model = context.window else { return }
            if model.namedWindow == nil { WorkspaceWindows.shared.editName(of: model, asCopy: false) }
            else { model.persistWorkspace() }
        }
        add(L10n.text("窗口另存为…"), to: menu, state: { State(enabled: $0.window?.kind == .workspace) }) { context in
            if let model = context.window { WorkspaceWindows.shared.editName(of: model, asCopy: true) }
        }
        add(L10n.text("重命名窗口"), to: menu, state: { State(enabled: $0.window?.namedWindow != nil) }) { context in
            if let model = context.window { WorkspaceWindows.shared.editName(of: model, asCopy: false) }
        }
        savedWindowsMenu = addMenu(L10n.text("已保存的窗口"), to: menu)
        menu.addItem(.separator())
        for shortcut in [ShortcutCommand.splitRight, .splitDown, .closeSplit] {
            command(shortcut, in: menu)
        }
        menu.addItem(.separator())
        command(.nextPane, in: menu)
        command(.previousPane, in: menu)
        menu.addItem(.separator())
        let tabs = addMenu(L10n.text("转到组内标签页"), to: menu)
        for (index, shortcut) in ShortcutCommand.numberedTabs.enumerated() {
            command(shortcut, in: tabs, title: L10n.text("第 {value} 个标签页", String(index + 1)))
        }
        command(.nextTab, in: menu)
        command(.previousTab, in: menu)
        command(.moveTabToNewWindow, in: menu)
        menu.addItem(.separator())
        command(.keepInFront, in: menu, state: { _ in
            let pinning = WindowPinning.shared
            pinning.refresh()
            return State(enabled: pinning.canPin, checked: pinning.keyWindowPinned)
        }) { context in WindowPinning.shared.toggle(window: context.key) }
        menu.addItem(.separator())
        for kind in [AuxiliaryWindows.Kind.analytics, .resourceLibrary, .problems, .scheduledTasks, .archivedConversations] {
            if kind == .problems {
                command(.problems, in: menu, state: { _ in State(enabled: true) }) { [auxiliary] _ in auxiliary.showProblems() }
            } else {
                add(kind.title, to: menu) { [auxiliary] _ in auxiliary.show(kind) }
            }
        }
    }

    private static func showAbout() {
        guard NSApp.activationPolicy() != .prohibited else { return }
        var options: [NSApplication.AboutPanelOptionKey: Any] = [:]
        let version = Bundle.main.object(forInfoDictionaryKey: "VeluneDisplayVersion") as? String
        if let version { options[.applicationVersion] = version }
        let project = URL(string: "https://github.com/QuantumNous/new-api")!
        let tag = "v\(version ?? "")"
        let source = URL(string: "https://github.com/xiaoland/velune/releases/download/\(tag)/velune-\(tag)-source.tar.gz")!
        let credits = NSMutableAttributedString(string: [
            L10n.text("Velune 使用 New API RelayKit 进行协议转换。"),
            "Frontend design and development by New API contributors.",
            project.absoluteString,
            L10n.text("对应源码归档：{value}", source.absoluteString),
        ].joined(separator: "\n\n"))
        for url in [project, source] {
            credits.addAttribute(.link, value: url, range: (credits.string as NSString).range(of: url.absoluteString))
        }
        credits.addAttribute(.font, value: AppearancePreferences.shared.values.uiFont(size: 12), range: NSRange(location: 0, length: credits.length))
        options[.credits] = credits
        NSApp.orderFrontStandardAboutPanel(options: options)
    }
}
