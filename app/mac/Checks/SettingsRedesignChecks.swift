#if VELUNE_DEV_CHECKS
import AppKit

@MainActor enum SettingsRedesignCheck {
    static func capture(_ window: NSWindow, to output: URL, as name: String, contrast: Bool = false) {
        let previous = window.appearance
        defer { window.appearance = previous }
        var themes: [(String, NSAppearance.Name)] = [("", .aqua), ("-dark", .darkAqua)]
        if contrast {
            themes += [("-contrast", .accessibilityHighContrastAqua), ("-dark-contrast", .accessibilityHighContrastDarkAqua)]
        }
        for (suffix, appearance) in themes {
            window.appearance = NSAppearance(named: appearance)
            Wave4SettingsCheck.settle(window)
            SettingsRowGeometryCheck.audit(window, page: name + suffix)
            window.effectiveAppearance.performAsCurrentDrawingAppearance {
                Wave4SettingsCheck.capture(window, to: output, as: name + suffix)
            }
        }
    }

    static func checkShortcutReset(_ view: NSView) {
        guard let window = view.window else { Wave4SettingsCheck.fail("快捷键页未装入设置窗口") }
        let settings = KeyboardShortcutSettings.shared
        let command = ShortcutCommand.newConversation
        func resetButtons() -> [NSButton] {
            nativeCheckViews(view).compactMap { $0 as? NSButton }.filter { $0.title == "恢复" && !$0.isHiddenOrHasHiddenAncestor }
        }
        Wave4SettingsCheck.settle(window)
        Wave4SettingsCheck.require(resetButtons().isEmpty, "未修改的快捷键不应逐行显示恢复操作")
        settings.set(nil, for: command)
        Wave4SettingsCheck.settle(window)
        let buttons = resetButtons()
        Wave4SettingsCheck.require(buttons.count == 1 && buttons[0].accessibilityLabel()?.contains(command.title) == true,
                                   "只为改过的快捷键提供恢复操作")
        nativeCheckClick(buttons.first)
        Wave4SettingsCheck.settle(window)
        Wave4SettingsCheck.require(resetButtons().isEmpty && settings.shortcut(command) == command.standard,
                                   "恢复默认后应收起恢复操作")
    }

    static func agentVariants(output: URL) {
        let defaults = AppearancePreferences.shared.values
        defer { AppearancePreferences.shared.values = defaults }
        AppearancePreferences.shared.values.ui = .standard
        AppearancePreferences.shared.values.zoomPercent = 100
        let store = DeviceStore.preview()
        let page = AgentSettingsController(store: store)
        let (view, window) = EnvironmentCheckUI.host(page, width: 720, height: 460)
        defer { window.close() }
        guard var sample = store.runtimeInstances.first else { Wave4SettingsCheck.fail("缺少长名称代理样本") }
        sample.name = "合成构建与回归验收代理 " + String(repeating: "Very Long Agent Name ", count: 6)
        store.replacePreviewAgent(sample)
        page.refresh(selecting: sample.id)
        capture(window, to: output, as: "settings-agent-long-minimum", contrast: true)
        Wave4SettingsCheck.require(nativeCheckText(in: view).contains(sample.name), "长名称的完整值应可访问")
        AppearancePreferences.shared.values.zoomPercent = 125
        Wave4SettingsCheck.settle(window)
        if let table = nativeCheckViews(view).compactMap({ $0 as? ToolTable }).first {
            Wave4SettingsCheck.require(table.rowHeight == 50, "125% 时侧栏行应随字号增高")
        }
        guard let title = nativeCheckViews(view).compactMap({ $0 as? NSTextField }).first(where: {
            $0.stringValue == sample.name && $0.accessibilityRole()?.rawValue == "AXHeading"
        }), let font = title.font else { Wave4SettingsCheck.fail("代理详情应提供完整标题") }
        Wave4SettingsCheck.require(title.frame.height < font.pointSize * 2 && title.toolTip == sample.name,
                                   "长名称不应挤占设置区，悬停仍可读全名")
        capture(window, to: output, as: "settings-agent-125")
        AppearancePreferences.shared.values.zoomPercent = 100
        for item in store.runtimeInstances { store.removePreviewAgent(item.id) }
        page.refresh()
        capture(window, to: output, as: "settings-agent-empty")
    }

    static func emptyEnvironments(output: URL) {
        let store = DeviceStore.preview()
        store.applyCatalog(ExecutionCatalog(environments: [], agents: [], agentTypes: [], isRemote: false))
        let directory = NetworkEnvironments(local: store, hub: nil)
        Wave4SettingsCheck.require(directory.groups.first?.subtitle == "暂无运行环境", "已读取的空目录不应在侧栏一直显示正在读取")
        let page = EnvironmentSettingsController(store: store)
        let (view, window) = EnvironmentCheckUI.host(page, width: 720, height: 460)
        defer { window.close() }
        capture(window, to: output, as: "settings-environments-empty")
        Wave4SettingsCheck.require(page.table.rows.isEmpty && nativeCheckText(in: view).contains("暂无运行环境"), "空环境目录应显示添加入口")
    }

    static func listBranch(_ window: NSWindow, table: NSTableView, at index: Int, setCollapsed: (Bool) -> Void) {
        guard let path = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] else { return }
        let output = URL(fileURLWithPath: path, isDirectory: true)
        guard let cell = table.view(atColumn: 0, row: index, makeIfNecessary: true) as? SessionListRowCell,
              let button = nativeCheckViews(cell).compactMap({ $0 as? NSButton }).first(where: {
                  $0.identifier?.rawValue == "conversation-list-branch"
              }) else { Wave4SettingsCheck.fail("缺少会话分支折叠按钮") }
        let responder = window.firstResponder
        defer {
            setCollapsed(true)
            window.makeFirstResponder(responder)
        }
        Wave4SettingsCheck.require(!button.isAccessibilityExpanded(), "收起的会话分支应公开折叠状态")
        capture(window, to: output, as: "session-list-branch-collapsed")
        cell.setHovered(true)
        capture(window, to: output, as: "session-list-branch-hover")
        cell.setHovered(false)
        Wave4SettingsCheck.require(button.acceptsFirstResponder && window.makeFirstResponder(button)
                                  && window.firstResponder === button, "分支按钮必须接收键盘焦点")
        capture(window, to: output, as: "session-list-branch-focus")
        window.makeFirstResponder(responder)
        setCollapsed(false)
        capture(window, to: output, as: "session-list-branch-expanded")
        let expandedCell = table.view(atColumn: 0, row: index, makeIfNecessary: true)
        Wave4SettingsCheck.require(expandedCell.map { nativeCheckViews($0).contains {
            ($0 as? NSButton)?.identifier?.rawValue == "conversation-list-branch" && $0.isAccessibilityExpanded()
        }} == true, "展开的会话分支应公开展开状态")
    }

    static func rowStates(output: URL) {
        let content = SettingsFormView()
        content.readOnlyValue("本机目录", "/tmp/example")
        let form = SettingsFormView(grouped: true)
        form.section("运行环境")
        var activations = 0
        let link = SettingsLink("程序", value: "/usr/bin/example") { activations += 1 }
        form.add(link)
        let group = form.disclosure("工作区", content: content, summary: "本机")
        let page = NSViewController()
        page.view = EnvironmentSurface()
        ToolUI.pin(SettingsControls.scroll(form, inset: 24), in: page.view)
        let (_, window) = EnvironmentCheckUI.host(page, width: 520, height: 245)
        defer { window.close() }
        Wave4SettingsCheck.settle(window)
        guard let disclosure = nativeCheckViews(form).compactMap({ $0 as? DisclosureRow }).first else {
            Wave4SettingsCheck.fail("缺少折叠行")
        }
        capture(window, to: output, as: "row-normal-disclosure-collapsed", contrast: true)
        link.setHoveredForCheck(true)
        disclosure.setHoveredForCheck(true)
        capture(window, to: output, as: "row-hover-disclosure-hover", contrast: true)
        link.highlight(true)
        capture(window, to: output, as: "row-pressed")
        link.highlight(false)
        link.setHoveredForCheck(false)
        disclosure.setHoveredForCheck(false)
        Wave4SettingsCheck.require(window.makeFirstResponder(disclosure) && window.firstResponder === disclosure, "折叠组应可获得键盘焦点")
        capture(window, to: output, as: "disclosure-focus")
        nativeCheckClick(disclosure)
        Wave4SettingsCheck.require(group.isExpanded && !content.isHiddenOrHasHiddenAncestor, "标题行应能展开内容")
        capture(window, to: output, as: "disclosure-expanded")
        Wave4SettingsCheck.require(window.makeFirstResponder(link) && window.firstResponder === link, "设置入口应可获得键盘焦点")
        capture(window, to: output, as: "row-focus")
        nativeCheckClick(link)
        link.isEnabled = false
        capture(window, to: output, as: "row-disabled")
        Wave4SettingsCheck.require(activations == 1 && !link.acceptsFirstResponder, "禁用行应退出键盘焦点顺序")
    }
}
#endif
