#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    static func selectRouteGrouping(_ title: String, in root: NSView, window: NSWindow) {
        guard let segments = nativeCheckControl(root, "model-choices-grouping", as: NSSegmentedControl.self),
              let index = (0..<segments.segmentCount).first(where: { segments.label(forSegment: $0) == title })
        else { fail("缺少路由分组方式「\(title)」") }
        segments.selectedSegment = index
        nativeCheckClick(segments)
        settle(window)
    }

    static func checkRouteModelGroups(store: DeviceStore, primary: ProviderModel, alternative: ProviderModel, other: String,
                                      window: NSWindow, output: URL) {
        let original = store.gateway.routes
        let route = ModelRoute(recordKey: "", name: "", members: [], strategy: .smart, weights: [:], sticky: true)
        let editor = ModelRouteEditorController(store: store, route: route, dismiss: {})
        let size = window.contentView!.bounds.size
        window.contentViewController = editor
        window.setContentSize(size)
        settle(window)
        let root = editor.view
        guard let search = nativeCheckControl(root, "model-choices-search", as: NSSearchField.self),
              let list = nativeCheckControl(root, "model-choices", as: NSTableView.self),
              let next = nativeCheckControl(root, "model-route-apply-selection", as: NSButton.self)
        else { fail("新建路由需要分组搜索和下一步操作") }
        func choice(_ key: String) -> NSButton? {
            nativeCheckControl(root, "model-choice-" + key, as: NSButton.self)
        }
        func header(_ id: String) -> DisclosureRow {
            let found = descendants(root).compactMap { $0 as? DisclosureRow }.filter { $0.title == id && !$0.isHiddenOrHasHiddenAncestor }
            guard found.count == 1 else { fail("每个原始模型 ID 应只出现一次：\(id)，找到 \(found.count) 行") }
            return found[0]
        }
        func query(_ value: String) {
            nativeCheckEdit(search, value: value)
            settle(window)
        }
        func key(_ code: UInt16, _ character: Int) {
            list.keyDown(with: listCheckKey(window, code: code, text: String(UnicodeScalar(character)!)))
            settle(window)
        }

        let id = primary.providerModelId
        let group = header(id)
        require(!next.isEnabled && choice(primary.recordKey) == nil && header(id.uppercased()) !== group,
                "先选 ID，大小写不同的模型不能合并")
        require(group.visibleRect.width > list.visibleRect.width * 0.8 && search.visibleRect.width > 100,
                "整行模型 ID 应能展开，搜索框应有输入空间")
        nativeCheckClick(group)
        settle(window)
        guard let primaryChoice = choice(primary.recordKey), let alternateChoice = choice(alternative.recordKey)
        else { fail("不同别名的同一个模型 ID 没有列出两个提供商") }
        require(primaryChoice.title == store.routeMember(primary.recordKey)?.provider.name &&
                alternateChoice.title == store.routeMember(alternative.recordKey)?.provider.name &&
                primaryChoice.title != alternateChoice.title && !next.isEnabled,
                "展开只显示提供商，不代替用户勾选")
        alternateChoice.performClick(nil)
        settle(window)
        require(next.isEnabled && primaryChoice.state == .off, "勾选一个提供商不能连带选中同 ID 的其他提供商")
        require(window.makeFirstResponder(list), "选择器应可用键盘操作")
        list.selectRowIndexes(IndexSet(integer: list.row(for: header(id))), byExtendingSelection: false)
        key(123, NSLeftArrowFunctionKey)
        require(choice(primary.recordKey) == nil && nativeCheckText(in: root).contains("已选 1 项"),
                "收起 ID 后不得把已选提供商算成筛选外的项目")
        key(124, NSRightArrowFunctionKey)
        key(125, NSDownArrowFunctionKey)
        key(49, 32)
        require(choice(primary.recordKey)?.state == .on && choice(alternative.recordKey)?.state == .on &&
                window.firstResponder === list, "展开后应能用方向键和空格选择另一提供商，键盘焦点留在列表")
        nativeCheckClick(header("analysis"))
        settle(window)
        require(choice(other)?.state == .off && choice(primary.recordKey)?.state == .on &&
                choice(alternative.recordKey)?.state == .on, "在前面展开另一个 ID 不应收起已有分组或改动勾选")
        nativeCheckClick(header(id))
        settle(window)
        require(choice(other)?.state == .off && choice(primary.recordKey) == nil && nativeCheckText(in: root).contains("已选 2/2"),
                "分组位置改变后仍应收起点到的 ID，并保留勾选数量")
        nativeCheckClick(header(id))
        settle(window)
        capture(window, to: output, as: "settings-route-model-providers")

        query("不存在的模型")
        require(next.isEnabled && nativeCheckText(in: root).contains("已选 2 项，含筛选外 2 项"),
                "空搜索结果不应清除已选提供商")
        query("analysis")
        guard let third = choice(other), window.makeFirstResponder(search), let field = search.currentEditor() as? NSTextView
        else { fail("按 ID 搜索后应直接列出匹配的提供商") }
        field.keyDown(with: listCheckKey(window, code: 125, text: String(UnicodeScalar(NSDownArrowFunctionKey)!), flags: .function))
        settle(window)
        require(window.firstResponder === list && list.selectedRow == list.row(for: third),
                "从搜索框按向下键应能直接进入可勾选的提供商行")
        key(49, 32)
        selectRouteGrouping("按提供商", in: root, window: window)
        require(search.stringValue == "analysis" && choice(other)?.state == .on &&
                nativeCheckText(in: root).contains("已选 3 项，含筛选外 2 项"),
                "切换分组应保留查询和筛选外的勾选")
        query(alternative.nickname)
        require(choice(alternative.recordKey)?.state == .on, "同一条模型记录在两种分组中应共享勾选")
        selectRouteGrouping("按模型 ID", in: root, window: window)
        require(choice(alternative.recordKey)?.state == .on && choice(primary.recordKey) == nil &&
                nativeCheckText(in: root).contains(alternative.nickname), "按别名搜索应标明命中的配置，无关提供商不应混入结果")
        query("")
        nativeCheckClick(next)
        settle(window)
        let members = nativeCheckControl(root, "model-route-members", as: RouteMemberTable.self)
        let order = [alternative.recordKey, primary.recordKey, other]
        require(members?.members == order && store.gateway.routes == original,
                "应按实际勾选顺序导入三条独立记录，配置前不写入")
        let name = nativeCheckControl(root, "model-route-name", as: ToolField.self)
        guard let nameEditor = name?.currentEditor() as? NSTextView else { fail("批量选择后应能直接输入路由名") }
        nameEditor.insertText("按模型添加", replacementRange: nameEditor.selectedRange())
        nativeCheckClick(nativeCheckControl(root, "model-route-save", as: NSButton.self))
        settle(window)
        guard let saved = store.gateway.routes.first(where: { $0.name == "按模型添加" }) else { fail("未保存批量创建的路由") }
        require(saved.members == order, "同 ID 不同提供商的成员在保存时丢失或被重新排序")
        store.deleteModelRoute(saved.recordKey)
        print("PASS 路由按模型 ID 选择：多提供商、搜索和分组切换、键盘展开勾选及草稿顺序")
    }
}
#endif
