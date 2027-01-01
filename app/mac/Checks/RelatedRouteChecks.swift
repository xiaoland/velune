#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    static func relatedTable(_ panel: RemovalReviewPanel) -> ToolTable {
        settle(panel)
        guard let table = nativeCheckControl(panel.contentView!, "removal-impacts", as: ToolTable.self) else {
            fail("没有列出会被修改的对象：\(nativeCheckText(in: panel.contentView!))")
        }
        let visible = table.visibleRect
        require(visible.width > 260 && visible.height >= table.rowHeight - 1,
                "关联列表至少要能看到一整项，当前可见 \(visible)，窗口 \(panel.frame)")
        let edges = nativeCheckViews(table).compactMap { $0 as? NSButton }.compactMap { button -> CGFloat? in
            guard button.accessibilityIdentifier().hasPrefix("removal-edit-"), !button.visibleRect.isEmpty else { return nil }
            return button.convert(button.bounds, to: table).maxX
        }
        require(!edges.isEmpty && edges.allSatisfy { abs($0 - edges[0]) <= 1 && (0...18).contains(visible.maxX - $0) },
                "名称长短和编辑状态不应让操作列左右跳动：\(edges)，列表 \(visible)")
        return table
    }

    static func confirmRemoval(_ panel: RemovalReviewPanel) -> NSButton {
        guard let button = nativeCheckControl(panel.contentView!, "removal-confirm", as: NSButton.self),
              !button.visibleRect.isEmpty, button.keyEquivalent.isEmpty, button.hasDestructiveAction else {
            fail("删除动作应始终可见，不能按回车误删")
        }
        return button
    }

    static func relatedEditor(_ id: RelatedEditorID, in review: RemovalReviewPanel, usingReturn: Bool = false) -> NSPanel {
        let list = relatedTable(review)
        guard let index = list.rows.firstIndex(where: { $0.id == id.rowID }) else { fail("关联列表没有目标项 \(id)") }
        list.scrollRowToVisible(index)
        settle(review)
        if usingReturn {
            require(review.makeFirstResponder(list), "关联列表应可用键盘操作")
            list.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
            list.keyDown(with: listCheckKey(review, code: 36, text: "\r"))
        } else {
            let edit = nativeCheckControl(list, "removal-edit-" + id.rowID, as: NSButton.self)
            require(edit?.visibleRect.isEmpty == false, "关联操作被挤出可见范围")
            nativeCheckClick(edit)
        }
        guard let panel = RelatedEditorWindows.shared.window(for: id) else { fail("未打开所选关联对象的窗口：\(id)") }
        settle(panel)
        require(panel.styleMask.contains(.utilityWindow) && panel.isFloatingPanel && panel.worksWhenModal &&
                panel.canBecomeKey && panel.sheetParent == nil && !confirmRemoval(review).isEnabled,
                "工作窗应独立于原表单，编辑时不能连带删除当前对象")
        return panel
    }

    static func waitForRelatedChange(_ window: NSWindow, _ message: String, until ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(12)
        // A queued refresh can start while AppKit processes the preceding result.
        repeat {
            let wasReady = ready()
            settle(window)
            if wasReady && ready() { return }
        } while Date() < deadline
        fail("\(message) \(nativeCheckText(in: window.contentView!).suffix(12))")
    }

    /// Back this flow with the real core. A simulator that removes a provider
    /// but never prunes a route cannot verify what the confirmation promises.
    static func checkRelatedRoutes(_ home: URL, output: URL) {
        let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
        let gateway = try! transport.list().gateways.first?.id ?? "default"
        let store = DeviceStore(transport: transport)
        func provider(_ id: String, _ ids: [String]) -> ProviderSummary {
            let draft = ProviderDraft(id: id, name: id, protocol: .messages, endpoint: "http://127.0.0.1:1/v1",
                executionBackend: .http, requestProfile: .native, authenticationSource: .apiKey, quotaSource: .none,
                models: ids.map { ProviderModel(recordKey: "", providerModelId: $0, nickname: "",
                                               contextWindow: 8192, maxOutputTokens: 4096) },
                quotaLimits: [], codexClientVersion: nil)
            let saved = try! transport.saveProvider(gatewayID: gateway, provider: draft, authenticationEdit: .setApiKey(value: "synthetic"))
            store.applyGatewayUpdate(saved)
            return store.providers.first { $0.id == id }!
        }
        let source = provider("primary", ["shared", "second", "last", "unused"])
        let alternate = provider("secondary", ["shared"]).models[0].recordKey
        let first = source.models[0].recordKey, second = source.models[1].recordKey, last = source.models[2].recordKey
        func route(_ id: String, _ title: String, _ keys: [String]) -> RelatedEditorID {
            let item = ModelRoute(recordKey: id, name: title, members: keys, strategy: .order, weights: [:], sticky: true)
            store.applyGatewayUpdate(try! transport.saveModelRoute(gatewayID: gateway, route: item))
            return RelatedEditorID(kind: .route(gateway: gateway), peer: nil, id: id)
        }
        let solo = route("solo-route", "本机开发", [first])
        let mixed = route("shared-route", "worker", [alternate, first])
        let both = route("pair-route", "代码复核", [first, second])
        let other = route("other-route", "同名模型", [alternate])
        let untouched = route("last-route", "最后一项", [last])
        func current(_ key: RelatedEditorID) -> ModelRoute? { store.gateway.routes.first { $0.recordKey == key.id } }
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(x: 0, y: 0, width: 685, height: 550),
                                                 styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        var saved = false
        let form = ProviderEditorController(store: store, provider: source, dismiss: { saved = true })
        window.contentViewController = form
        window.setContentSize(NSSize(width: 685, height: 550))
        settle(window)
        guard let list = nativeCheckControl(form.view, "provider-editor-list", as: ToolTable.self),
              let name = nativeCheckViews(form.view).compactMap({ $0 as? ToolField }).first(where: { $0.stringValue == source.name })
        else { fail("无法编辑提供商名称") }
        nativeCheckEdit(name, value: "保留的草稿")
        func remove(_ key: String) -> RemovalReviewPanel {
            let model = form.models.first { $0.recordKey == key }!
            let index = list.rows.firstIndex { $0.id == model.id.uuidString }!
            list.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
            settle(window)
            let button = descendants(form.view).compactMap { $0 as? NSButton }.first { $0.accessibilityLabel() == "移除模型…" }
            nativeCheckClick(button)
            guard let panel = form.removalReview else { fail("移除模型缺少影响确认") }
            settle(panel)
            return panel
        }
        let quiet = remove(source.models[3].recordKey)
        require(nativeCheckControl(quiet.contentView!, "removal-impacts", as: ToolTable.self) == nil &&
                confirmRemoval(quiet).isEnabled && !nativeCheckText(in: quiet.contentView!).contains("路由修改单独保存。"),
                "没有关联时只需确认移除，不应保留空列表和编辑说明")
        quiet.cancelOperation(nil)
        require(form.removalReview == nil, "取消后不应残留之前的确认框")
        let review = remove(first)
        let rows = relatedTable(review)
        require(rows.rows.count == 3 && rows.rows.first?.id == solo.rowID && rows.rows.first?.detail == "将删除路由" &&
                rows.rows.filter { $0.detail == "剩 1 个模型" }.count == 2,
                "按记录键列出受影响的路由，优先显示会被删除的路由。同名备用模型不应混入。")
        capture(review, to: output, as: "provider-model-removal")
        let one = relatedEditor(solo, in: review, usingReturn: true)
        guard let members = nativeCheckControl(one.contentView!, "model-route-members", as: RouteMemberTable.self) else {
            fail("没有使用路由编辑器")
        }
        members.appendMembers([alternate])
        nativeCheckEdit(nativeCheckControl(one.contentView!, "model-route-name", as: ToolField.self), value: "本机开发备用")
        let two = relatedEditor(mixed, in: review)
        require(nativeCheckControl(two.contentView!, "model-route-members", as: RouteMemberTable.self)?.selectedRow == 1,
                "应直接定位受影响的模型，不能默认选第一行")
        require(two !== one && two.frame.origin != one.frame.origin &&
                relatedEditor(solo, in: review) === one && members.members == [first, alternate] && members.selectedRow == 1,
                "同一对象应恢复已有窗口及草稿，另一条路由应可并行打开")
        nativeCheckClick(nativeCheckControl(one.contentView!, "model-route-save", as: NSButton.self))
        waitForRelatedChange(review, "路由保存后原提示的后果未更新") {
            rows.rows.contains { $0.title == "本机开发备用" && $0.detail == "剩 1 个模型" }
        }
        require(current(solo)?.members == [first, alternate] && !confirmRemoval(review).isEnabled,
                "一个窗口保存时不应丢掉另一个窗口")
        let draft = nativeCheckControl(two.contentView!, "model-route-name", as: ToolField.self)
        nativeCheckEdit(draft, value: "尚未提交")
        _ = route(mixed.id, "别处已修改", [first, alternate])
        waitForRelatedChange(review, "编辑中另一处保存同一条路由后，旧草稿仍会覆盖新版本") {
            nativeCheckText(in: two.contentView!).contains("这条路由已更改或删除，请重新打开。") &&
                nativeCheckControl(two.contentView!, "model-route-save", as: NSButton.self)?.isEnabled == false
        }
        require(draft?.stringValue == "尚未提交" && current(mixed)?.name == "别处已修改", "版本变化时应保留本地草稿和已保存的新版本")
        nativeCheckClick(nativeCheckButton(two.contentView!, "取消"))
        settle(review)
        require(confirmRemoval(review).isEnabled && RelatedEditorWindows.shared.window(for: mixed) == nil, "最后一个窗口关闭后仍不能继续")
        review.cancelOperation(nil)
        require(form.models.count == 4 && form.name == "保留的草稿" && current(solo)?.name == "本机开发备用",
                "取消原操作应保留提供商草稿和已独立保存的路由")
        nativeCheckClick(confirmRemoval(remove(first)))
        settle(window)
        let next = remove(second)
        require(relatedTable(next).rows.map(\.id) == [both.rowID] && relatedTable(next).rows.first?.detail == "将删除路由",
                "连续移除两个模型时，不能把草稿里已经移除的模型算作剩余成员")
        nativeCheckClick(confirmRemoval(next))
        settle(window)
        require(form.models.count == 2 && store.providers.first { $0.id == source.id }?.models.count == 4,
                "移除模型只能先改提供商草稿")
        let late = (1...9).map { route("late-route-\($0)", "刚加入的路由 \($0) · 每日构建与跨设备回归测试的长名称配置", [first]) }
        waitForRelatedChange(window, "提供商草稿仍无法提交") { form.saveUnavailableReason == nil }
        form.commit()
        guard let revised = form.removalReview else { fail("保存前未发现新引用") }
        let changed = relatedTable(revised)
        require(!saved && changed.rows.map(\.id) == late.map(\.rowID), "只应再次确认新出现的后果")
        require(changed.visibleRect.height < changed.rowHeight * CGFloat(late.count), "长列表应在确认框内滚动")
        let lastPanel = relatedEditor(late.last!, in: revised)
        nativeCheckClick(nativeCheckButton(lastPanel.contentView!, "取消"))
        settle(revised)
        require(changed.selection == [late.last!.rowID] && changed.visibleRect.intersects(changed.rect(ofRow: late.count - 1)),
                "返回后应保留最后一次编辑的行和滚动位置")
        nativeCheckClick(confirmRemoval(revised))
        waitForRelatedChange(window, "关联路由修改后，提供商草稿未能保存") { saved && !store.isUpdatingProviders }
        require(current(solo)?.members == [alternate] && current(mixed)?.members == [alternate] &&
                current(both) == nil && late.allSatisfy { current($0) == nil } && current(other)?.members == [alternate] &&
                store.providers.first { $0.id == source.id }?.name == "保留的草稿", "实际删除结果与确认提示不一致")

        let settings = ProviderSettingsController(store: store)
        window.contentViewController = settings
        window.setContentSize(NSSize(width: 760, height: 540))
        settings.reveal(device: store, id: source.id, metric: nil)
        settle(window)
        nativeCheckClick(descendants(settings.view).compactMap { $0 as? NSButton }.first { $0.accessibilityLabel() == "删除所选提供商" })
        guard let removal = settings.removalReview else { fail("删除提供商缺少影响确认") }
        let affected = relatedTable(removal)
        require(affected.rows.map(\.id) == [untouched.rowID], "整项删除应只列出仍使用该提供商的路由")
        let replace = relatedEditor(untouched, in: removal)
        nativeCheckClick(nativeCheckControl(replace.contentView!, "model-route-remove", as: NSButton.self))
        nativeCheckControl(replace.contentView!, "model-route-members", as: RouteMemberTable.self)?.appendMembers([alternate])
        nativeCheckClick(nativeCheckControl(replace.contentView!, "model-route-save", as: NSButton.self))
        waitForRelatedChange(removal, "最后一条引用改绑后，仍提示要删除路由") {
            affected.rows.isEmpty && confirmRemoval(removal).isEnabled &&
                nativeCheckText(in: removal.contentView!).contains("已解除所列关联。")
        }
        // A write can arrive between the last visible review and the click,
        // before the next turn of the run loop delivers the change notification.
        let surprise = route("surprise", "确认时刚加入", [last])
        nativeCheckClick(confirmRemoval(removal))
        require(settings.removalReview === removal && affected.rows.map(\.id) == [surprise.rowID],
                "有未显示的新影响时，首次点击只能更新提示，不能直接删掉提供商")
        waitForRelatedChange(removal, "已显示新影响后仍不能确认") { confirmRemoval(removal).isEnabled }
        nativeCheckClick(confirmRemoval(removal))
        waitForRelatedChange(window, "删除整个提供商与预告不一致") { current(surprise) == nil && !store.isUpdatingProviders }
        require(current(solo)?.members == [alternate] && current(untouched)?.members == [alternate],
                "误删了已经补上备用模型或已改绑的路由")
        print("PASS 关联路由：多个独立窗口、重复打开保留草稿、联动预览与实际级联、二次移除和保存前新增的引用")
    }
}
#endif
