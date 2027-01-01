#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    static func checkRouteEditor(store: DeviceStore, parent: NSWindow, output: URL) {
        guard store.isPreview, let primary = store.providers.first?.models.first else { fail("路由检查需要合成模型") }
        let first = primary.recordKey
        let second = "route-editor-second-model"
        let third = "route-editor-third-model"
        let modelIDs = [primary.providerModelId, primary.providerModelId.uppercased(), "model-2"]
        let extraModels = ["代码审查", "文档摘要", "日常对话"].enumerated().map { index, name in
            ProviderModel(recordKey: "route-editor-extra-\(index)", providerModelId: modelIDs[index],
                          nickname: name, contextWindow: 4096, maxOutputTokens: 2048)
        }
        let provider = ProviderDraft(id: "route-editor-provider", name: "备用 AI 服务", protocol: .messages,
            endpoint: "https://example.invalid/v1", executionBackend: .http, requestProfile: .native,
            authenticationSource: .apiKey, quotaSource: .none,
            models: [ProviderModel(recordKey: second, providerModelId: "analysis", nickname: "长上下文推理模型", contextWindow: 8192, maxOutputTokens: 4096),
                     ProviderModel(recordKey: third, providerModelId: "fast", nickname: "快速响应", contextWindow: 4096, maxOutputTokens: 2048)] + extraModels,
            quotaLimits: [QuotaLimit(windowId: "window:604800", maxUsedPercent: 80, dailyPercent: 14)], codexClientVersion: nil)
        store.saveProvider(provider, authenticationEdit: .keep)
        defer { store.deleteProvider(id: provider.id) }
        let route = ModelRoute(recordKey: "route-editor-check", name: "按权重分配", members: [first, second],
                               strategy: .weight, weights: [first: 1, second: 3], sticky: true)
        store.saveModelRoute(route)
        defer { store.deleteModelRoute(route.recordKey) }
        let editor = ModelRouteEditorController(store: store, route: route, dismiss: {})
        let size = SettingsControls.sheetSize(ModelRouteEditorController.sheetSize, in: parent)
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                  styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentViewController = editor
        window.setContentSize(size)
        defer { window.close() }
        settle(window)
        func control<T: NSView>(_ id: String, _ type: T.Type) -> T {
            guard let view = descendants(editor.view).first(where: { $0.accessibilityIdentifier() == id }) as? T else {
                fail("模型路由编辑器缺少 \(id)")
            }
            return view
        }
        func setWeight(_ row: Int, _ text: String) {
            let field = control("model-route-weight-\(row)", ToolField.self)
            field.stringValue = text
            field.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: field))
        }
        func share(_ row: Int) -> String { control("model-route-weight-share-\(row)", NSTextField.self).stringValue }
        let table = control("model-route-members", RouteMemberTable.self)
        let save = control("model-route-save", NSButton.self)
        let strategy = control("model-route-strategy", NSPopUpButton.self)
        let sticky = control("model-route-sticky", NSPopUpButton.self)
        let weightOption = strategy.indexOfSelectedItem
        require(strategy.numberOfItems == RoutingStrategy.allCases.count && strategy.titleOfSelectedItem == "按权重" &&
                sticky.indexOfSelectedItem == 1, "路由编辑没有还原策略和会话保持设置")
        require(table.enclosingScrollView?.borderType == .noBorder && table.enclosingScrollView?.drawsBackground == false
                && table.backgroundColor.alphaComponent == 0, "路由模型表应与分组共用背景")
        require(save.isEnabled && share(0) == "25%" && share(1) == "75%", "模型路由权重占比不正确")
        let name = control("model-route-name", ToolField.self)
        let weight = control("model-route-weight-1", ToolField.self)
        require(name.currentEditor() == nil, "编辑已有路由时不应立即选中名称")
        for value in [name, control("model-route-weight-0", ToolField.self), weight] {
            require(value.isEditable && !value.isBezeled && !value.isBordered && !value.drawsBackground,
                    "路由名称和权重应直接在原值上编辑，不应常驻输入框")
        }
        SettingsRedesignCheck.capture(window, to: output, as: "settings-route-editor")
        func startEditing(_ value: ToolField) -> NSTextView {
            let point = NSPoint(x: value.bounds.maxX - 6, y: value.bounds.midY)
            guard let hit = editor.view.hitTest(value.convert(point, to: editor.view.superview)),
                  hit === value || hit.isDescendant(of: value) else {
                fail("点击当前值应命中编辑控件，不能被行选择盖住")
            }
            func mouse(_ type: NSEvent.EventType) -> NSEvent {
                NSEvent.mouseEvent(with: type, location: value.convert(point, to: nil), modifierFlags: [],
                                   timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                                   context: nil, eventNumber: 1, clickCount: 1, pressure: type == .leftMouseDown ? 1 : 0)!
            }
            NSApp.postEvent(mouse(.leftMouseUp), atStart: true)
            hit.mouseDown(with: mouse(.leftMouseDown))
            guard let fieldEditor = value.currentEditor() as? NSTextView else {
                fail("点一次当前值就应能原位编辑，无需先选中模型行")
            }
            require(!fieldEditor.drawsBackground || fieldEditor.backgroundColor.alphaComponent == 0,
                    "点入名称或权重时，原值下方不能多出一块输入框底色")
            return fieldEditor
        }
        let initialFrame = weight.convert(weight.bounds, to: table)
        let nameEditor = startEditing(name)
        nameEditor.insertText("开发分配", replacementRange: NSRange(location: 0, length: nameEditor.string.utf16.count))
        nameEditor.selectAll(nil)
        SettingsRedesignCheck.capture(window, to: output, as: "settings-route-name-editing")
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        let weightEditor = startEditing(weight)
        require(table.selectedRow == 1 && control("model-route-remove", NSButton.self).isEnabled,
                "点另一行的权重后，移除操作应作用于正在编辑的模型")
        weightEditor.insertText("1", replacementRange: NSRange(location: 0, length: weightEditor.string.utf16.count))
        settle(window)
        require(name.stringValue == "开发分配" && share(0) == "50%" && share(1) == "50%",
                "从名称移到权重后，应保留名称，并按输入实时更新两行占比")
        require(weight.currentEditor() === weightEditor && weightEditor.selectedRange().location == 1 &&
                weight.convert(weight.bounds, to: table) == initialFrame,
                "重算占比不应让权重值跳动或丢失插入点")
        require(store.gateway.routes.first { $0.recordKey == route.recordKey } == route,
                "编辑中的名称和权重不得提前改写已保存的路由")
        weightEditor.selectAll(nil)
        SettingsRedesignCheck.capture(window, to: output, as: "settings-route-weight-editing")
        require(window.makeFirstResponder(table), "结束编辑后应能回到模型列表")
        table.deselectAll(nil)
        guard window.makeFirstResponder(weight),
              let keyboardEditor = weight.currentEditor() as? NSTextView else { fail("权重应支持键盘焦点") }
        require(table.selectedRow == 1, "键盘进入权重也应选中对应的模型行")
        require(!keyboardEditor.drawsBackground || keyboardEditor.backgroundColor.alphaComponent == 0,
                "用键盘进入权重时也应保留行内编辑样式")
        keyboardEditor.insertText("3", replacementRange: NSRange(location: 0, length: keyboardEditor.string.utf16.count))
        require(window.makeFirstResponder(table) && share(0) == "25%" && share(1) == "75%",
                "结束行内编辑后占比应与草稿一致")
        checkRouteColumns(in: editor.view, table: table, rows: [0, 1])
        guard let detail = parent.contentView,
              let compaction = nativeCheckControl(detail, "model-config-auto-compaction", as: NSButton.self) else {
            fail("已保存路由应能从详情直接设置压缩")
        }
        require(!compaction.isEnabled && compaction.toolTip == "当前设备不可写。", "只读设备应保留压缩入口并说明原因")
        let proportion = control("model-route-weight-share-1", NSTextField.self)
        let shareEdge = proportion.convert(proportion.bounds, to: table).maxX
        setWeight(1, String(UInt32.max))
        settle(window)
        require(share(0) == "<1%" && share(1) == ">99%", "有效的小权重不能显示成完全不参与分配")
        require(weight.visibleRect.width >= weight.attributedStringValue.size().width &&
                abs(proportion.convert(proportion.bounds, to: table).maxX - shareEdge) < 1,
                "合法长权重应能完整读出，不能挤走占比")
        capture(window, to: output, as: "settings-route-weight-range")
        setWeight(1, "")
        require(!save.isEnabled && weight.placeholderString?.isEmpty == false, "权重清空后应能找到原来可编辑的位置")
        setWeight(1, "3")
        checkRouteReorder(table, window: window, output: output)
        setWeight(0, "0")
        require(!save.isEnabled, "权重为零时应禁止保存")
        let plus = control("model-route-add", NSButton.self)
        let beforeAdd = table.convert(table.bounds, to: nil)
        withRouteAdditions(editor, anchor: plus) { picker, popup in
            let search = nativeCheckControl(picker, "model-choices-search", as: NSSearchField.self)
            nativeCheckEdit(search, value: primary.providerModelId)
            settle(popup)
            let current = nativeCheckControl(picker, "model-choice-" + first, as: NSButton.self)
            let alternative = nativeCheckControl(picker, "model-choice-" + extraModels[0].recordKey, as: NSButton.self)
            require(current?.state == .on && current?.isEnabled == false && alternative?.isEnabled == true,
                    "同 ID 的其他提供商应能单独追加")
            alternative?.performClick(nil)
            nativeCheckEdit(search, value: "")
            selectRouteGrouping("按提供商", in: picker, window: popup)
            let included = nativeCheckControl(picker, "model-choice-" + second, as: NSButton.self)
            require(included?.state == .on && included?.isEnabled == false, "添加列表应标明已在路由中的模型并阻止重复添加")
            let candidate = nativeCheckControl(picker, "model-choice-" + third, as: NSButton.self)
            require(candidate?.state == .off, "尚未添加的模型应可选择")
            candidate?.performClick(nil)
            settle(popup)
            SettingsRedesignCheck.capture(popup, to: output, as: "settings-route-add")
            nativeCheckClick(nativeCheckButton(picker, "取消"))
        }
        settle(window)
        require(table.window === window && table.convert(table.bounds, to: nil) == beforeAdd &&
                table.members == [first, second] && !save.isEnabled && control("model-route-weight-0", ToolField.self).stringValue == "0",
                "关闭添加面板应保持列表原位、顺序和非法权重草稿")
        for index in 0..<strategy.numberOfItems where index != weightOption {
            strategy.selectItem(at: index)
            performAction(strategy, description: "切换非权重策略")
            require(save.isEnabled && table.weights == [:], "非权重策略不应校验或保存权重草稿")
        }
        strategy.selectItem(at: weightOption)
        performAction(strategy, description: "切回权重策略")
        settle(window)
        require(!save.isEnabled && control("model-route-weight-0", ToolField.self).stringValue == "0", "切回权重策略后必须还原非法草稿")
        sticky.selectItem(at: 2)
        performAction(sticky, description: "关闭会话保持")
        table.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
        require(window.makeFirstResponder(table), "无法用键盘调整模型顺序")
        window.firstResponder?.keyDown(with: listCheckKey(window, code: 126, text: String(UnicodeScalar(NSUpArrowFunctionKey)!),
                                                          flags: [.function, .option]))
        settle(window)
        require(!save.isEnabled && table.members == [second, first] && control("model-route-weight-1", ToolField.self).stringValue == "0",
                "重排后必须保留原模型的非法输入并禁止保存")
        setWeight(1, "3")
        require(save.isEnabled && share(0) == "50%" && share(1) == "50%", "修复权重后应立即刷新所有占比并恢复保存")
        func toggleBackup() {
            let menu = NSMenu()
            table.appendMemberActions(to: menu, key: first)
            let index = menu.indexOfItem(withTitle: "仅作后备")
            guard index >= 0 else { fail("成员菜单缺少后备选项") }
            menu.performActionForItem(at: index)
            settle(window)
        }
        toggleBackup()
        require(share(0) == "100%" && share(1) == "100%", "后备不应分摊常用成员的权重")
        toggleBackup()
        require(share(0) == "50%" && share(1) == "50%", "取消后备应恢复同一组的权重分配")
        performAction(control("model-route-limits", NSButton.self), description: "查看限额")
        settle(window)
        let mode = control("route-inherit-route-editor-provider-window:604800", ToolPicker.self)
        require(mode.indexOfSelectedItem == 0, "新路由应沿用提供商上限")
        mode.selectItem(at: 1)
        performAction(mode, description: "自定路由限额")
        settle(window)
        let daily = control("quota-daily-window:604800", ToolPicker.self)
        require(daily.titleOfSelectedItem == "14%", "自定时应从当前生效的每日上限开始")
        daily.selectItem(withTitle: "20%")
        performAction(daily, description: "修改每日上限")
        settle(window)
        capture(window, to: output, as: "settings-route-limits")
        performAction(control("route-limits-done", NSButton.self), description: "返回路由编辑")
        settle(window)
        performAction(save, description: "保存合成路由")
        settle(parent)
        let saved = store.gateway.routes.first { $0.recordKey == route.recordKey }
        require(saved?.quotaLimits[provider.id]?.first?.dailyPercent == 20
                && store.providers.first { $0.id == provider.id }?.quotaLimits.first?.dailyPercent == 14,
                "路由限额必须单独保存，不能改写提供商")
        require(saved?.members == [second, first] && saved?.weights == [first: 3, second: 3], "保存后模型顺序或权重不正确")
        require(saved?.strategy == .weight && saved?.sticky == false && saved?.name == "开发分配",
                "保存后路由名称、策略或会话保持设置不正确")
        guard let root = parent.contentView else { fail("路由概览未挂载") }
        func overview() -> [String] {
            descendants(root).compactMap { ($0 as? NSTextField)?.stringValue }
        }
        let deadline = Date().addingTimeInterval(2)
        while !overview().contains("开发分配"), Date() < deadline { settle(parent) }
        let labels = overview()
        let warnings = labels.filter { $0.contains("尚未配置认证，暂不分配请求") }
        require(warnings.count == 1 && warnings[0].contains("全部模型"), "所有成员因同一原因暂停时，概览应标明范围并只提示一次")
        SettingsRedesignCheck.capture(parent, to: output, as: "settings-route-weighted")
        require(labels.contains("开发分配") && labels.filter { $0 == "50%" }.count == 2,
                "保存后路由概览应显示新名称和两个 50%，不能保留之前的权重")
        SettingsRowGeometryCheck.checkValueInk(in: root, expecting: ["50%"])
        checkNewRoute(store: store, first: first, second: second, window: window, output: output)
        checkRouteModelGroups(store: store, primary: primary, alternative: extraModels[0], other: second, window: window, output: output)
        checkLongRoute(store: store, keys: [first, second, third] + extraModels.map(\.recordKey), window: window, output: output)
    }

    static func checkRouteColumns(in root: NSView, table: RouteMemberTable, rows: [Int]) {
        func columnEdge(_ view: NSView) -> CGFloat {
            table.convert(view.alignmentRect(forFrame: view.frame), from: view.superview).maxX
        }
        for (column, heading) in [("weight", "权重值"), ("weight-share", "占比")] {
            guard let label = descendants(root).compactMap({ $0 as? NSTextField }).first(where: { $0.stringValue == heading }) else {
                fail("路由模型缺少「\(heading)」列标题")
            }
            let headerEdge = columnEdge(label)
            let edges = rows.map { index -> CGFloat in
                guard let field = nativeCheckControl(root, "model-route-\(column)-\(index)", as: NSTextField.self) else {
                    fail("可见模型缺少「\(heading)」值")
                }
                let center = table.convert(field.bounds, from: field).midY
                require(abs(center - table.rect(ofRow: index).midY) <= 1, "「\(heading)」应相对成员整行居中")
                return columnEdge(field)
            }
            require(edges.allSatisfy { abs($0 - headerEdge) < 2 },
                    "模型名称或滚动条不应挤偏「\(heading)」列。表头 \(headerEdge)，数据 \(edges)")
        }
    }

    private static func withRouteAdditions(_ editor: ModelRouteEditorController, anchor: NSButton,
                                             check: (NSView, NSWindow) -> Void) {
        let popup = OffscreenMessageEditorWindow(contentRect: .zero, styleMask: [.borderless], backing: .buffered, defer: true)
        popup.isReleasedWhenClosed = false
        defer { editor.presentAddForCheck = nil; popup.close() }
        editor.presentAddForCheck = { content, source in
            require(source === anchor, "添加面板必须跟随列表下方的加号")
            popup.contentViewController = content
            popup.setContentSize(content.preferredContentSize)
        }
        nativeCheckClick(anchor)
        settle(popup)
        guard let picker = popup.contentView,
              let search = nativeCheckControl(picker, "model-choices-search", as: NSSearchField.self),
              search.currentEditor() != nil else { fail("打开添加面板后应能直接搜索") }
        check(picker, popup)
    }

    private static func checkNewRoute(store: DeviceStore, first: String, second: String, window: NSWindow, output: URL) {
        let draft = ModelRoute(recordKey: "", name: "", members: [], strategy: .smart, weights: [:], sticky: nil)
        let editor = ModelRouteEditorController(store: store, route: draft, dismiss: {})
        let size = window.contentView!.bounds.size
        window.contentViewController = editor
        window.setContentSize(size)
        settle(window)
        let before = store.gateway.routes
        func button(_ id: String) -> NSButton {
            guard let button = nativeCheckControl(editor.view, id, as: NSButton.self) else { fail("缺少路由操作 \(id)") }
            return button
        }
        func pick(_ key: String) {
            button("model-choice-" + key).performClick(nil)
            settle(window)
        }
        func apply() {
            nativeCheckClick(button("model-route-apply-selection"))
            settle(window)
        }
        require(!button("model-route-apply-selection").isEnabled && nativeCheckButton(editor.view, "保存") == nil,
                "尚未勾选模型不能进入配置或写入路由")
        capture(window, to: output, as: "settings-route-create-models")
        selectRouteGrouping("按提供商", in: editor.view, window: window)
        pick(first)
        let search = nativeCheckControl(editor.view, "model-choices-search", as: NSSearchField.self)!
        nativeCheckEdit(search, value: "analysis")
        settle(window)
        pick(second)
        require(nativeCheckText(in: editor.view).contains("已选 2 项，含筛选外 1 项"), "搜索时应说明已选项中还有哪些不在结果里")
        capture(window, to: output, as: "settings-route-create-search")
        apply()
        let members = nativeCheckControl(editor.view, "model-route-members", as: RouteMemberTable.self)!
        require(members.members == [first, second] && !button("model-route-save").isEnabled && store.gateway.routes == before,
                "下一步应只把勾选结果送入草稿")
        let name = nativeCheckControl(editor.view, "model-route-name", as: ToolField.self)!
        guard !name.isBezeled && !name.isBordered && !name.drawsBackground,
              let fieldEditor = name.currentEditor() as? NSTextView else {
            fail("新建进入分配设置后，空名称应已获得行内编辑焦点")
        }
        fieldEditor.insertText("日常开发", replacementRange: fieldEditor.selectedRange())
        var visited = Set<ObjectIdentifier>()
        while let focus = window.firstResponder, focus !== members, visited.insert(ObjectIdentifier(focus)).inserted {
            focus.keyDown(with: listCheckKey(window, code: 48, text: "\t"))
        }
        require(window.firstResponder === members, "填写新路由名称后，应能用 Tab 进入模型列表")
        members.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        nativeCheckClick(button("model-route-remove"))
        settle(window)
        require(name.stringValue == "日常开发" && members.members == [second] && store.gateway.routes == before,
                "更新选择应保留名称且不得提前保存")
        require(nativeCheckControl(editor.view, "model-route-handle-" + second, as: NSImageView.self) == nil &&
                members.tableView(members, pasteboardWriterForRow: 0) == nil && members.reorderHint.isHidden &&
                members.accessibilityHelp()?.contains("⌥") != true,
                "只有一个模型时不应提示排序、显示手柄或启动拖动")
        withRouteAdditions(editor, anchor: button("model-route-add")) { picker, popup in
            let search = nativeCheckControl(picker, "model-choices-search", as: NSSearchField.self)
            nativeCheckEdit(search, value: store.routeMember(first)!.model.providerModelId)
            settle(popup)
            guard let firstChoice = nativeCheckControl(picker, "model-choice-" + first, as: NSButton.self) else {
                fail("移除后应能重新添加同一模型")
            }
            firstChoice.performClick(nil)
            settle(popup)
            nativeCheckClick(nativeCheckButton(picker, "添加"))
        }
        settle(window)
        require(members.selectedRow == 1 && window.firstResponder === members && store.gateway.routes == before,
                "添加后应聚焦新成员，创建前不得改写已保存路由")
        require(members.accessibilityHelp()?.contains("⌥") == true, "追加第二个模型后应重新提供键盘调整顺序的提示")
        require(members.members == [second, first] && nativeCheckText(in: editor.view).contains(where: { $0.contains("取自「长上下文推理模型」") }),
                "追加成员后应指明决定上下文的首个模型")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-route-create")
        nativeCheckClick(button("model-route-save"))
        settle(window)
        guard let saved = store.gateway.routes.first(where: { $0.name == "日常开发" }) else { fail("未创建路由") }
        require(saved.members == [second, first] && saved.sticky == nil && saved.strategy == .smart, "创建后应持久化选择和策略")
        store.deleteModelRoute(saved.recordKey)
    }
}
#endif
