#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    /// Two isolated stores with colliding local runtime IDs. Only the target
    /// marker can make them one environment. Switch paths before splitting.
    static func checkNetworkEnvironments(_ root: URL, output: URL) {
        let savedAppearance = AppearancePreferences.shared.values
        defer { AppearancePreferences.shared.values = savedAppearance }
        AppearancePreferences.shared.values.ui = .standard
        AppearancePreferences.shared.values.zoomPercent = 100
        let homes = ["first", "clone"].map { root.appendingPathComponent($0) }
        let id = String(repeating: "a", count: 32)
        do {
            for home in homes {
                try FileManager.default.createDirectory(at: home.appendingPathComponent("native"), withIntermediateDirectories: true)
                try id.write(to: home.appendingPathComponent("environment-id"), atomically: true, encoding: .utf8)
            }
        } catch { fail("无法建立独立环境标识") }
        let peerID = "environment-peer"
        func make(_ index: Int, peer: String?) -> DeviceStore {
            let home = homes[index]
            let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
            let agent = RuntimeInstance(enabled: true, id: "same", name: "Codex", typeId: .codex166,
                                        gatewayId: "default", settings: ["binary": "/usr/bin/true",
                                             "nodeBinary": "/usr/bin/true", "agentDir": home.appendingPathComponent("native").path])
            _ = try! transport.upsertRuntime(agent, execution: .init(transport: .local, home: .existing(path: home.path),
                                                                    remoteResourcesDirectory: nil))
            let store = DeviceStore(transport: transport, peerID: peer)
            store.applyQuotaConfiguration(try! transport.list())
            return store
        }
        let local = make(0, peer: nil)
        let peer = make(1, peer: peerID)
        let hub = installDevices(stateDirectory: root, local: local, peerID: peerID, peer: peer)
        let navigator = SettingsNavigator()
        let controller = SettingsWindowController(store: local, navigator: navigator, hub: hub)
        guard let window = controller.window else { fail("无法打开环境设置") }
        navigator.select(.environments)
        guard let catalog = controller.currentPage as? CatalogSettingsController else { fail("缺少环境设置") }
        func expect(_ description: String, _ condition: () -> Bool) {
            let end = Date().addingTimeInterval(15)
            while Date() < end && !condition() { settle(window) }
            settle(window)
            require(condition(), description)
        }
        expect("同一个 ID 应只显示一行，并允许从两个节点接入") {
            guard let page = catalog.contentController else { return false }
            return page.table.numberOfRows == 1 && catalog.group?.paths.count == 2
        }
        SettingsRedesignCheck.capture(window, to: output, as: "network-environment")
        AppearancePreferences.shared.values.zoomPercent = 125
        settle(window)
        capture(window, to: output, as: "network-environment-125")
        guard let picker = nativeCheckControl(catalog.view, "environment-path", as: NSPopUpButton.self),
              picker.numberOfItems == 2 else { fail("同一环境的两条路径应出现在详情") }
        checkEnvironmentSummary(catalog.view, picker: picker)
        require(picker.itemTitles == ["本机", "合成执行设备"], "相同接入方式下应能从节点简称区分路径")
        require(picker.toolTip?.contains("直接运行") == true, "路径提示应保留连接方式")
        for (key, node) in [(":same", "本机"), (peerID + ":same", "合成执行设备")] {
            guard let row = nativeCheckControl(catalog.view, "environment-agent-" + key, as: NSButton.self) else {
                fail("缺少关联代理")
            }
            let values = nativeCheckViews(row).compactMap { ($0 as? NSTextField)?.stringValue }
            require(values.contains(node) && row.toolTip?.contains("直接运行") == true,
                    "同名代理应显示可区分的节点，悬停仍能查看完整路径")
        }
        picker.selectItem(at: 1)
        performAction(picker, description: "切换环境接入路径")
        expect("切换路径后必须使用远端的连接配置") {
            (catalog.contentController)?.store === peer && catalog.key?.peer == peerID
        }
        var replacement: String?
        peer.identify("local", change: EnvironmentIdentityChange(expected: id, replacement: nil)) { result in
            replacement = try? result.get()
            catalog.directory.refresh()
        }
        expect("克隆环境重新分配 ID 后应保留所选的远端路径") {
            guard let page = catalog.contentController, let replacement else { return false }
            return replacement != id && page.table.numberOfRows == 2 && page.store === peer
                && catalog.group?.primary.identity == replacement && catalog.group?.paths.count == 1
        }
        guard let related = nativeCheckControl(catalog.view, "environment-agent-" + peerID + ":same", as: NSButton.self) else { fail("缺少关联代理入口") }
        performAction(related, description: "定位所选环境的代理")
        settle(window)
        guard let agents = controller.currentPage as? AgentSettingsController else { fail("缺少代理目录") }
        require(agents.selection == NetworkAgentID(peer: peerID, id: "same") && agents.detail?.store === peer,
                "代理资源配置必须跟随所选路径")
        guard let table = nativeCheckControl(agents.view, "settings-agent-list", as: ToolTable.self),
              let filter = nativeCheckControl(agents.view, "agent-environment-filter", as: NSPopUpButton.self),
              let search = nativeCheckControl(agents.view, "agent-search", as: NSSearchField.self) else { fail("缺少代理搜索或筛选") }
        require(table.numberOfRows == 2 && filter.indexOfSelectedItem == 0, "进入代理页时仍应显示全部节点的代理")
        let position = nativeCheckControl(agents.view, "settings-agent-environment", as: NSPopUpButton.self)
        require(position?.titleOfSelectedItem == "合成执行设备", "远端直连的运行位置不能显示为本机")
        require(table.rows.map(\.detail) == ["本机", "合成执行设备"], "同名代理在侧栏应显示各自的运行位置")
        capture(window, to: output, as: "network-agents-125")
        checkAgentInspector(agents.view, home: homes[1].path)
        AppearancePreferences.shared.values.zoomPercent = 100
        settle(window)
        SettingsRedesignCheck.capture(window, to: output, as: "network-agents")
        checkAgentInspector(agents.view, home: homes[1].path)
        filter.selectItem(at: 2)
        performAction(filter, description: "按环境筛选代理")
        settle(window)
        require(table.numberOfRows == 1 && agents.detail?.store === peer, "按环境筛选错选了同 ID 的本机代理")
        filter.selectItem(at: 0)
        performAction(filter, description: "恢复全网代理")
        search.stringValue = "合成执行设备"
        agents.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: search))
        require(table.numberOfRows == 1 && agents.detail?.store === peer, "搜索应包含代理的接入节点")
        guard let reveal = nativeCheckControl(agents.view, "agent-show-environment", as: NSButton.self) else {
            fail("代理页缺少环境返回入口")
        }
        performAction(reveal, description: "从代理返回运行环境")
        settle(window)
        require(catalog.key?.peer == peerID, "返回后选中了与代理无关的路径")
        guard let replacement else { fail("克隆环境没有新标识") }
        peer.identify("local", change: EnvironmentIdentityChange(expected: replacement, replacement: id)) { _ in
            catalog.directory.refresh()
        }
        expect("重新关联后仍应使用远端路径") {
            catalog.group?.primary.identity == id && catalog.group?.paths.count == 2 && catalog.key?.peer == peerID
        }
        print("PASS 环境目录：两条路径归组、切换远端、拆分克隆、代理跟随路径、重新关联")
        navigator.select(.runtimes)
        guard let settings = controller.currentPage as? AgentSettingsController else { fail("缺少代理设置") }
        let key = NetworkAgentID(peer: peerID, id: "same")
        settings.reveal(key)
        settle(window)
        checkNetworkResources(homes: homes, local: local, target: key, settings: settings, directory: catalog.directory, output: output)
        checkResourceSourceObservations(output: output)
        // Change only the parent directory. The abbreviated labels are identical,
        // but the stored binding and the editor must use the new full path.
        let moved = homes[1].appendingPathComponent("另一个 目录/clone")
        try! FileManager.default.createDirectory(at: moved, withIntermediateDirectories: true)
        guard let field = nativeCheckControl(settings.view, "settings-agent-home-path", as: NSTextField.self),
              let searchField = nativeCheckControl(settings.view, "agent-search", as: NSSearchField.self),
              window.makeFirstResponder(field), let editor = field.currentEditor() as? NSTextView else {
            fail("无法进入主目录编辑")
        }
        editor.string = moved.path
        editor.didChangeText()
        require(window.makeFirstResponder(searchField), "编辑目录后应能返回代理搜索")
        expect("修改上级目录后，保存时不能丢掉完整路径") {
            peer.executionCatalog?.binding(for: AgentID("same")) == .bound(runtimeId: "local", home: .existing(path: moved.path))
        }
        let persisted = try! peer.transport!.executionCatalog()
        require(persisted.binding(for: AgentID("same")) == .bound(runtimeId: "local", home: .existing(path: moved.path)),
                "代理只显示短目录，但不能将省略号写入配置")
        require(local.executionCatalog?.binding(for: AgentID("same")) == .bound(runtimeId: "local", home: .existing(path: homes[0].path)),
                "保存目录不能影响另一个节点上的同名代理")
        guard let reopened = nativeCheckControl(settings.view, "settings-agent-home-path", as: NSTextField.self),
              window.makeFirstResponder(reopened) else { fail("保存后无法再次编辑主目录") }
        require(reopened.currentEditor()?.string == moved.path, "再次编辑时应看到新目录的完整路径")
        print("PASS 目录摘要：显示末级、编辑完整路径、同名目录换父级后正确保存")

        // Import completes on a different node. The navigator catches up
        // before that node publishes its updated catalog.
        navigator.open(.runtimes, peer: nil)
        settle(window)
        var imported = persisted.agents.first { $0.id == key.id }!
        imported.id = "new-import"
        imported.name = "Newly imported"
        let destination = NetworkAgentID(peer: peerID, id: imported.id)
        settings.reveal(destination)
        navigator.open(.runtimes, peer: peerID)
        settle(window)
        var olderReadSettled = false
        peer.refreshExecutionCatalog { _ in olderReadSettled = true }
        peer.applyConfirmedAgent(imported)
        expect("远端导入后不能错选该设备上已有的代理，较早目录读取也不能覆盖确认结果") {
            olderReadSettled && peer.agentSummaries.contains(where: { $0.id == imported.id })
                && settings.selection == destination && settings.detail?.store === peer
        }
        print("PASS 跨节点导入：目录回执晚于导航时仍定位到新代理")
        window.close()
    }

    private static func checkEnvironmentSummary(_ root: NSView, picker: NSPopUpButton) {
        guard let name = nativeCheckControl(root, "agent-runtime-name", as: NSTextField.self),
              let command = nativeCheckControl(root, "agent-runtime-run-command", as: NSButton.self) else {
            fail("路径选择器上方应保留环境名和运行命令")
        }
        let heading = name.convert(name.bounds, to: root)
        let action = command.convert(command.bounds, to: root)
        require(heading.maxX <= action.minX && !heading.intersects(picker.convert(picker.bounds, to: root)),
                "环境标题、运行命令和当前路径不能重叠")
        // A route also appears in its related agent row. In the heading it
        // should occur only once, as the selectable path.
        let labels = nativeCheckViews(root).compactMap { $0 as? NSTextField }
        let repeated = labels.filter { label in
            label.stringValue == picker.titleOfSelectedItem && !label.isHiddenOrHasHiddenAncestor
                && !label.isDescendant(of: picker)
                && abs(label.convert(label.bounds, to: root).midY - heading.midY)
                     < abs(picker.convert(picker.bounds, to: root).midY - heading.midY)
        }
        require(repeated.isEmpty, "环境标题下重复显示了已经能在当前路径中选择的节点")
    }

    private static func checkAgentInspector(_ root: NSView, home: String) {
        guard let field = nativeCheckControl(root, "settings-agent-home-path", as: NSTextField.self),
              let model = nativeCheckControl(root, "settings-agent-model", as: NSPopUpButton.self),
              let effort = nativeCheckControl(root, "settings-agent-effort", as: NSPopUpButton.self),
              let issue = nativeCheckControl(root, "runtime-health-same", as: NSTextField.self),
              let retry = nativeCheckControl(root, "runtime-health-redetect-same", as: NSButton.self)
        else { fail("代理摘要缺少直接编辑项或安装检查动作") }
        let text = issue.convert(issue.bounds, to: root)
        let action = retry.convert(retry.bounds, to: root)
        require(text.maxX <= action.minX && abs(text.midY - action.midY) < 3,
                "安装问题和重新检测应在同一行，按钮不能挡住说明")
        let models = model.convert(model.bounds, to: root)
        let efforts = effort.convert(effort.bounds, to: root)
        require(min(action.height, models.height, efforts.height) >= 20, "操作区不能缩到仅有文字高度")
        require(!models.intersects(efforts) && abs(models.maxX - efforts.maxX) < 2,
                "模型与推理强度选择器应对齐且互不遮挡")
        require(field.isEditable && field.objectValue as? String == home && field.toolTip == home,
                "主目录完整值或提示丢失：\(field.stringValue)，\(field.toolTip ?? "无")")
        require(field.stringValue == "…/clone", "主目录在浏览时只显示末级：\(field.stringValue)")
        guard let program = nativeCheckControl(root, "settings-agent-editor-program", as: NSButton.self),
              let folders = nativeCheckControl(root, "settings-agent-editor-directories", as: NSButton.self) else {
            fail("代理设置缺少程序或配置目录")
        }
        require(program.toolTip == "/usr/bin/true" && folders.toolTip == home + "/native",
                "短文件名必须保留完整路径提示")
        let values = nativeCheckViews(folders).compactMap { ($0 as? NSTextField)?.stringValue }
        require(values.contains("…/clone/native"), "配置目录应显示能辨认的末两级")
        guard let window = field.window, window.makeFirstResponder(field), let editor = field.currentEditor() else {
            fail("主目录在简洁布局中也应接收键盘焦点")
        }
        require(editor.string == home, "进入目录编辑后出现了截断符")
        require(window.makeFirstResponder(model) && field.currentEditor() == nil, "切换到模型控件后主目录未交还焦点")
    }
}
#endif
