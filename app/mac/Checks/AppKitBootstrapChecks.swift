#if VELUNE_DEV_CHECKS
import AppKit
import Carbon.HIToolbox
import VeluneBindings

@MainActor func appKitBootstrapChecks() {
    func require(_ condition: @autoclosure () -> Bool, _ message: String) {
        guard condition() else {
            FileHandle.standardError.write(Data("FAIL AppKit bootstrap: \(message)\n".utf8))
            exit(1)
        }
    }

    func stage(_ name: String) {
        FileHandle.standardError.write(Data("AppKit bootstrap: \(name)\n".utf8))
    }

    stage("menus")
    let main = NSApp.mainMenu!
    func allItems(in menu: NSMenu? = nil) -> [NSMenuItem] {
        (menu ?? main).items.flatMap { item in [item] + (item.submenu.map { allItems(in: $0) } ?? []) }
    }
    func updateMenus() {
        for menu in allItems().compactMap(\.submenu) where menu.delegate is ApplicationMenus {
            menu.delegate?.menuNeedsUpdate?(menu)
            menu.update()
        }
    }
    func command(_ command: ShortcutCommand) -> NSMenuItem {
        allItems().first { $0.identifier?.rawValue == command.rawValue }!
    }
    func named(_ title: String) -> NSMenuItem {
        guard let item = allItems().first(where: { $0.title == title }) else {
            fatalError("Missing menu item \(title)")
        }
        return item
    }
    func shortcuts(_ shortcut: Shortcut) -> [NSMenuItem] {
        allItems().filter { $0.keyEquivalent == shortcut.appKitKey && $0.keyEquivalentModifierMask == shortcut.appKitModifiers }
    }
    func invoke(_ item: NSMenuItem) {
        let menu = item.menu!
        menu.update()
        require(item.isEnabled, "disabled command \(item.title)")
        menu.performActionForItem(at: menu.index(of: item))
    }
    func background() {
        let presented = NSApp.windows.filter { $0.isVisible || $0.isKeyWindow }.map { String(describing: type(of: $0)) }
        require(Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true
                && NSApp.activationPolicy() == .prohibited && !NSApp.isActive
                && presented.isEmpty, "check presented a window \(presented), active=\(NSApp.isActive)")
    }

    background()
    updateMenus()
    let defaults = UserDefaults.standard
    let language = defaults.string(forKey: "checkExpectedLanguage") ?? defaults.stringArray(forKey: "AppleLanguages")?.first
    let expectedMenus: [String]
    switch language {
    case "zh-TW": expectedMenus = ["Velune", "檔案", "編輯", "顯示", "對話", "視窗", "輔助說明"]
    case "en-US": expectedMenus = ["Velune", "File", "Edit", "View", "Conversations", "Window", "Help"]
    default: expectedMenus = ["Velune", "文件", "编辑", "显示", "会话", "窗口", "帮助"]
    }
    let diagnostic = "无法读取图片 {1}.png：{0}"
    let expectedError: String
    switch language {
    case "zh-TW": expectedError = "無法讀取圖片 {1}.png：{0}"
    case "en-US": expectedError = "Couldn’t read image {1}.png: {0}"
    default: expectedError = diagnostic
    }
    require(L10n.diagnostic(diagnostic) == expectedError, "formatted diagnostic or literal braces")
    require(L10n.diagnostic("external: " + diagnostic) == "external: " + diagnostic, "partial diagnostic match")
    require(L10n.text("{0}（{1}）", "{1}", 2) == (language == "en-US" ? "{1} (2)" : "{1}（2）"),
            "argument containing a placeholder was interpolated twice")
    let menuTitles = main.items.compactMap { $0.submenu?.title }
    require(menuTitles == expectedMenus, "main menu titles: \(menuTitles), expected \(expectedMenus)")
    require(NSApp.windowsMenu === named(L10n.text("窗口")).submenu && NSApp.servicesMenu === named(L10n.text("服务")).submenu
            && NSApp.helpMenu === named(L10n.text("帮助")).submenu, "AppKit menu registration")
    let keys = allItems().filter { !$0.keyEquivalent.isEmpty }
    let collisions = Dictionary(grouping: keys, by: { "\($0.keyEquivalent):\($0.keyEquivalentModifierMask.rawValue)" }).values.filter { items in
        guard items.count > 1 else { return false }
        // AppKit can insert the same system command (e.g. Dictation) in multiple menus.
        // Always report duplicates involving our own commands or different responder actions.
        let first = items[0]
        return items.contains { item in
            item.target is ApplicationMenus || item.action != first.action || item.title != first.title
        }
    }
    require(collisions.isEmpty, "duplicate shortcuts \(collisions.map { $0.map(\.title) })")
    let windowMenu = NSApp.windowsMenu!
    for navigation in [ShortcutCommand.nextPane, .previousPane, .nextTab, .previousTab] {
        require(command(navigation).menu === windowMenu, "\(navigation) outside Window menu")
    }
    let numberedTabs = named(L10n.text("转到组内标签页")).submenu!
    require(numberedTabs.supermenu === windowMenu, "numbered tabs outside Window menu")
    for navigation in ShortcutCommand.numberedTabs {
        require(command(navigation).menu === numberedTabs && shortcuts(navigation.standard!) == [command(navigation)],
                "incorrect numbered tab destination or shortcut for \(navigation)")
    }
    let edit = named(L10n.text("编辑")).submenu!
    require(["undo:", "redo:", "cut:", "copy:", "paste:", "selectAll:"].allSatisfy { selector in
        edit.items.contains { $0.action == NSSelectorFromString(selector) && $0.target == nil }
    }, "Edit actions must use the responder chain")
    require(command(.newWindow).isEnabled && command(.newConversationWindow).isEnabled && named(L10n.text("设置…")).isEnabled,
            "global commands in a no-window state")
    require(!command(.newTab).isEnabled && !command(.leftArea).isEnabled && !command(.closeTab).isEnabled,
            "workspace commands in a no-window state")
    for kind in AuxiliaryWindows.Kind.allCases where kind != .settings {
        let entry = kind == .projectLibrary ? command(.newProject) : named(kind.title)
        require(entry.isEnabled, "global auxiliary action \(kind)")
    }

    stage("open workspaces")
    let windows = WorkspaceWindows.shared
    invoke(command(.newWindow))
    let first = windows.controllers[0]
    let second = windows.open(.workspace)!
    first.window?.contentView?.layoutSubtreeIfNeeded()
    second.window?.contentView?.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.03))
    let standard = Shortcut("s", [.command, .option])
    let custom = DevelopmentCheck.customSidebarShortcut
    let left = command(.leftArea)
    require(shortcuts(standard) == [left], "default left-area binding isn't unique")
    windows.setKeyWindowForCheck(first.window)
    first.model.split(.horizontal)
    updateMenus()
    require(command(.closeSplit).isEnabled && left.isEnabled, "split workspace command context")
    let split = first.model.focusedPaneID
    require(command(.nextPane).isEnabled && !command(.nextTab).isEnabled, "window navigation used the wrong pane")
    invoke(command(.nextPane))
    require(first.model.focusedPaneID != split, "Window menu did not switch panes")
    first.model.openInNewTab()
    updateMenus()
    require(command(.nextTab).isEnabled && command(.selectTab2).isEnabled && !command(.selectTab3).isEnabled,
            "tab navigation state did not follow the current group")
    invoke(command(.selectTab1))
    require(first.model.focusedPane.selectedID == first.model.focusedPane.tabs[0].id, "numbered menu command did not select the tab")
    let secondTab = ShortcutCommand.selectTab2.standard!
    let key = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: secondTab.appKitModifiers,
                              timestamp: 0, windowNumber: first.window!.windowNumber, context: nil,
                              characters: secondTab.appKitKey, charactersIgnoringModifiers: secondTab.appKitKey,
                              isARepeat: false, keyCode: UInt16(kVK_ANSI_2))!
    require(main.performKeyEquivalent(with: key) && first.model.focusedPane.selectedID == first.model.focusedPane.tabs[1].id,
            "numbered tab binding did not work through the native menu")
    stage("palette child window command routing")
    let originalTab = first.model.commandTab
    invoke(command(.commandPalette))
    let firstPanel = first.window!.childWindows!.compactMap { $0 as? ChildPanel }.first!
    windows.setKeyWindowForCheck(firstPanel)
    updateMenus()
    require(windows.commandKeyWindow === first.window && windows.commandTarget === first.model
            && first.model.commandTab === originalTab && command(.nextTab).isEnabled,
            "key palette must retain the original workspace and tab for menu validation")
    windows.setKeyWindowForCheck(second.window)
    invoke(command(.commandPalette))
    let secondPanel = second.window!.childWindows!.compactMap { $0 as? ChildPanel }.first!
    require(firstPanel.parent === first.window && secondPanel.parent === second.window, "each workspace owns its palette")
    windows.setKeyWindowForCheck(firstPanel)
    invoke(command(.commandPalette))
    require(first.model.palette == nil && firstPanel.parent == nil && second.model.palette == .commands,
            "the repeated shortcut must close only the key palette")
    windows.setKeyWindowForCheck(secondPanel)
    invoke(command(.commandPalette))
    require(second.model.palette == nil && secondPanel.parent == nil, "second workspace palette did not close")
    windows.setKeyWindowForCheck(first.window)
    invoke(command(.commandPalette))
    let menuPanel = first.window!.childWindows!.compactMap { $0 as? ChildPanel }.first!
    windows.setKeyWindowForCheck(menuPanel)
    invoke(command(.selectTab1))
    require(first.model.palette == nil && menuPanel.parent == nil
            && first.model.focusedPane.selectedID == first.model.focusedPane.tabs[0].id,
            "menu command issued while palette is key did not reach the original workspace")
    windows.setKeyWindowForCheck(first.window)
    invoke(command(.selectTab2))
    background()
    stage("outline and toolbar")
    let outline = command(.showOutline)
    let nativeToolbar = first.shell.toolbar.toolbar
    let outlineID = ConversationToolbar.Item.outline.identifier
    first.shell.toolbar.refresh()
    updateMenus()
    let outlineButton = nativeToolbar.items.first { $0.itemIdentifier == outlineID }?.view as? NSButton
    let outlineCommand = first.model.paletteItems(.commands).first { $0.id == ShortcutCommand.showOutline.rawValue }
    require(!outline.isEnabled && outline.toolTip != nil && outlineCommand?.enabled == false
            && outlineCommand?.help == outline.toolTip && outlineButton?.isEnabled != true,
            "empty conversation must disable the built-in outline in the toolbar, menu and palette")
    first.model.toggle(.outline)
    require(!first.model.showsOutline, "an unavailable outline opened through direct dispatch")
    first.model.outlinePopover = true
    updateMenus()
    invoke(outline)
    require(!first.model.outlinePopover, "an open outline must remain dismissible after its rows disappear")
    first.model.focused.store.historyWindow = .ready("older-outline-fixture")
    first.shell.toolbar.refresh()
    updateMenus()
    require(outline.isEnabled && outlineButton?.isEnabled == true
            && first.model.paletteItems(.commands).first(where: { $0.id == ShortcutCommand.showOutline.rawValue })?.enabled == true,
            "older history must enable the outline even before any user rows are loaded")
    first.model.focused.store.historyWindow = nil
    let savedItems = nativeToolbar.itemIdentifiers
    let autosaves = nativeToolbar.autosavesConfiguration
    nativeToolbar.autosavesConfiguration = false
    nativeToolbar.itemIdentifiers = savedItems.filter { $0 != outlineID }
    first.window?.contentView?.layoutSubtreeIfNeeded()
    let paneAnchor = first.model.view(of: first.model.focusedPaneID)
    require(paneAnchor != nil && first.shell.toolbar.popoverAnchor(.outline) === paneAnchor,
            "removing the outline button must leave the focused pane as a popover anchor")
    nativeToolbar.itemIdentifiers = savedItems.filter { $0 != ConversationToolbar.Item.subAgents.identifier
        && $0 != ConversationToolbar.Item.backgroundTasks.identifier }
    first.window?.contentView?.layoutSubtreeIfNeeded()
    for kind in [ConversationToolbar.Item.subAgents, .backgroundTasks] {
        require(first.shell.toolbar.popoverAnchor(kind) === paneAnchor, "工具栏没有可见按钮时弹出内容仍须有落点")
    }
    nativeToolbar.itemIdentifiers = savedItems
    nativeToolbar.autosavesConfiguration = autosaves
    invoke(left)
    require(!first.model.tools.isOpen(.left) && second.model.tools.isOpen(.left), "left area routed to wrong workspace")

    stage("menu tracking")
    let view = left.menu!
    view.delegate?.menuNeedsUpdate?(view)
    view.update()
    let trackedTitle = left.title
    view.delegate?.menuWillOpen?(view)
    windows.setKeyWindowForCheck(second.window)
    let preferences = KeyboardShortcutSettings.shared
    preferences.set(custom, for: .leftArea)
    view.delegate?.menuNeedsUpdate?(view)
    require(left.title == trackedTitle && shortcuts(standard) == [left], "open menu changed during tracking")
    view.delegate?.menuDidClose?(view)
    updateMenus()
    require(shortcuts(standard).isEmpty && shortcuts(custom) == [left] && command(.leftArea) === left,
            "shortcut update replaced the item or left an old binding")
    RunLoop.main.run(until: Date().addingTimeInterval(0.02))
    preferences.reset(.leftArea)
    require(shortcuts(standard) == [left], "closed menu binding did not update immediately")
    require(!command(.closeSplit).isEnabled && left.title == L10n.text("隐藏左侧区域"),
            "menu did not follow new workspace: split=\(command(.closeSplit).isEnabled), left=\(left.title)")
    invoke(left)
    require(!second.model.tools.isOpen(.left), "second workspace left area did not toggle")

    let tool = ToolWindow(kind: .list, model: first.model)
    windows.setKeyWindowForCheck(tool)
    updateMenus()
    require(command(.closeSplit).isEnabled && windows.commandTarget === first.model, "detached tool lost its workspace")
    windows.setKeyWindowForCheck(second.window)
    tool.close()

    stage("protected editor")
    let store = first.model.application
    store.start()
    guard let conversation = store.conversations.first(where: { $0.id != second.model.focused.store.loadedConversationID }) else {
        require(false, "preview has no conversation for background title check")
        exit(1)
    }
    windows.setKeyWindowForCheck(first.window)
    first.model.renameTarget = .init(conversation: conversation, device: store)
    updateMenus()
    require(!command(.closeTab).isEnabled && command(.closeTab).toolTip != nil,
            "rename sheet must protect the underlying tab from the close shortcut")
    // Host the editor in the hidden key window while its workspace close action is blocked.
    // Beginning an actual sheet would present a window in this background-only check.
    let source = first.model.focused
    let message = store.previewSnapshots["sample-0"]!.messages.first { $0.role == .user }!
    let session = MessageEditingSession(source: .fixture(device: store, snapshot: store.previewSnapshots["sample-0"]!,
        message: message), presentation: .sheet)
    session.onClose = { [weak source] in source?.finishMessageEditing() }
    source.editing = session
    let original = session.editor.savedDraft
    let unsaved = AuxiliaryWindows.shared.unsavedChangesOnQuit
    require(!session.hasUnsavedChanges, "unchanged message editor should not prevent quit")
    session.editor.restoreSavedDraft(.init(text: original.text + " edited", attachments: original.attachments))
    require(session.hasUnsavedChanges && AuxiliaryWindows.shared.unsavedChangesOnQuit.count == unsaved.count + 1,
            "modified message editor must participate in quit confirmation")
    session.editor.restoreSavedDraft(original)
    require(!session.hasUnsavedChanges && AuxiliaryWindows.shared.unsavedChangesOnQuit == unsaved,
            "reverted message edit should not prevent quit")
    let editor = session.editorController(window: first.model, source: source)
    first.window?.contentView?.addSubview(editor.view)
    updateMenus()
    invoke(command(.closeTab))
    editor.view.removeFromSuperview()
    require(source.editing == nil && first.model.focused === source && first.model.renameTarget != nil,
            "closing a message editor must leave the underlying tab and unrelated sheet request intact")
    first.model.renameTarget = nil
    first.model.deleteTargets = [.init(conversation: conversation, device: store)]
    updateMenus()
    require(!command(.closeTab).isEnabled, "delete confirmation must protect the underlying tab")
    first.model.deleteTargets = []
    updateMenus()
    require(command(.closeTab).isEnabled, "close command did not recover after sheet cancellation")
    windows.setKeyWindowForCheck(second.window)
    first.model.focused.store.openLinkedConversation(id: conversation.id)
    let title = "Wave 0 background title"
    first.model.focused.store.renameConversation(conversation, title: title)
    let deadline = Date().addingTimeInterval(3)
    while first.window?.title != title && Date() < deadline {
        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
    }
    require(first.window?.title == title && second.window?.title != title
            && windows.commandTarget === second.model, "background title or command target did not update independently")

    stage("settings")
    let auxiliary = AuxiliaryWindows.shared
    let selection = UUID().uuidString
    let settings = auxiliary.showSettings(tab: .runtimes, peer: "wave-0-peer")!
    require(auxiliary.settings.tab == .runtimes && auxiliary.settings.catalogPeerID == "wave-0-peer", "settings tab/peer route")
    for tab in [SettingsTab.runtimes, .providers] {
        guard let controller = auxiliary.showSettings(tab: tab) as? SettingsWindowController,
              let page = controller.currentPage, let window = controller.window else {
            require(false, "missing settings page")
            return
        }
        Wave4SettingsCheck.settle(window)
        Wave4SettingsCheck.checkListActions(page.view)
    }
    guard let settingsController = auxiliary.showSettings(tab: .conversation) as? SettingsWindowController,
          let page = settingsController.currentPage as? ConversationSettingsController else {
        require(false, "conversation settings route")
        return
    }
    Wave4SettingsCheck.checkConversationPickers(page)
    if let next = defaults.string(forKey: "checkSelectLanguage") {
        guard let general = (auxiliary.showSettings(tab: .general) as? SettingsWindowController)?.currentPage,
              let picker = Wave4SettingsCheck.descendants(general.view).first(where: {
                  $0.identifier?.rawValue == "settings.language"
              }) as? NSPopUpButton,
              let index = InterfaceLanguage.allCases.firstIndex(where: { $0.rawValue == next }) else {
            require(false, "missing language picker or choice")
            return
        }
        require(picker.itemTitles == [L10n.text("跟随系统"), "简体中文", "繁體中文（台灣）", "English"],
                "language choices must be recognizable in every locale")
        require(picker.titleOfSelectedItem == L10n.language.title, "saved preference missing from General")
        picker.selectItem(at: index)
        Wave4SettingsCheck.performAction(picker, description: "切换界面语言")
        require(InterfaceLanguage.saved.rawValue == next && L10n.text("文件") == expectedMenus[1],
                "the new language must be saved without mixing languages in open windows")
        require(Wave4SettingsCheck.descendants(general.view).contains {
            $0.identifier?.rawValue == "settings.language.restart" && !$0.isHidden
        }, "missing language restart notice")
        defaults.synchronize()
    }
    require(auxiliary.showSettings(tab: .environments, peer: "other-peer") === settings
            && auxiliary.settings.catalogPeerID == "other-peer" && auxiliary.settings.tab == .environments, "settings route reuse")
    let problems = auxiliary.showProblems(selection: selection)
    require(problems != nil && auxiliary.problems.id == selection, "problem selection route")
    let library = auxiliary.showResourceLibrary(runtime: "wave-0-runtime", on: store)
    let libraryPage = library?.window?.contentViewController as? ResourceLibraryWindowController
    require(libraryPage != nil && auxiliary.controllerForCheck(.resourceLibrary) === library,
            "从代理进入时应复用同一个资源库窗口")
    for kind in AuxiliaryWindows.Kind.allCases {
        stage("auxiliary \(kind)")
        let controller = auxiliary.show(kind)!
        guard let window = controller.window else { require(false, "missing auxiliary window \(kind)"); return }
        let size = window.contentMinSize
        require(size.width >= kind.sizes.minimum.width && size.height >= kind.sizes.minimum.height,
                "auxiliary minimum \(kind): expected \(kind.sizes.minimum), got \(size)")
        let expectedTitle = kind == .settings ? SettingsTab.environments.title : kind.title
        require(window.title == expectedTitle && window.contentViewController != nil
                && window.frameAutosaveName == "velune.\(kind.rawValue)" && auxiliary.show(kind) === controller,
                "auxiliary window configuration/reuse \(kind): title=\(window.title), autosave=\(window.frameAutosaveName)")
        let opensFromCommand = kind == .settings || kind == .projectLibrary
        if opensFromCommand {
            require(!window.isRestorable, "window should open from its command \(kind)")
        } else {
            require(window.isRestorable && window.restorationClass == AuxiliaryWindowRestoration.self,
                    "auxiliary window did not register restoration \(kind)")
        }
        window.contentView?.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        if kind == .analytics {
            let analytics = controller as? AnalyticsWindowController
            require(analytics?.analyticsNavigation === window.contentViewController
                    && analytics?.analyticsNavigation.current is UsageViewController,
                    "analytics auxiliary window did not mount its native usage page")
        } else if kind == .projectLibrary {
            require(window.contentViewController is ProjectLibraryController, "missing project library editor")
        } else if kind != .settings {
            let deadline = Date().addingTimeInterval(2)
            while window.toolbar?.items.isEmpty != false && Date() < deadline {
                RunLoop.main.run(until: Date().addingTimeInterval(0.02))
            }
            require(window.toolbar?.items.isEmpty == false, "missing auxiliary toolbar \(kind)")
        }
        if kind == .scheduledTasks {
            let before = auxiliary.unsavedChangesOnQuit
            guard let add = window.toolbar?.items.first(where: { $0.itemIdentifier.rawValue == "new" })?.view as? NSPopUpButton,
                  let create = add.menu?.item(withTitle: L10n.text("新建任务") + "…") else {
                require(false, "missing scheduled task creation command")
                return
            }
            // Clicking the pull-down itself enters a tracking loop in a headless process.
            invoke(create)
            guard let tasks = window.contentViewController?.children.compactMap({ $0 as? ScheduledTasksWindowController }).first,
                  let draft = tasks.children.compactMap({ $0 as? ScheduledTaskEditor }).first else {
                require(false, "new task did not open the editor")
                return
            }
            require(auxiliary.unsavedChangesOnQuit == before, "untouched task should not prompt on quit")
            draft.enableOnSave(true)
            require(auxiliary.unsavedChangesOnQuit.count == before.count + 1 &&
                    (controller as? AuxiliaryWindowController)?.windowShouldClose(window) == false,
                    "closing the window and quitting must both protect the unsaved task")
            draft.enableOnSave(false)
            require(auxiliary.unsavedChangesOnQuit == before, "reverted task still prompts on quit")
        }
        windows.setKeyWindowForCheck(window)
        updateMenus()
        require(!left.isEnabled && command(.newWindow).isEnabled, "auxiliary window inherited workspace commands")
        window.close()
        require(auxiliary.controllerForCheck(kind) == nil, "auxiliary close cleanup \(kind)")
        if !opensFromCommand {
            let archive = NSKeyedArchiver(requiringSecureCoding: true)
            let state = try! NSKeyedUnarchiver(forReadingFrom: archive.encodedData)
            AuxiliaryWindowRestoration.restoreWindow(withIdentifier: kind.windowIdentifier, state: state) { restored, error in
                require(error == nil && restored != nil && restored !== window && auxiliary.show(kind)?.window === restored,
                        "auxiliary restoration failed to reuse the command's controller \(kind)")
                restored?.close()
            }
        }
    }
    stage("close and relaunch")
    first.window?.close()
    windows.setKeyWindowForCheck(second.window)
    second.window?.close()
    updateMenus()
    require(windows.controllers.isEmpty && windows.commandTarget == nil && !left.isEnabled, "closed workspace target retained")
    windows.setKeyWindowForCheck(nil)
    windows.finishLaunching()
    windows.finishLaunching()
    require(windows.controllers.count == 1, "launch fallback didn't create exactly one workspace")
    windows.controllers.first?.window?.close()
    background()
    print("PASS AppKit bootstrap: native menus, stable shortcuts, no-window actions, workspace routing/title, and six unique auxiliary controllers")
    exit(0)
}
#endif
