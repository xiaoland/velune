#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    static func checkListActions(_ view: NSView) {
        guard let bar = descendants(view).first(where: { $0.accessibilityIdentifier() == "settings-list-actions" }) else {
            fail("缺少设置列表操作栏")
        }
        let buttons = descendants(bar).compactMap { $0 as? NSButton }.sorted {
            $0.convert($0.bounds, to: bar).minX < $1.convert($1.bounds, to: bar).minX
        }
        require(buttons.count == 3, "列表操作栏应该只保留增删和一个辅助操作")
        let rects = buttons.map { button -> NSRect in
            let rect = bar.convert(button.alignmentRect(forFrame: button.frame), from: button.superview)
            require(rect.minX >= 10 && rect.maxX <= bar.bounds.maxX - 10 && rect.minY >= 8 && rect.maxY <= bar.bounds.maxY - 8,
                    "列表按钮贴边 \(rect)，操作栏 \(bar.bounds)")
            if button.imagePosition == .imageOnly {
                require(button.accessibilityLabel()?.isEmpty == false && rect.width >= 24, "增删按钮缺少名称或点击范围过小")
            } else {
                require(button.frame.width + 1 >= button.intrinsicContentSize.width, "列表操作标题被压缩 \(button.title)")
            }
            return rect
        }
        for (a, b) in zip(rects, rects.dropFirst()) {
            require(abs(a.midY - b.midY) <= 1 && b.minX - a.maxX >= 5, "列表按钮未对齐或挤在一起 \(rects)")
        }
    }

    // Compare the rendered toolbar with the same empty template. Image.size and
    // layout frames alone both passed when the globe was painted as an oval.
    static func checkProviderIcon(_ item: NSToolbarItem, in window: NSWindow) {
        guard let frame = window.contentView?.superview, let image = item.image else { fail("缺少提供商图标") }
        func render() -> NSBitmapImageRep {
            settle(window)
            let height = frame.bounds.height - window.contentLayoutRect.height
            let rect = NSRect(x: 0, y: frame.bounds.height - height, width: frame.bounds.width, height: height)
            guard let bitmap = frame.bitmapImageRepForCachingDisplay(in: rect) else { fail("无法读取设置工具栏") }
            frame.cacheDisplay(in: rect, to: bitmap)
            return bitmap
        }
        let painted = render()
        let blank = NSImage(size: image.size, flipped: false) { _ in true }
        blank.isTemplate = true
        item.image = blank
        let background = render()
        item.image = image
        settle(window)
        var ink = NSRect.null
        for y in 0..<painted.pixelsHigh {
            for x in 0..<painted.pixelsWide {
                let a = painted.colorAt(x: x, y: y)!.usingColorSpace(.deviceRGB)!.redComponent
                let b = background.colorAt(x: x, y: y)!.usingColorSpace(.deviceRGB)!.redComponent
                if abs(a - b) > 0.13 { ink = ink.union(NSRect(x: x, y: y, width: 1, height: 1)) }
            }
        }
        let scale = CGFloat(painted.pixelsWide) / frame.bounds.width
        require(!ink.isNull && abs(ink.width - ink.height) <= 1 && (18...23).contains(ink.height / scale),
                "提供商图标变形或过大：\(ink)，倍率 \(scale)")
        print("PASS provider icon: \(ink.width) x \(ink.height) at \(frame.bounds.width) pt")
    }

    static func checkModelRows(_ view: NSView) {
        let links = descendants(view).compactMap { $0 as? SettingsLink }.filter { !($0 is DisclosureRow) }
        require(!links.isEmpty, "缺少模型行")
        for link in links {
            guard let arrow = descendants(link).compactMap({ $0 as? NSImageView }).first(where: {
                $0.identifier?.rawValue == "navigation-mark"
            }) else { fail("模型行缺少完整编辑入口") }
            let arrowRect = arrow.convert(arrow.bounds, to: link)
            let rightInset: CGFloat = link.card == nil ? 0 : 12
            require(abs(link.bounds.midY - arrowRect.midY) <= 1 && abs(link.bounds.maxX - arrowRect.maxX - rightInset) < 2 && link.bounds.width > 220,
                    "模型箭头应靠右并在整行居中，箭头 \(arrowRect)，入口 \(link.bounds)")
        }
    }

    static func checkImportSearch(store: DeviceStore, parent: NSWindow, output: URL) {
        let controller = ProviderImportController(store: store)
        let size = SettingsControls.sheetSize(controller.preferredContentSize, in: parent)
        controller.preferredContentSize = size
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                   styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentViewController = controller
        window.setContentSize(size)
        defer { window.close() }
        func model(_ id: String, _ name: String, supported: Bool = true) -> ImportModelCandidate {
            ImportModelCandidate(candidateKey: id, providerModelId: id, name: name, contextWindow: nil, maxOutputTokens: nil,
                                 reasoningLevels: [], canImport: supported, issues: supported ? [] : ["此模型的协议暂不支持。"])
        }
        func provider(_ name: String, _ models: [ImportModelCandidate], existing: Bool = false) -> ImportProviderCandidate {
            ImportProviderCandidate(id: name, sourceProviderId: name, name: name, protocol: nil, endpoint: nil,
                canImport: true, alreadyImported: existing, credentialStatus: "", issues: [], models: models)
        }
        let providers = [
            provider("团队服务", [model("general", "通用模型"), model("reasoning", "推理模型")]),
            provider("备用服务", [model("general", "通用模型"), model("archived", "旧版模型", supported: false)]),
            provider("已配置的服务", [model("chat", "对话模型")], existing: true),
            provider(String(repeating: "长名称服务", count: 12), [model(String(repeating: "long-model-", count: 12), "长标识模型")]),
        ]
        controller.installPreviewForCheck(ProviderImportPreview(contractVersion: 1, sourceFingerprint: "", targetFingerprint: "",
            sdkVersion: "", runtimeId: "", providers: providers, warnings: [], sourceLabel: "Pi", token: ""))
        settle(window)
        require(controller.view.bounds.size == size, "导入检查未使用计算后的窄窗尺寸")
        require(size.width <= parent.contentLayoutRect.width, "导入预览超出设置窗口宽度")
        for title in ["重新读取", "导入所选"] {
            guard let button = descendants(controller.view).compactMap({ $0 as? NSButton }).first(where: { $0.title == title })
            else { fail("导入预览缺少「\(title)」") }
            require(controller.view.bounds.contains(button.convert(button.bounds, to: controller.view)),
                    "导入预览的「\(title)」超出设置窗口")
        }
        guard let search = descendants(controller.view).compactMap({ $0 as? NSSearchField }).first else { fail("导入预览缺少搜索") }
        func showsNoMatches() -> Bool {
            descendants(controller.view).compactMap { $0 as? NSTextField }.contains {
                $0.stringValue == "没有匹配的模型" && !$0.isHiddenOrHasHiddenAncestor
            }
        }
        require(!showsNoMatches(), "有匹配模型时仍显示空结果")
        func query(_ text: String) {
            search.stringValue = text
            search.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: search))
            settle(window)
        }
        func checkbox(_ title: String) -> ToolToggle {
            guard let button = descendants(controller.view).compactMap({ $0 as? ToolToggle })
                .first(where: { ($0.title == title || $0.accessibilityLabel() == "选择 \(title) 的筛选结果") && !$0.isHiddenOrHasHiddenAncestor })
            else { fail("未找到勾选框「\(title)」") }
            return button
        }
        func toggle(_ title: String) {
            let button = checkbox(title)
            button.state = button.state == .on ? .off : .on
            performAction(button, description: "切换「\(title)」")
            settle(window)
        }
        func count(_ providers: Int, _ models: Int) {
            require(descendants(controller.view).compactMap { $0 as? NSTextField }.contains {
                $0.stringValue == "已选 \(providers) 个提供商，\(models) 个模型" && !$0.isHiddenOrHasHiddenAncestor
            }, "跨提供商的勾选数量不符")
        }
        query("reasoning")
        toggle("团队服务")
        query("")
        count(1, 1)
        require(checkbox("团队服务").state == .mixed, "部分勾选后，提供商未显示混合状态")
        toggle("团队服务")
        count(1, 2)
        SettingsRedesignCheck.capture(window, to: output, as: "settings-provider-import")
        guard let disclosure = descendants(controller.view).compactMap({ $0 as? DisclosureRow }).first(where: { $0.title == "团队服务" })
        else { fail("缺少模型导入的提供商折叠行") }
        disclosure.setHoveredForCheck(true)
        SettingsRedesignCheck.capture(window, to: output, as: "settings-provider-import-disclosure-hover")
        disclosure.setHoveredForCheck(false)
        require(window.makeFirstResponder(disclosure), "导入分组应可获得键盘焦点")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-provider-import-disclosure-focus")
        performAction(disclosure, description: "收起提供商的模型")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-provider-import-disclosure-collapsed")
        guard let collapsed = descendants(controller.view).compactMap({ $0 as? DisclosureRow }).first(where: { $0.title == "团队服务" })
        else { fail("收起后缺少模型导入的提供商折叠行") }
        performAction(collapsed, description: "展开提供商的模型")
        settle(window)
        count(1, 2)
        query("no-such-model")
        require(showsNoMatches(), "没有匹配模型时未显示空结果")
        capture(window, to: output, as: "settings-provider-import-empty")
        query("备用服务")
        require(!showsNoMatches() && checkbox("通用模型").state == .off, "相同模型标识在不同提供商间串选")
        require(!checkbox("旧版模型").isEnabled && checkbox("旧版模型").accessibilityHelp() != nil, "不支持的模型应解释禁用原因")
        toggle("备用服务")
        query("已配置的服务")
        require(!checkbox("对话模型").isEnabled, "已导入的提供商应默认跳过")
        toggle("允许替换已导入的提供商")
        toggle("对话模型")
        query("")
        toggle("仅看已选")
        count(3, 4)
        capture(window, to: output, as: "settings-provider-import-selected")
        toggle("允许替换已导入的提供商")
        count(2, 3)
        toggle("仅看已选")
        query("长名称")
        require(!showsNoMatches(), "提供商名称未参与搜索")
        capture(window, to: output, as: "settings-provider-import-long")
        query("")
        require(!showsNoMatches(), "清空搜索后未恢复模型列表")
    }

    static func checkProviderCreation(parent: NSWindow, output: URL) {
        let store = DeviceStore.preview()
        let before = store.providers.count
        var attempts: [URL] = []
        var revealed: String?
        var closed = false
        let controller = ProviderCreationController(store: store, dismiss: { closed = true }, checkConnection: { address in
            attempts.append(address)
            return attempts.count == 1 ? "Synthetic connection failure" : nil
        }, showProvider: { revealed = $0 })
        let size = SettingsControls.sheetSize(NSSize(width: 685, height: 530), in: parent)
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                   styleMask: [.borderless], backing: .buffered, defer: true)
        window.contentViewController = controller
        window.setContentSize(size)
        defer { window.close() }
        settle(window)
        func shows(_ text: String) -> Bool {
            descendants(controller.view).compactMap { $0 as? NSTextField }.contains {
                !$0.isEditable && !$0.isHiddenOrHasHiddenAncestor && $0.stringValue.contains(text)
            }
        }
        func field(_ label: String) -> NSTextField {
            guard let field = descendants(controller.view).compactMap({ $0 as? NSTextField }).first(where: {
                $0.isEditable && !$0.isHiddenOrHasHiddenAncestor && $0.accessibilityLabel() == label
            }) else { fail("创建向导缺少「\(label)」") }
            return field
        }
        func type(_ value: String, into label: String) {
            let control = field(label)
            control.stringValue = value
            control.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: control))
            settle(window)
        }
        func press(_ name: String) {
            guard let button = nativeCheckButton(controller.view, name) else { fail("创建向导缺少「\(name)」") }
            performAction(button, description: "点击「\(name)」")
            settle(window)
        }
        guard let table = descendants(controller.view).compactMap({ $0 as? ToolTable }).first,
              let api = store.providerTemplates.first(where: { $0.kind == .api }),
              let index = table.rows.firstIndex(where: { $0.id == api.id }) else { fail("创建向导缺少 API 预设") }
        require(table.rows.contains { $0.group && $0.title == "订阅" } && table.rows.contains { $0.group && $0.title == "API" },
                "预设应按订阅与 API 分组")
        require(shows("一个提供商关联一个订阅账户"), "订阅预设应显示账户限制")
        capture(window, to: output, as: "settings-provider-create-presets")
        table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
        settle(window)
        press("继续")
        require(shows("连接与认证") && store.providers.count == before, "连接步骤应独立于保存")
        type("Synthetic Wizard", into: "名称")
        type("http://127.0.0.1:9/v1", into: "服务地址")
        type("synthetic-wizard-key", into: "API key")
        press("检查并继续")
        require(shows("Synthetic connection failure") && attempts.count == 1, "连接问题应保留在原页，并提供重试")
        capture(window, to: output, as: "settings-provider-create-connection-failure")
        type("http://127.0.0.1:8/v1", into: "服务地址")
        require(!shows("Synthetic connection failure") && field("API key").stringValue == "synthetic-wizard-key",
                "修正地址应清除旧故障并保留认证草稿")
        press("检查并继续")
        require(shows("配置模型") && attempts.compactMap(\.port) == [9, 8], "修改地址后应检查当前连接并进入模型页")
        press("添加新模型")
        type("fixture-wizard-model", into: "模型 ID")
        capture(window, to: output, as: "settings-provider-create-models")
        press("上一步")
        require(field("服务地址").stringValue == "http://127.0.0.1:8/v1", "返回应保留连接设置")
        press("上一步")
        require(table.selection.first == api.id, "返回应保留预设选择")
        guard let alternative = store.providerTemplates.first(where: { $0.kind == .api && $0.id != api.id }),
              let alternativeIndex = table.rows.firstIndex(where: { $0.id == alternative.id }) else { fail("缺少第二个 API 预设") }
        table.selectRowIndexes(IndexSet(integer: alternativeIndex), byExtendingSelection: false)
        settle(window)
        press("继续")
        require(field("服务地址").stringValue == alternative.endpoint && field("API key").stringValue.isEmpty,
                "换预设应使用该预设的连接值和独立认证草稿")
        press("上一步")
        table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
        settle(window)
        press("继续")
        require(field("名称").stringValue == "Synthetic Wizard", "同一预设应重新使用当前草稿")
        press("继续")
        require(field("模型 ID").stringValue == "fixture-wizard-model" && store.providers.count == before,
                "回到模型应保留模型草稿，前面的步骤不应保存提供商")
        press("创建提供商")
        guard let saved = store.providers.first(where: { $0.name == "Synthetic Wizard" }) else { fail("未创建合成提供商") }
        require(shows("提供商已创建") && saved.models.map(\.providerModelId) == ["fixture-wizard-model"], "创建结果应与草稿一致")
        capture(window, to: output, as: "settings-provider-create-complete")
        press("查看提供商")
        require(revealed == saved.id && closed, "完成页应能定位刚创建的提供商")
        print("PASS provider creation: grouped presets, connection retry, back, model draft and receipt")
    }

    static func checkTemplateSources(store: DeviceStore, window: NSWindow, output: URL) {
        let original = store.modelTemplates
        var complete: ((Result<[CatalogModel], Error>) -> Void)?
        var added: [ModelTemplate] = []
        let picker = ModelTemplatePickerController(store: store, mode: .draft { added += $0 }, dismiss: {}) { complete = $0 }
        window.contentViewController = picker
        window.setContentSize(ModelTemplatePickerController.draftSize)
        settle(window)
        guard let sources = descendants(picker.view).compactMap({ $0 as? ToolPicker }).first(where: {
            $0.accessibilityLabel() == "模板来源"
        }), sources.itemTitles.contains("已保存的模板"), sources.itemTitles.contains("公开模型目录") else {
            fail("提供商模型草稿应能选择已保存模板和公开目录")
        }
        sources.selectItem(withTitle: "公开模型目录")
        performAction(sources, description: "切换公开目录")
        settle(window)
        func shows(_ text: String) -> Bool {
            descendants(picker.view).compactMap { $0 as? NSTextField }.contains {
                $0.stringValue.contains(text) && !$0.isHiddenOrHasHiddenAncestor
            }
        }
        require(shows("正在读取目录。") && complete != nil, "切换目录后应局部显示加载状态")
        complete?(.failure(NSError(domain: "Fixture", code: 1, userInfo: [NSLocalizedDescriptionKey: "Synthetic catalog error"])))
        settle(window)
        require(shows("Synthetic catalog error"), "目录读取失败应显示错误")
        guard let list = descendants(picker.view).compactMap({ $0 as? NSTableView }).first?.enclosingScrollView,
              let explanation = descendants(picker.view).compactMap({ $0 as? NSTextField }).first(where: {
                  $0.stringValue == "Synthetic catalog error"
              }) else { fail("无法定位目录和错误说明") }
        require(list.bounds.height > 100 && !list.convert(list.bounds, to: nil).intersects(explanation.convert(explanation.bounds, to: nil)),
                "目录读取失败后，重试说明不能覆盖列表")
        capture(window, to: output, as: "settings-model-template-catalog-error")
        guard let retry = nativeCheckButton(picker.view, "重试读取") else { fail("目录读取失败后缺少重试") }
        performAction(retry, description: "重试目录")
        require(shows("正在读取目录。"), "重试目录时应恢复局部加载状态")
        complete?(.success([CatalogModel(sourceProviderID: "fictional", sourceProviderName: "Fictional",
            modelID: "fixture-model", name: "Fixture Model", contextWindow: 128_000, maxOutputTokens: nil, reasoningLevels: nil)]))
        settle(window)
        guard let table = descendants(picker.view).compactMap({ $0 as? NSTableView }).first,
              let add = nativeCheckButton(picker.view, "添加到模型草稿"), table.numberOfRows == 1 else {
            fail("重试后应显示公开目录条目及草稿操作")
        }
        let columns = (0 ..< table.numberOfColumns).compactMap {
            (table.view(atColumn: $0, row: 0, makeIfNecessary: true) as? NSTextField)?.stringValue
        }
        require(columns == ["Fixture Model", "Fictional", "fixture-model"], "目录应分列显示模型名、来源和模型 ID，来源不应挤占模型名")
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        settle(window)
        capture(window, to: output, as: "settings-model-template-catalog")
        performAction(add, description: "填入模型草稿")
        require(added.map(\.suggestedProviderModelId) == ["fixture-model"] && original == store.modelTemplates,
                "草稿入口只能填模型草稿")
        require(added.first?.name.contains("Fictional") == true, "导入的模板名应保留来源，便于区分同名模型")
    }

    static func checkProviderEditor(store: DeviceStore, parent: NSWindow, output: URL) {
        guard store.isPreview, var provider = store.providers.first, !provider.models.isEmpty else {
            fail("提供商编辑验收需要合成提供商及模型")
        }
        provider.models[0].requestParameters = ["service_tier": "priority"]
        let editor = ProviderEditorController(store: store, provider: provider, dismiss: {})
        let size = SettingsControls.sheetSize(NSSize(width: 685, height: 550), in: parent)
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                  styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentViewController = editor
        window.setContentSize(size)
        defer { window.close() }
        settle(window)

        func field(_ title: String) -> NSTextField {
            guard let control = descendants(editor.view).compactMap({ $0 as? NSTextField }).first(where: {
                $0.isEditable && !$0.isHiddenOrHasHiddenAncestor && $0.accessibilityLabel() == title
            }) else { fail("提供商编辑缺少「\(title)」") }
            require(control.visibleRect.width >= 120 && control.visibleRect.height >= 16,
                    "提供商编辑的「\(title)」输入框被遮挡：\(control.visibleRect)")
            return control
        }
        func type(_ value: String, into control: NSTextField) {
            control.stringValue = value
            control.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: control))
        }
        guard let table = descendants(editor.view).compactMap({ $0 as? NSTableView })
            .first(where: { $0.accessibilityIdentifier() == "provider-editor-list" }),
              let toggle = descendants(editor.view).compactMap({ $0 as? NSButton })
            .first(where: { $0.accessibilityLabel() == "显示 API key" }) else { fail("缺少提供商配置列表或密钥显示按钮") }
        checkListActions(editor.view)
        let address = field("服务地址")
        let listWidth = table.bounds.width
        require(field("名称").stringValue == provider.name, "提供商名称缺失")
        let secret = field("API key")
        require(secret is NSSecureTextField, "默认应遮挡密钥")
        capture(window, to: output, as: "settings-provider-editor")
        require(window.makeFirstResponder(address) && address.currentEditor() != nil, "无框地址行无法进入原生文本编辑")
        settle(window)
        capture(window, to: output, as: "settings-provider-address-focus")
        require(window.makeFirstResponder(nil), "地址行无法结束编辑")
        type("synthetic-draft", into: secret)
        performAction(toggle, description: "切换密钥可见性")
        settle(window)
        let revealed = field("API key")
        require(revealed is ToolField && revealed.stringValue == "synthetic-draft", "显示密钥时丢失草稿")
        require(field("服务地址") === address, "切换密钥可见性时不应重建连接表单")

        func select(_ row: Int) {
            table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
            settle(window)
        }
        select(table.numberOfRows - provider.models.count)
        require(abs(table.bounds.width - listWidth) <= 1, "详情滚动条不应挤动侧栏：\(listWidth) → \(table.bounds.width)")
        require(field("模型 ID").stringValue == provider.models[0].providerModelId, "未切换到所选模型")
        require(field("参数").stringValue == "service_tier=priority", "已有的额外请求参数应直接可见")
        capture(window, to: output, as: "settings-provider-model")
        let name = field("显示名称")
        type("合成变体", into: name)
        select(0)
        let masked = field("API key")
        require(masked is NSSecureTextField && masked.stringValue == "synthetic-draft", "切回认证时应保留并重新遮挡密钥草稿")
        require(field("服务地址").stringValue == provider.endpoint, "切回连接后服务地址丢失")
        select(table.numberOfRows - provider.models.count)
        require(field("显示名称").stringValue == "合成变体", "切换配置后模型草稿丢失")

        checkTemplateSources(store: store, window: window, output: output)

        // The same context metric must remain centered when a duplicate name adds an ID underneath.
        let catalog = DeviceStore.preview()
        let sizes: [UInt32] = [8_192, 32_768, 128_000]
        catalog.editPreviewGateway { gateway in
            var sample = provider
            sample.models = sizes.enumerated().map { index, size in
                ProviderModel(recordKey: "preview-\(index)", providerModelId: "model-\(index)",
                              nickname: index == 0 ? "单行模型" : "同名模型", contextWindow: size, maxOutputTokens: 4096)
            }
            gateway.providers = [sample]
        }
        let overview = ProviderSettingsController(store: catalog)
        window.contentViewController = overview
        window.setContentSize(size)
        settle(window)
        guard let entry = descendants(overview.view).compactMap({ $0 as? NSButton })
            .first(where: { $0.accessibilityLabel() == "从代理导入提供商" }) else { fail("提供商侧栏缺少导入入口") }
        require(entry.visibleRect.width >= entry.intrinsicContentSize.width - 1 && entry.isEnabled == !store.providerImportTypes.isEmpty,
                "导入入口被遮挡或与执行设备支持情况不符")
        guard let endpoint = descendants(overview.view).compactMap({ $0 as? NSTextField })
            .first(where: { $0.stringValue == provider.endpoint }) else { fail("提供商概览缺少服务地址") }
        let model = provider.models[0]
        checkModelRows(overview.view)
        SettingsRowGeometryCheck.checkValueInk(in: overview.view, expecting: sizes.map { "上下文 " + TokenCount.format($0) })
        capture(window, to: output, as: "settings-model-values", atOneX: true)
        require(nativeCheckButton(overview.view, "添加模型…") != nil && nativeCheckButton(overview.view, "连接与认证") != nil,
                "提供商详情应能直接新建模型或编辑连接")
        for destination in [ProviderEditorSessionController.Destination.newModel, .model(model.recordKey)] {
            let session = ProviderEditorSessionController(store: store, provider: provider, destination: destination, dismiss: {})
            _ = session.view
            guard let detail = session.children.first as? ProviderEditorController, case .model(let id) = detail.selection else {
                fail("模型入口未选中目标模型")
            }
            switch destination {
            case .newModel:
                require(detail.models.count == provider.models.count + 1 && detail.models.last?.id == id, "新增应打开独立的新模型草稿")
            case .model:
                require(detail.models.count == provider.models.count && detail.models.first?.id == id, "编辑应打开已有模型")
            case .connection: fail("模型入口不应跳转到连接")
            }
        }
        let height = endpoint.bounds.height
        endpoint.stringValue = "https://example.invalid/" + String(repeating: "longpath", count: 12) + "/v1"
        settle(window)
        require(endpoint.isSelectable && !endpoint.isEditable && endpoint.visibleRect.height > height
                && endpoint.visibleRect.width >= endpoint.bounds.width - 1, "长服务地址应完整换行并可选择复制")
        capture(window, to: output, as: "settings-provider-long-address")
    }
}
#endif
