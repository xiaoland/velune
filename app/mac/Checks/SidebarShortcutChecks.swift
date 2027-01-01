#if VELUNE_DEV_CHECKS
import AppKit
import Carbon.HIToolbox

@MainActor func sidebarShortcutChecks() {
    func require(_ condition: @autoclosure () -> Bool, _ message: String) {
        guard condition() else {
            FileHandle.standardError.write(Data("FAIL sidebar shortcut: \(message)\n".utf8))
            exit(1)
        }
    }
    func runUntil(_ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(2)
        while !condition() && Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive
                && NSApp.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow }, "后台检查取得了前台焦点")
    }
    func items(in menu: NSMenu) -> [NSMenuItem] {
        menu.items.flatMap { [$0] + ($0.submenu.map(items(in:)) ?? []) }
    }
    func matching(_ key: String, _ modifiers: NSEvent.ModifierFlags) -> [NSMenuItem] {
        guard let menu = NSApp.mainMenu else { return [] }
        for item in menu.items { item.submenu?.update() }
        return items(in: menu).filter {
            $0.keyEquivalent.lowercased() == key && $0.keyEquivalentModifierMask == modifiers
        }
    }
    func invoke(_ item: NSMenuItem) {
        guard let menu = item.menu else { require(false, "命令未安装到主菜单"); return }
        menu.update()
        require(item.isEnabled, "工作区命令不可用")
        menu.performActionForItem(at: menu.index(of: item))
    }

    // 真实按键：经 NSEvent 走主菜单的快捷键派发（匹配键值、修饰键和启用状态），而不是直接调用菜单动作。
    func press(_ key: String, _ modifiers: NSEvent.ModifierFlags, code: Int, window: NSWindow?) -> Bool {
        guard let menu = NSApp.mainMenu, let event = NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
            windowNumber: window?.windowNumber ?? 0, context: nil, characters: key,
            charactersIgnoringModifiers: key, isARepeat: false, keyCode: UInt16(code)) else { return false }
        for item in menu.items { item.submenu?.update() }
        return menu.performKeyEquivalent(with: event)
    }

    let windows = WorkspaceWindows.shared
    let controller = windows.open(.workspace)!
    windows.setKeyWindowForCheck(controller.window)
    let settings = KeyboardShortcutSettings.shared
    let standard = Shortcut("s", [.command, .option])
    let custom = DevelopmentCheck.usesCustomSidebarShortcut
    if custom { settings.set(DevelopmentCheck.customSidebarShortcut, for: .leftArea) }
    let binding = custom ? DevelopmentCheck.customSidebarShortcut : standard
    let modifiers: NSEvent.ModifierFlags = custom ? [.option, .control] : [.command, .option]
    require(settings.shortcut(.leftArea) == binding && settings.holder(of: binding, except: .leftArea) == nil,
            "快捷键设置缺少预期的绑定或存在冲突")
    require(settings.help("侧栏", .leftArea) == "侧栏（\(binding.title)）", "按钮提示未使用当前快捷键")
    guard let model = WorkspaceWindows.shared.commandTarget else {
        require(false, "后台菜单缺少工作区目标"); return
    }
    runUntil { matching("s", modifiers).count == 1 }
    let matches = matching("s", modifiers)
    require(matches.count == 1, "主菜单中的 \(binding.title) 数量为 \(matches.count)")
    let item = matches[0]
    require(item.identifier?.rawValue == ShortcutCommand.leftArea.rawValue && item.keyEquivalent == "s", "菜单命令名称或原始键值不正确")
    if custom { require(matching("s", [.command, .option]).isEmpty, "自定义快捷键后旧绑定仍在主菜单") }
    require(model.tools.isOpen(.left), "左栏起始状态不正确")
    invoke(item)
    require(!model.tools.isOpen(.left), "菜单命令未收起左栏")
    invoke(item)
    require(model.tools.isOpen(.left), "菜单命令未展开左栏")
    if !custom {
        let key = controller.window
        // 右区与底区没有别的入口可替代快捷键：默认绑定必须经真实按键开关各自的区域。
        for (side, text, mods, code) in [
            (DockSide.left, "s", standard.appKitModifiers, kVK_ANSI_S),
            (.right, "b", Shortcut("b", [.command, .option]).appKitModifiers, kVK_ANSI_B),
            (.bottom, "j", Shortcut("j").appKitModifiers, kVK_ANSI_J),
        ] {
            let before = model.tools.isOpen(side)
            require(press(text, mods, code: code, window: key), "按键 \(text) 没有被主菜单接收（\(side)）")
            require(model.tools.isOpen(side) != before, "真实按键未切换 \(side) 区")
            require(press(text, mods, code: code, window: key) && model.tools.isOpen(side) == before, "真实按键未还原 \(side) 区")
        }
    }
    print("PASS sidebar shortcut: unique \(binding.title) in NSApp.mainMenu, enabled, hide/show actions and settings help")
    exit(0)
}
#endif
