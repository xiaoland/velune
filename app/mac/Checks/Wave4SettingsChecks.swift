#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func wave4SettingsChecks() -> Never {
    Wave4SettingsCheck.run()
}

@MainActor enum Wave4SettingsCheck {
    static func run() -> Never {
        require(Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true, "设置验收需要后台专用应用")
        requireBackground()
        let context = MacExecutionContext.admitted
        guard let path = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] else {
            fail("缺少验收输出目录")
        }
        let output = URL(fileURLWithPath: path, isDirectory: true).resolvingSymlinksInPath()
        let root = output.deletingLastPathComponent()
        let temporaryDirectory = URL(fileURLWithPath: "/tmp", isDirectory: true).resolvingSymlinksInPath()
        let state = root.appendingPathComponent("state", isDirectory: true).resolvingSymlinksInPath()
        require(context.isDevelopment && root.deletingLastPathComponent().path == temporaryDirectory.path
                && root.lastPathComponent.hasPrefix("velune-native-composer-")
                && context.stateDirectory.resolvingSymlinksInPath().path == state.path,
                "设置验收需要运行器创建的独立状态目录")

        checkMixedRoute(output: output)
        let local = DeviceStore.preview()
        if let model = local.providers.first?.models.first {
            local.saveModelRoute(ModelRoute(recordKey: "synthetic-route", name: "示例模型路由", members: [model.recordKey],
                                            strategy: .order, weights: [:], sticky: true))
        }
        AppearancePreferences.shared.load(home: context.stateDirectory) { fail($0) }
        let peerID = "synthetic-settings-peer"
        let peer = DeviceStore.preview(peerID: peerID)
        let hub = installDevices(stateDirectory: context.stateDirectory, local: local, peerID: peerID, peer: peer)
        let windows = AuxiliaryWindows.shared
        windows.start(store: local)
        guard let controller = windows.showSettings() as? SettingsWindowController, let window = controller.window,
              let toolbar = window.toolbar else { fail("设置命令未创建原生工具栏窗口") }
        settle(window)
        let tabs: [(SettingsTab, String, NSViewController.Type)] = [
            (.general, "general", GeneralSettingsController.self),
            (.conversation, "conversation", ConversationSettingsController.self),
            (.shortcuts, "shortcuts", ShortcutRecorderController.self),
            (.providers, "providers", ProviderSettingsController.self),
            (.routes, "routes", ModelRoutesController.self),
            (.runtimes, "agents", AgentSettingsController.self),
            (.environments, "environments", CatalogSettingsController.self),
            (.devices, "devices", RemoteDevicesController.self),
        ]
        require(controller.visibleTabs == tabs.map(\.0), "工具栏页签及顺序不符合设置结构")
        require(windows.settings.tab == .general, "首次打开未显示通用设置")
        window.setContentSize(AuxiliaryWindows.Kind.settings.sizes.initial)
        settle(window)
        let windowSize = window.frame.size
        for (tab, name, expectedPage) in tabs {
            let identifier = NSToolbarItem.Identifier(tab.rawValue)
            guard let item = toolbar.items.first(where: { $0.itemIdentifier == identifier }), let action = item.action,
                  item.isEnabled, NSApp.sendAction(action, to: item.target, from: item) else {
                fail("\(name) 的原生工具栏项无法切换页面")
            }
            settle(window)
            guard let page = controller.currentPage, page.view.window === window, type(of: page) == expectedPage else {
                fail("\(name) 未挂载对应的原生设置页面")
            }
            require(toolbar.selectedItemIdentifier == identifier && windows.settings.tab == tab, "\(name) 未选中对应工具栏项")
            require(window.frame.size == windowSize, "页签切换改变了设置窗口尺寸")
            SettingsRedesignCheck.capture(window, to: output, as: "settings-\(name)")
            if tab == .routes || tab == .providers { checkModelRows(page.view) }
            if tab == .providers || tab == .runtimes {
                checkListActions(page.view)
                window.setContentSize(AuxiliaryWindows.Kind.settings.sizes.minimum)
                settle(window)
                checkListActions(page.view)
                if tab == .runtimes { checkAgentValues(page.view) }
                SettingsRedesignCheck.capture(window, to: output, as: "settings-\(name)-minimum")
                if tab == .providers {
                    checkProviderIcon(item, in: window)
                    checkModelRows(page.view)
                }
                window.setContentSize(AuxiliaryWindows.Kind.settings.sizes.initial)
                settle(window)
            }
            if tab == .runtimes {
                checkAgentValues(page.view)
                guard let table = descendants(page.view).compactMap({ $0 as? ToolTable }).first,
                      let second = local.runtimeInstances.dropFirst().first else { fail("缺少切换代理的样本") }
                table.selectRowIndexes([1], byExtendingSelection: false)
                settle(window)
                guard let detail = descendants(page.view).compactMap({ $0 as? SettingsFormView }).first(where: {
                    nativeCheckText(in: $0).contains(second.name)
                }) else { fail("切换代理后详情仍属于上一项") }
                guard let toggle = nativeCheckControl(detail, "settings-agent-enabled", as: NSSwitch.self),
                      let program = nativeCheckButton(detail, RuntimeEditorController.Page.program.title)
                else { fail("缺少代理的程序或启用入口") }
                require(program.bounds.width > 200 && program.bounds.height >= 34 && toggle.state == .on,
                        "代理程序应整行可点，并反映所选代理的启用状态")
                toggle.state = .off
                nativeCheckClick(toggle)
                settle(window)
                require(local.runtimeInstances.first(where: { $0.id == second.id })?.enabled == false &&
                        (page as? AgentSettingsController)?.selection == NetworkAgentID(peer: nil, id: second.id) && toggle.state == .off,
                        "更改启用状态后应保留代理选择并更新操作")
                SettingsRedesignCheck.capture(window, to: output, as: "settings-agent-disabled")
                toggle.state = .on
                nativeCheckClick(toggle)
                settle(window)
            }
            if tab == .routes { checkRouteAvailability(page: page, local: local, window: window, output: output) }
            if tab == .providers {
                checkProviderAvailability(page: page, local: local, window: window, output: output)
                checkProviderIcon(item, in: window)
                capture(window, to: output, as: "settings-providers-1x", atOneX: true)
            }
        }

        require(windows.showSettings(tab: .general) === controller, "无法从通用设置访问诊断")
        guard let general = controller.currentPage,
              let diagnosis = descendants(general.view).compactMap({ $0 as? NSButton })
                .first(where: { $0.title == "遥测与诊断" && $0 is SettingsLink }) else { fail("通用页缺少遥测与诊断入口") }
        performAction(diagnosis, description: "打开诊断详情")
        require(windows.settings.tab == .telemetry, "通用设置按钮未打开诊断详情")
        require(windows.showSettings(tab: .telemetry) === controller, "诊断入口应复用设置窗口")
        settle(window)
        require(controller.currentPage is TelemetrySettingsController
                && toolbar.selectedItemIdentifier == NSToolbarItem.Identifier(SettingsTab.general.rawValue),
                "诊断详情应仍位于通用设置")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-diagnostics")

        for tab in [SettingsTab.runtimes, .environments] {
            require(windows.showSettings(tab: tab, peer: peerID) === controller, "指定设备的入口应复用设置窗口")
            settle(window)
            if let catalog = controller.currentPage as? CatalogSettingsController, let remote = catalog.contentController {
                require(remote.table.rows.contains { $0.title == "合成执行设备" && remote.table.selection.contains($0.id) },
                        "远端环境未在网络目录中选中")
                require(windows.showSettings(tab: tab) === controller, "本机入口应复用设置窗口")
                settle(window)
                require(catalog.contentController?.store === local, "切回本机后仍显示其他节点的运行环境")
            } else if let agents = controller.currentPage as? AgentSettingsController {
                guard let table = nativeCheckControl(agents.view, "settings-agent-list", as: ToolTable.self) else {
                    fail("缺少全网代理列表")
                }
                require(table.numberOfRows == local.runtimeInstances.count + peer.runtimeInstances.count,
                        "同名且同 ID 的跨节点代理必须各有一行")
                require(agents.detail?.store === peer, "指定节点打开代理设置时应选择其代理")
                require(windows.showSettings(tab: tab) === controller, "本机入口应复用设置窗口")
                settle(window)
                require(agents.detail?.store === local, "切回本机后仍显示其他节点的代理")
            } else { fail("未打开设置页") }
        }

        require(windows.showSettings(tab: .routes) === controller, "无法打开模型路由")
        if !local.gateway.routes.isEmpty {
            guard let page = controller.currentPage, let policy = descendants(page.view)
                .compactMap({ $0 as? NSButton }).first(where: { $0.title == "路由策略" }) else { fail("没有模型路由策略入口") }
            performAction(policy, description: "展开路由策略")
            let previous = local.usageDisplay
            local.setUsageDisplay(previous == .used ? .remaining : .used)
            settle(window)
            let refreshed = descendants(page.view).compactMap { $0 as? NSButton }.first { $0.title == "路由策略" }
            require(refreshed?.isAccessibilityExpanded() == true, "额度显示更新后路由策略不应折叠")
            local.setUsageDisplay(previous)
        }
        checkProviderEditor(store: local, parent: window, output: output)
        checkProviderCreation(parent: window, output: output)
        checkSubscriptionModels(parent: window, output: output)
        checkRouteEditor(store: local, parent: window, output: output)
        checkRelatedRoutes(root.appendingPathComponent("related-routes"), output: output)
        checkShortcutFiltering(windows: windows, controller: controller)
        checkPreferences(windows: windows, controller: controller, store: local, window: window, output: output)
        checkEnvironmentWizard(store: local, parent: window, output: output)
        checkImportSearch(store: local, parent: window, output: output)
        checkShareForms(hub: hub, parent: window, output: output)
        checkProviderReview(settings: window, local: local, windows: windows)
        window.close()
        require(windows.controllerForCheck(.settings) == nil, "关闭后仍缓存旧设置窗口")
        AppearancePreferences.shared.load(home: context.stateDirectory) { fail($0) }
        guard let reopened = windows.showSettings(tab: .general) as? SettingsWindowController,
              reopened !== controller, reopened.currentPage != nil else { fail("关闭后无法重新打开通用设置") }
        require(zoomPicker(in: reopened).indexOfSelectedItem == AppearanceValues.zoomSteps.firstIndex(of: 125),
                "重新打开设置后缩放选择未保留")
        reopened.window?.close()
        checkQuotaHistory(store: local, output: output)
        captureConfiguredSettings(home: root.appendingPathComponent("configured-settings"), output: output)
        SettingsRedesignCheck.agentVariants(output: output)
        SettingsRedesignCheck.emptyEnvironments(output: output)
        SettingsRedesignCheck.rowStates(output: output)
        SettingsRowGeometryCheck.disclosureTurn()
        checkNetworkEnvironments(root.appendingPathComponent("network-environments"), output: output)
        DeviceStore.checkIndependentRuntimeCatalog(home: root.appendingPathComponent("independent-catalog"))
        requireBackground()
        print("PASS wave4 settings: eight native tabs, diagnostics, peer routing, preferences, bounded wizard, import search, reopen, quota readouts")
        exit(0)
    }

    @discardableResult
    static func installDevices(stateDirectory: URL, local: DeviceStore, peerID: String, peer: DeviceStore) -> DeviceHub {
        let transport = Transport(stateDirectory: stateDirectory, resourcesDirectory: Bundle.main.resourceURL!)
        let hub = DeviceHub(local: transport)
        hub.localStore = local
        let contact = DeviceContact(peerId: peerID, name: "合成执行设备",
            locator: DeviceLocator(relayUrls: [], directAddresses: [], lookupUrls: []),
            confirmation: .confirmed(attemptId: "settings-check"), paused: false,
            locatorSource: .authenticatedPeer, hostsSessions: true)
        hub.installForCheck(RemoteServiceSnapshot(version: 1, deviceId: "synthetic-settings-local", controlIngress: true, portForwardIngress: false, portForwards: [],
            descriptor: nil, contacts: [contact], members: [DeviceMember(peerId: peerID, name: contact.name, canExecute: true)],
            incomingPairings: [], outgoingPairings: [], pending: [], outbox: [], controllers: [],
            network: NetworkState(saved: nil, phase: .applied, appliedRevision: nil, generation: nil,
                                  errorCode: nil, facilities: [], relayCandidates: []),
            mcpGateway: McpGatewayState(config: nil, revision: 0, identityRevision: 0,
                                        authorization: McpGatewayAuthorization(sessionShare: false, sessionControl: false, deviceConfiguration: false)),
            resetNotice: nil), stores: [peerID: peer])
        return hub
    }

    private static func checkAgentValues(_ root: NSView) {
        let links = descendants(root).compactMap { $0 as? SettingsLink }
        require(!links.isEmpty, "代理设置缺少单层弹窗入口")
        for field in [AgentDetailController.InlineField.model, .effort] {
            require(nativeCheckControl(root, field.id, as: NSPopUpButton.self) != nil,
                    "代理的模型和推理强度应直接从列表详情编辑")
        }
        guard let toggle = nativeCheckControl(root, "settings-agent-enabled", as: NSSwitch.self) else { fail("缺少代理启用开关") }
        let edge = root.convert(toggle.alignmentRect(forFrame: toggle.frame), from: toggle.superview).maxX
        for link in links {
            guard let arrow = descendants(link).compactMap({ $0 as? NSImageView }).last else { fail("代理入口缺少图标") }
            let rect = arrow.convert(arrow.bounds, to: root)
            let row = link.convert(link.bounds, to: root)
            require(abs(edge - rect.maxX) < 3 && abs(row.midY - rect.midY) < 2,
                    "代理设置「\(link.title)」图标应与启用开关右对齐并在行内垂直居中，开关 \(edge)，图标 \(rect)")
        }
    }

    static func settle(_ window: NSWindow) {
        window.contentView?.superview?.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.035))
        window.contentView?.superview?.layoutSubtreeIfNeeded()
        requireBackground()
    }

    private static func captureConfiguredSettings(home: URL, output: URL) {
        let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
        let store = DeviceStore(transport: transport)
        do {
            let telemetry = try transport.telemetryCoordinator()
            let state = try telemetry.binding.snapshot()
            var active = state
            active.applied = true
            active.rustActiveRevision = state.revision
            active.rustExport.lastTransportResult = "rpc_completed"
            active.nativeExport.lastTransportResult = "failed"
            require(TelemetryStatus.exportSummary(active) == "最近导出失败" && TelemetryStatus.detail(active).contains("Rust: 最近 RPC 完成"),
                    "任一端导出失败都应在收起时可见，展开时保留分端结果")
            try telemetry.save(revision: state.revision, preference: .off,
                               profile: TelemetryProfile(endpoint: "https://collector.example.invalid:4317",
                                                         headers: [:], sampleRatio: 0.25))
        } catch { fail("无法写入合成诊断配置：\(error.localizedDescription)") }
        let navigator = SettingsNavigator()
        let controller = SettingsWindowController(store: store, navigator: navigator, hub: nil)
        guard let window = controller.window else { fail("配置检查无法创建设置窗口") }
        window.setContentSize(NSSize(width: 790, height: 620))
        require(!controller.visibleTabs.contains(.devices), "没有设备服务时设备页应隐藏")

        navigator.select(.environments)
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline {
            settle(window)
            if let catalog = controller.currentPage as? CatalogSettingsController,
               let page = catalog.contentController,
               page.selectedID != nil, page.crossCatalog.value != nil { break }
        }
        guard let catalog = controller.currentPage as? CatalogSettingsController,
              let environment = catalog.contentController,
              environment.selectedID != nil, environment.crossCatalog.value != nil else {
            fail("独立核心未填入运行环境详情")
        }
        let table = environment.table
        guard let scroll = table.enclosingScrollView, table.numberOfRows > 0 else {
            fail("运行环境列表未挂载")
        }
        let viewport = scroll.convert(scroll.bounds, to: environment.view)
        let visibleRows = scroll.documentVisibleRect
        let firstRow = table.rect(ofRow: 0)
        require(viewport.height > 240 && environment.view.bounds.contains(viewport)
                && visibleRows.intersects(firstRow),
                "运行环境列表的首行须位于窗口内（页面 \(environment.view.bounds)，列表 \(viewport)，可见区 \(visibleRows)，首行 \(firstRow)）")
        guard let form = descendants(environment.view).compactMap({ $0 as? SettingsFormView }).first,
              let command = nativeCheckButton(environment.view, "运行命令…"),
              let addAgent = nativeCheckControl(form, "environment-add-agent", as: NSButton.self),
              let addWorkspace = nativeCheckControl(form, "runtime-workspace-add", as: NSPopUpButton.self) else {
            fail("运行环境应提供命令、添加代理和添加工作区按钮")
        }
        let edges = [command, addAgent, addWorkspace].map { button in
            form.convert(button.alignmentRect(forFrame: button.frame), from: button.superview).maxX
        }
        require(edges.allSatisfy { abs($0 - edges[0]) < 2 && $0 <= form.bounds.maxX },
                "环境命令与两组添加操作应在详情内右对齐：\(edges)")
        let workspace = nativeCheckViews(form).compactMap { $0 as? NSTextField }.first { $0.stringValue == "工作区" }
        require(workspace?.accessibilityHelp() == "暂无工作区" && addWorkspace.isEnabled,
                "本机工作区为空时应保留添加入口和空状态（\(workspace?.accessibilityHelp() ?? "无说明")，添加 \(addWorkspace.isEnabled)）")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-environments-configured", contrast: true)
        let configuredZoom = AppearancePreferences.shared.values.zoomPercent
        AppearancePreferences.shared.values.zoomPercent = 100
        SettingsRedesignCheck.capture(window, to: output, as: "settings-environments-configured-100")
        AppearancePreferences.shared.values.zoomPercent = configuredZoom
        window.setContentSize(AuxiliaryWindows.Kind.settings.sizes.minimum)
        SettingsRedesignCheck.capture(window, to: output, as: "settings-environments-minimum")
        window.setContentSize(AuxiliaryWindows.Kind.settings.sizes.initial)

        navigator.select(.telemetry)
        guard let view = controller.currentPage?.view else { fail("无法打开已配置诊断") }
        let loaded = Date().addingTimeInterval(5)
        var preference: NSPopUpButton?
        repeat {
            settle(window)
            preference = descendants(view).compactMap { $0 as? NSPopUpButton }
                .first { $0.accessibilityLabel() == "本地遥测" && $0.isEnabled }
        } while preference == nil && Date() < loaded
        require(preference?.titleOfSelectedItem == "关", "诊断详情未读取保存的状态")
        require(nativeCheckText(in: view).contains { $0.contains("collector.example.invalid") && $0.contains("25%") },
                "未展开时应能核对主机名和采样率")
        require(nativeCheckButton(view, "发送测试事件") != nil && nativeCheckButton(view, "保存")?.isEnabled == false,
                "测试入口应直接可见，配置没有变更时不应重复保存")
        capture(window, to: output, as: "settings-diagnostics-summary")
        require(nativeCheckButton(view, "导出状态") == nil && nativeCheckText(in: view).contains("使用已保存的连接测试。"),
                "关闭遥测后无需展开重复的关闭状态")
        nativeCheckClick(nativeCheckButton(view, "连接与认证"))
        settle(window)
        capture(window, to: output, as: "settings-diagnostics-expanded")
        guard let address = descendants(view).compactMap({ $0 as? NSTextField }).first(where: {
            $0.accessibilityLabel() == "OTLP/gRPC 地址"
        }) else { fail("诊断详情缺少地址") }
        let draft = "https://draft.invalid:4317"
        nativeCheckEdit(address, value: draft)
        require(nativeCheckText(in: view).contains("使用当前填写的连接测试，不保存修改。"), "本机测试应明确使用当前草稿")
        navigator.select(.general)
        navigator.select(.telemetry)
        settle(window)
        require(controller.currentPage?.view === view && address.stringValue == draft && nativeCheckButton(view, "保存")?.isEnabled == true,
                "切换页面不应丢失未保存的连接")
        window.close()
    }

    private static func checkShortcutFiltering(windows: AuxiliaryWindows, controller: SettingsWindowController) {
        require(windows.showSettings(tab: .shortcuts) === controller, "无法打开快捷键设置")
        guard let page = controller.currentPage, let scope = descendants(page.view).compactMap({ $0 as? NSPopUpButton })
            .first(where: { $0.identifier?.rawValue == "settings.shortcuts.scope" }) else {
            fail("快捷键设置缺少作用域筛选")
        }
        SettingsRedesignCheck.checkShortcutReset(page.view)
        scope.selectItem(withTitle: ShortcutCommand.Menu.global.rawValue)
        performAction(scope, description: "按全局作用域筛选")
        let labels = descendants(page.view).compactMap { ($0 as? NSTextField)?.stringValue }
        require(labels.contains(ShortcutCommand.Menu.global.sectionTitle)
                && !labels.contains(ShortcutCommand.Menu.conversation.sectionTitle), "按作用域筛选时仍展示其他分组")
        require(!descendants(page.view).contains { $0.accessibilityLabel() == "发送消息" }, "发送方式应归会话")
    }

    @discardableResult
    static func checkConversationPickers(_ page: NSViewController) -> (sideChat: NSPopUpButton, outline: NSPopUpButton) {
        page.view.window?.contentView?.layoutSubtreeIfNeeded()
        let popups = descendants(page.view).compactMap { $0 as? NSPopUpButton }
        func picker(_ title: String) -> NSPopUpButton {
            guard let picker = popups.first(where: { $0.accessibilityLabel() == L10n.text(title) && !$0.isHiddenOrHasHiddenAncestor }),
                  picker.numberOfItems > 1 else { fail("会话设置应直接显示「\(title)」的选项") }
            return picker
        }
        let sideChat = picker("旁聊")
        let outline = picker("大纲")
        let pickers = [picker("编辑历史消息"), picker("分叉会话"), picker("协作 Agent"), sideChat, outline]
        let column = page.view.convert(outline.bounds, from: outline)
        for control in pickers {
            let rect = page.view.convert(control.bounds, from: control)
            require(abs(rect.minX - column.minX) < 1 && abs(rect.maxX - column.maxX) < 1
                    && control.bounds.width >= control.intrinsicContentSize.width - 1,
                    "会话选择器应对齐且能完整显示最长选项")
        }
        // A frame wider than its segments leaves them drawn away from the column's trailing edge.
        guard let send = descendants(page.view).lazy.compactMap({ $0 as? NSSegmentedControl })
            .first(where: { $0.accessibilityLabel() == L10n.text("发送消息") }) else { fail("会话设置应提供发送方式") }
        func aligned(_ control: NSView) -> NSRect {
            page.view.convert(control.alignmentRect(forFrame: control.frame), from: control.superview)
        }
        let sent = aligned(send), chosen = aligned(outline)
        require(abs(sent.maxX - chosen.maxX) < 1 && abs(sent.width - send.intrinsicContentSize.width) < 1,
                "发送方式应按内容收紧并与选择器右缘对齐：\(sent)，\(chosen)，内容宽 \(send.intrinsicContentSize.width)")
        return (sideChat, outline)
    }

    private static func checkPreferences(windows: AuxiliaryWindows, controller: SettingsWindowController, store: DeviceStore,
                                         window: NSWindow, output: URL) {
        require(windows.showSettings(tab: .general) === controller, "无法打开通用设置")
        let zoom = zoomPicker(in: controller)
        func segments(_ label: String) -> NSSegmentedControl {
            guard let page = controller.currentPage,
                  let control = descendants(page.view).compactMap({ $0 as? NSSegmentedControl })
                    .first(where: { $0.accessibilityLabel() == label && !$0.isHiddenOrHasHiddenAncestor }) else {
                fail("缺少分段选择器「\(label)」")
            }
            return control
        }
        guard let generalView = controller.currentPage?.view,
              let typography = nativeCheckControl(generalView, "settings.appearance.typography", as: DisclosureRow.self) else {
            fail("通用设置缺少字号与间距入口")
        }
        require(!typography.isAccessibilityExpanded(), "外观默认应收起四组文字选项")
        typography.performClick(nil)
        settle(window)
        SettingsRedesignCheck.capture(window, to: output, as: "settings-general-expanded")
        let message = segments("消息字号")
        guard let general = controller.currentPage,
              let sample = descendants(general.view).compactMap({ $0 as? NSTextField })
                .first(where: { $0.stringValue == "用一行代码计算任务完成率。" }),
              let reset = descendants(general.view).compactMap({ $0 as? NSButton })
                .first(where: { $0.title == "恢复外观默认值" }) else { fail("缺少外观预览或恢复默认值按钮") }
        let initialSize = sample.font?.pointSize ?? 0
        message.selectedSegment = message.segmentCount - 1
        performAction(message, description: "调整消息字号")
        require(AppearancePreferences.shared.values.messages == .extraLarge && (sample.font?.pointSize ?? 0) > initialSize,
                "消息预览未跟随字号更新")
        performAction(reset, description: "恢复外观默认值")
        require(message.selectedSegment == 1 && sample.font?.pointSize == initialSize && !reset.isEnabled,
                "恢复默认值未更新分段选择器和预览")
        require(zoom.indexOfSelectedItem == AppearanceValues.zoomSteps.firstIndex(of: 100), "缩放默认档位应为 100%")
        guard let index = AppearanceValues.zoomSteps.firstIndex(of: 125) else { fail("缺少 125% 缩放档位") }
        zoom.selectItem(at: index)
        performAction(zoom, description: "调整设置缩放")
        require(AppearancePreferences.shared.values.zoomPercent == 125, "原生缩放选择器未更新实际外观偏好")
        window.setContentSize(window.contentMinSize)
        settle(window)
        capture(window, to: output, as: "settings-general-125-minimum")
        let appearance = window.appearance
        window.appearance = NSAppearance(named: .aqua)
        settle(window)
        capture(window, to: output, as: "settings-general-125-light")
        window.appearance = appearance

        require(windows.showSettings(tab: .conversation) === controller, "无法打开会话设置")
        guard let page = controller.currentPage else { fail("会话设置没有挂载") }
        guard let pins = nativeCheckControl(page.view, "settings.status.pins", as: DisclosureRow.self) else {
            fail("会话设置缺少固定项目入口")
        }
        require(!pins.isAccessibilityExpanded(), "初次浏览不应展开固定项目")
        let quota = segments("账户额度")
        let previous = store.usageDisplay
        quota.selectedSegment = previous == .remaining ? 0 : 1
        performAction(quota, description: "切换额度显示方式")
        require(store.usageDisplay != previous, "切换额度显示未生效")
        store.setUsageDisplay(previous)
        require(quota.selectedSegment == (previous == .remaining ? 1 : 0), "额度选择器未同步外部修改")
        let shortcuts = KeyboardShortcutSettings.shared
        let sendMode = shortcuts.sendMode
        defer { shortcuts.setSendMode(sendMode) }
        let send = segments("发送消息")
        require(send.accessibilityHelp()?.contains("代理不支持插入时改为排队") == true,
                "发送说明应作为同一设置项的一段说明")
        guard let sendItem = send.superview?.superview else { fail("发送控件应位于设置行内") }

        for (index, mode) in SendMode.allCases.enumerated() {
            send.selectedSegment = index
            performAction(send, description: "切换发送方式")
            require(shortcuts.sendMode == mode, "发送方式没有写入偏好")
            require(descendants(sendItem).compactMap { ($0 as? NSTextField)?.stringValue }.contains {
                $0.contains("\(mode.sendKey) 排队") && $0.contains("\(mode.steerKey) 插入") && !$0.contains("代理不支持")
            } && send.toolTip == send.accessibilityHelp(), "切换后应就地更新键位，完整说明应留在提示中")
        }
        settle(window)
        let (sideChat, outline) = checkConversationPickers(page)
        let originalWidth = sideChat.bounds.width
        SettingsRedesignCheck.capture(window, to: output, as: "settings-conversation-layout")
        require(abs((send.font?.pointSize ?? 0) - SettingsControls.font().pointSize) < 0.1,
                "放大后分段控件应使用设置字号")
        AppearancePreferences.shared.values.zoomPercent = 100
        SettingsRedesignCheck.capture(window, to: output, as: "settings-conversation-layout-100")
        require(abs((send.font?.pointSize ?? 0) - SettingsControls.font().pointSize) < 0.1,
                "恢复 100% 后分段控件应使用设置字号")
        AppearancePreferences.shared.values.zoomPercent = 125
        settle(window)
        let initial = sideChat.indexOfSelectedItem
        sideChat.selectItem(at: 1 - initial)
        performAction(sideChat, description: "切换旁聊打开方式")
        settle(window)
        require(store.rememberedToolLayout.layout.sideChatPresentation == SideChatPresentation.allCases[1 - initial],
                "旁聊打开方式未写入布局")
        checkConversationPickers(page)
        require(abs(sideChat.bounds.width - originalWidth) < 1, "切换旁聊不应改变选择器宽度")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-conversation-side-chat")
        sideChat.selectItem(at: initial)
        performAction(sideChat, description: "恢复旁聊打开方式")
        settle(window)
        windows.showStatusLineSettings()
        settle(window)
        guard let pin = descendants(page.view).compactMap({ $0 as? NSButton }).first(where: { $0.title == "账户额度" }),
              let total = descendants(page.view).compactMap({ $0 as? ToolField })
                .first(where: { $0.accessibilityLabel() == "列表会话数上限" }),
              let pageLimit = descendants(page.view).compactMap({ $0 as? ToolField })
                .first(where: { $0.accessibilityLabel() == "每次加载会话数" })
        else { fail("缺少状态栏或会话列表配置") }
        require(pins.isAccessibilityExpanded() && !pin.isHiddenOrHasHiddenAncestor &&
                pin.superview !== quota.superview && page.view.bounds.contains(page.view.convert(pin.bounds, from: pin)),
                "状态栏入口应定位到固定项目设置，用量计量独立显示")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-conversation-status")
        let previousLimits = store.directory.limits
        guard let scroll = total.enclosingScrollView, let document = scroll.documentView else { fail("列表设置未放在会话页") }
        document.scrollToVisible(document.convert(total.bounds, from: total).insetBy(dx: 0, dy: -18))
        settle(window)
        require(total.isBezeled && !total.isHiddenOrHasHiddenAncestor
                && nativeCheckButton(page.view, "保存加载数量") == nil, "列表数量应直接显示并即时保存")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-conversation-list")
        func commit(_ field: ToolField, _ value: String, movement: Int) {
            field.stringValue = value
            field.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: field,
                                                         userInfo: ["NSTextMovement": movement]))
        }
        commit(total, String(previousLimits.total + 1), movement: NSTextMovement.return.rawValue)
        require(store.directory.limits.total == previousLimits.total + 1, "回车应保存列表上限")
        commit(pageLimit, String(previousLimits.page + 1), movement: NSTextMovement.tab.rawValue)
        require(store.directory.limits.page == previousLimits.page + 1 &&
                store.directory.limits.total == previousLimits.total + 1, "离开字段应保存加载数量并保留已保存的上限")
        commit(total, "0", movement: NSTextMovement.return.rawValue)
        settle(window)
        guard let issue = EnvironmentCheckUI.find(NSTextField.self, in: page.view, { $0.stringValue.contains("请输入 1 至") })
        else { fail("无效数量应显示原因") }
        require(total.stringValue == String(previousLimits.total + 1), "无效数量应恢复原值")
        document.scrollToVisible(document.convert(issue.bounds, from: issue).insetBy(dx: 0, dy: -12))
        SettingsRedesignCheck.capture(window, to: output, as: "settings-conversation-invalid-limit")
        commit(pageLimit, String(previousLimits.page), movement: NSTextMovement.tab.rawValue)
        commit(total, String(previousLimits.total), movement: NSTextMovement.return.rawValue)
        require(store.outlinePresentation == .popover, "大纲默认应采用弹出面板")
        outline.selectItem(withTitle: "就地折叠")
        performAction(outline, description: "调整大纲呈现方式")
        require(store.outlinePresentation == .inPlace, "原生布局选择器未更新会话偏好")

        require(windows.showSettings(tab: .general) === controller, "无法暂离会话设置")
        var toolLayout = store.rememberedToolLayout.layout
        toolLayout.move(.outline, to: .docked(.right))
        store.rememberedToolLayout.remember(toolLayout)
        require(windows.showSettings(tab: .conversation) === controller && controller.currentPage === page, "会话页需要复用缓存")
        settle(window)
        require(outline.titleOfSelectedItem == "单独列出", "重新进入会话设置未读取工作区的大纲位置")
        toolLayout.move(.outline, to: .builtIn)
        store.rememberedToolLayout.remember(toolLayout)
        settle(window)
        require(outline.titleOfSelectedItem == "就地折叠", "已打开的设置未同步大纲位置")
        store.setOutlinePresentation(.popover)
        settle(window)
        require(outline.titleOfSelectedItem == "弹出面板", "已打开的设置未同步内建大纲样式")
    }

    private static func checkEnvironmentWizard(store: DeviceStore, parent: NSWindow, output: URL) {
        var dismissed = false
        let wizard = EnvironmentSetupController(store: store) { _ in fail("向导验收不应保存配置") }
        wizard.onDismiss = { dismissed = true }
        let wanted = wizard.preferredContentSize
        let size = SettingsControls.sheetSize(wanted, in: parent)
        require(size.height < wanted.height && size.height <= parent.contentLayoutRect.height, "窄设置窗未限制向导高度")
        wizard.preferredContentSize = size
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                   styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentViewController = wizard
        window.setContentSize(size)
        window.appearance = NSAppearance(named: .darkAqua)
        defer { window.close() }
        settle(window)
        require(wizard.view.bounds.size == size, "SSH 检查未使用计算后的窄窗尺寸")
        func button(_ title: String) -> NSButton {
            guard let button = descendants(wizard.view).compactMap({ $0 as? NSButton }).first(where: { $0.title == title })
            else { fail("运行环境向导缺少「\(title)」") }
            require(wizard.view.bounds.contains(button.convert(button.bounds, to: wizard.view)), "运行环境向导的「\(title)」超出窗口")
            return button
        }
        require(button("下一步").isEnabled && performKeyEquivalent("\r", code: 36, in: window), "向导首步应支持 Return")
        settle(window)
        require(!button("下一步").isEnabled, "空 SSH 表单不应继续")
        guard let advanced = descendants(wizard.view).compactMap({ $0 as? NSButton }).first(where: { $0.title == "高级选项" })
        else { fail("SSH 表单缺少高级选项") }
        performAction(advanced, description: "展开 SSH 高级选项")
        settle(window)
        func field(_ title: String) -> ToolField {
            guard let field = descendants(wizard.view).compactMap({ $0 as? ToolField })
                .first(where: { $0.accessibilityLabel() == title && !$0.isHiddenOrHasHiddenAncestor })
            else { fail("SSH 表单缺少「\(title)」") }
            return field
        }
        func setField(_ title: String, to value: String) {
            let field = field(title)
            field.stringValue = value
            field.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: field))
        }
        require(field("名称").nextValidKeyView === field("SSH 目标"), "SSH 表单的名称之后应 Tab 到 SSH 目标")
        setField("名称", to: "隔离验收")
        setField("SSH 目标", to: "fixture.invalid")
        setField("端口", to: "65536")
        performAction(button("下一步"), description: "提交无效端口校验")
        settle(window)
        require(wizard.step == .connection && descendants(wizard.view).compactMap { ($0 as? NSTextField)?.stringValue }
                .contains { $0.contains("65535") }, "无效 SSH 端口应在连接页显示错误")
        capture(window, to: output, as: "settings-wizard-ssh-dark-minimum")
        setField("端口", to: "22")
        performAction(button("下一步"), description: "修正端口并进入检查页")
        settle(window)
        require(wizard.step == .check && !wizard.canSave, "SSH 应先进入检查页，再允许保存")
        require(button("取消").isEnabled && performKeyEquivalent("\u{1b}", code: 53, in: window) && dismissed,
                "Esc 未取消运行环境向导")
    }

    private static func checkShareForms(hub: DeviceHub, parent: NSWindow, output: URL) {
        let pairing = DevicePairingController(hub: hub, dismiss: {})
        func pairingButton(_ title: String) -> NSButton {
            guard let button = descendants(pairing.view).compactMap({ $0 as? NSButton }).first(where: { $0.title == title })
            else { fail("配对缺少按钮「\(title)」") }
            return button
        }
        func invitationField() -> ToolField {
            guard let field = descendants(pairing.view).compactMap({ $0 as? ToolField }).first else { fail("没有邀请输入框") }
            return field
        }
        performAction(pairingButton("粘贴设备邀请"), description: "选择粘贴邀请")
        require(!pairingButton("连接").isEnabled && pairingButton("连接").accessibilityHelp() != nil, "必须解释连接不可用的原因")
        let field = invitationField()
        field.stringValue = "synthetic-invitation"
        field.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: field))
        performAction(pairingButton("返回"), description: "返回配对方向")
        performAction(pairingButton("粘贴设备邀请"), description: "重新进入粘贴邀请")
        require(invitationField().stringValue == "synthetic-invitation" && pairingButton("连接").isEnabled,
                "返回后应保留未提交的邀请")
        require(pairingButton("完成").keyEquivalent == "\u{1b}", "配对窗口应允许按 Esc 关闭")

        // The preview hub has a device snapshot but no endpoint. Its requests fail through the live queue.
        let connect = pairingButton("连接")
        performAction(connect, description: "提交无法连接的邀请")
        require(!connect.isEnabled && invitationField().stringValue == "synthetic-invitation",
                "等待连接时应保留邀请并防止重复提交")
        let deadline = Date().addingTimeInterval(2)
        while !connect.isEnabled && Date() < deadline { settle(parent) }
        require(connect.isEnabled && hub.failure != nil && invitationField().stringValue == "synthetic-invitation",
                "连接失败后应能直接修正邀请并重试")
        let priorFailure = hub.failure
        performAction(pairingButton("返回"), description: "离开邀请输入")
        performAction(pairingButton("创建配对邀请"), description: "进入生成邀请")
        let generate = pairingButton("生成配对二维码")
        performAction(generate, description: "请求生成二维码")
        require(hub.creatingInvitation && !generate.isEnabled, "等待二维码时应防止重复生成")
        performAction(pairingButton("返回"), description: "生成中返回配对方向")
        settle(parent)
        require(!hub.creatingInvitation && hub.invitation == nil && hub.failure == priorFailure &&
                pairingButton("粘贴设备邀请").isEnabled, "已取消的二维码请求不应改变当前步骤或报告错误")

        let target = LocalSessionShareTarget(Conversation(id: "fixture-session", title: "合成会话",
                                                         updatedAtUnixMs: nil, runtimeID: "fixture", cwd: nil))
        var dismissed = false
        let hapi = HapiShareSheetController(sharing: hub.hapiSharing, target: target, dismiss: { dismissed = true })
        let size = SettingsControls.sheetSize(hapi.preferredContentSize, in: parent)
        hapi.preferredContentSize = size
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                   styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentViewController = hapi
        window.setContentSize(size)
        settle(window)
        guard let start = descendants(hapi.view).compactMap({ $0 as? NSButton }).first(where: { $0.title == "开启共享" }),
              let origin = descendants(hapi.view).compactMap({ $0 as? NSPopUpButton })
                .first(where: { $0.accessibilityLabel() == "连接方式" }) else { fail("HAPI 缺少共享动作或连接方式") }
        require(start.isEnabled && start.keyEquivalent == "\r" && start.keyEquivalentModifierMask.isEmpty,
                "可用的 HAPI 共享动作应支持 Return")
        origin.selectItem(withTitle: "已有 HTTPS 地址")
        performAction(origin, description: "使用手动填写的 HAPI 地址")
        require(!start.isEnabled && !performKeyEquivalent("\r", code: 36, in: window) && !hub.hapiSharing.busy,
                "HAPI 未填写 HTTPS 地址时不应提交")
        settle(window)
        capture(window, to: output, as: "settings-share-hapi-no-address")
        require(performKeyEquivalent("\u{1b}", code: 53, in: window) && dismissed, "Esc 未关闭 HAPI 共享")

        dismissed = false
        let mcp = MCPShareSheetController(sharing: hub.mcpSessionSharing, target: target, dismiss: { dismissed = true })
        window.contentViewController = mcp
        settle(window)
        require(performKeyEquivalent("\u{1b}", code: 53, in: window) && dismissed, "Esc 未取消 MCP 共享授权表单")
        window.close()
    }

    private static func performKeyEquivalent(_ characters: String, code: UInt16, in window: NSWindow) -> Bool {
        guard let event = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [],
            timestamp: 0, windowNumber: window.windowNumber, context: nil,
            characters: characters, charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code)
        else { fail("无法生成设置按键") }
        return window.performKeyEquivalent(with: event)
    }

    private static func zoomPicker(in controller: SettingsWindowController) -> NSPopUpButton {
        guard let page = controller.currentPage,
              let picker = descendants(page.view).compactMap({ $0 as? NSPopUpButton })
                .first(where: { $0.identifier?.rawValue == "settings.appearance.zoom" }) else {
            fail("通用设置缺少原生缩放控件")
        }
        return picker
    }

    private static func checkQuotaHistory(store: DeviceStore, output: URL) {
        guard let provider = store.providers.first else { fail("额度图缺少合成提供商") }
        let usage = QuotaMetric.window(id: "synthetic-window", modelIDs: nil)
        let balance = QuotaMetric.balance(id: "synthetic-balance", unit: "USD")
        let end = Date(timeIntervalSince1970: 1_800_000_000)
        let start = end.addingTimeInterval(-86_400)
        let history = [
            QuotaHistorySample(observedAt: start.addingTimeInterval(24 * 900), available: true, values: [usage: 23.25, balance: 39.5]),
            QuotaHistorySample(observedAt: start.addingTimeInterval(24 * 900 + 30), available: true, values: [usage: 40.5, balance: 35]),
            QuotaHistorySample(observedAt: start.addingTimeInterval(25 * 900), available: false, values: [:]),
            QuotaHistorySample(observedAt: start.addingTimeInterval(71 * 900), available: true, values: [usage: 72, balance: 16.25]),
        ]
        let controller = QuotaHistoryController(store: store, providerID: provider.id, dismiss: {})
        let size = NSSize(width: 560, height: 460)
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                   styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.appearance = NSAppearance(named: .aqua)
        window.contentViewController = controller
        window.setContentSize(size)
        controller.installForCheck(history, end: end)
        settle(window)
        guard let picker = descendants(controller.view).compactMap({ $0 as? NSPopUpButton })
                .first(where: { $0.accessibilityIdentifier() == "provider-quota-metric" }),
              picker.numberOfItems == 2 else { fail("额度历史未展示两个可切换的项目") }
        selectQuotaMetric(usage, with: picker)
        guard let chart = descendants(controller.view).compactMap({ $0 as? BarChartView }).first,
              chart.points.count == 96, chart.fixedYDomain == 0...100 else { fail("额度窗口未使用固定百分比坐标") }
        require(chart.points[24].values == [40.5] && chart.points[24].detail.contains("2 次观测")
                && chart.points[25].values == [nil] && chart.points[71].values == [72], "额度历史遗漏观测、误合并样本或填充缺失区间")
        chart.pin(24)
        require((chart.accessibilityValue() as? String)?.contains("40.5%") == true, "图表未暴露准确的辅助功能读数")
        settle(window)
        capture(window, to: output, as: "settings-quota-usage-light")
        require(chart.accessibilityPerformIncrement() && chart.activeIndex == 25
                && (chart.accessibilityValue() as? String)?.contains("无观测") == true, "图表不能导航至无观测时段")

        guard let refreshedPicker = descendants(controller.view).compactMap({ $0 as? NSPopUpButton })
                .first(where: { $0.accessibilityIdentifier() == "provider-quota-metric" }) else {
            fail("切换第一个项目后丢失额度选择器")
        }
        selectQuotaMetric(balance, with: refreshedPicker)
        require(chart.points[71].values == [16.25] && chart.points[71].detail.contains("16.25 USD"),
                "原生项目选择器未切换到余额图")
        window.appearance = NSAppearance(named: .darkAqua)
        chart.pin(71)
        settle(window)
        capture(window, to: output, as: "settings-quota-balance-dark")
    }

    private static func selectQuotaMetric(_ metric: QuotaMetric, with picker: NSPopUpButton) {
        picker.selectItem(withTitle: metric.title)
        performAction(picker, description: "选择额度历史项目")
    }

    static func performAction(_ control: NSControl, description: String) {
        guard let action = control.action, control.isEnabled, NSApp.sendAction(action, to: control.target, from: control) else {
            fail("无法\(description)")
        }
    }

    static func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }

    static func capture(_ window: NSWindow, to output: URL, as name: String, atOneX: Bool = false) {
        guard let frame = window.contentView?.superview else { fail("无法定位 \(name)") }
        let image = atOneX
            ? NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(frame.bounds.width), pixelsHigh: Int(frame.bounds.height),
                               bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                               colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
            : frame.bitmapImageRepForCachingDisplay(in: frame.bounds)
        guard let bitmap = image else { fail("无法渲染 \(name)") }
        frame.cacheDisplay(in: frame.bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else { fail("无法编码 \(name)") }
        do { try png.write(to: output.appendingPathComponent(name + ".png"), options: .atomic) }
        catch { fail("无法写入 \(name)：\(error.localizedDescription)") }
        requireBackground()
    }

    private static func requireBackground() {
        require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive
                && NSWorkspace.shared.frontmostApplication?.processIdentifier != ProcessInfo.processInfo.processIdentifier
                && NSApp.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow },
                "设置验收触及桌面焦点")
    }

    static func require(_ condition: @autoclosure () -> Bool, _ message: @autoclosure () -> String) {
        guard condition() else { fail(message()) }
    }

    static func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data("FAIL wave4 settings: \(message)\n".utf8))
        exit(1)
    }
}
#endif
