#if VELUNE_DEV_CHECKS
import AppKit
import os
import VeluneBindings

extension Wave4SettingsCheck {
    static func checkResourceSourceObservations(output: URL) {
        let directory = NetworkEnvironments(local: DeviceStore.preview(), hub: nil)
        let library = ResourceLibraryModel(transport: nil)
        let navigation = ResourceLibraryNavigator()
        navigation.kind = .commands
        let panel = ResourceLibraryWindowController(directory: directory, navigator: navigation, library: library)
        let host = AuxiliaryWindowController(kind: .resourceLibrary, content: panel, onClose: {})
        guard let window = host.window, let table = nativeCheckControl(panel.view, "library-resources", as: ToolTable.self)
        else { fail("无法打开逐来源资源库") }
        defer { window.close() }
        window.setContentSize(NSSize(width: 1060, height: 660))
        let agents = ["R2a A", "R2a B", "R2a C", "R2a D"].map {
            ResourceRuntime(runtimeId: $0, name: $0, kind: "codex")
        }
        let failure = ResourceReadFailure(atMs: 1_700_000_001_000,
            cause: Failure(message: "fixture source outage", code: "unavailable", phase: "application",
                           currentRevision: nil, failureClass: .unavailable))
        func source(_ agent: String, _ paths: [String], version: UInt64, failed: Bool = false) -> ResourceSourceObservation {
            let items = paths.map { UnmanagedRuntimeResource(runtimeId: agent, kind: .commands, path: $0) }
            return .init(runtimeId: agent, kind: .commands, generation: 1, version: version,
                         lastGood: .init(contents: .supported(items: items), observedAtMs: 1_700_000_000_000),
                         failure: failed ? failure : nil)
        }
        let firstFailure = ResourceSourceObservation(runtimeId: "R2a C", kind: .commands, generation: 1, version: 2,
                                                     lastGood: nil, failure: failure)
        let unsupported = ResourceSourceObservation(runtimeId: "R2a D", kind: .commands, generation: 1, version: 2,
            lastGood: .init(contents: .unsupported(reason: "fixture unsupported"), observedAtMs: 1_700_000_000_000), failure: nil)
        func publish(_ sources: [ResourceSourceObservation]) {
            library.settleCatalog(.success(ResourceCatalog(sources: sources, runtimes: agents)))
            settle(window)
        }
        func visibleRow(_ fragments: [String], retry: Bool = false) -> Int {
            guard let index = table.rows.firstIndex(where: { row in
                let fields = [row.title, row.detail, row.footnote].compactMap { $0 }
                return fragments.allSatisfy { fragment in fields.contains { $0.contains(fragment) } } })
            else { fail("缺少资源行 \(fragments) \(table.rows.map(\.title))") }
            table.scrollRowToVisible(index)
            settle(window)
            guard let cell = table.view(atColumn: 0, row: index, makeIfNecessary: true) else { fail("资源行不可见") }
            let views = nativeCheckViews(cell).filter { !$0.isHiddenOrHasHiddenAncestor && !$0.visibleRect.isEmpty }
            let texts = views.compactMap { ($0 as? NSTextField)?.stringValue }
            require(fragments.allSatisfy { fragment in texts.contains { $0.contains(fragment) } }, "资源行可见文字不符 \(texts)")
            if retry {
                require(views.compactMap { $0 as? NSButton }.contains { $0.title == L10n.text("重试") && $0.isEnabled }, "失败行缺少可用重试")
            }
            return index
        }

        func requireNoRow(_ agent: String) {
            require(!table.rows.contains { $0.title.contains(agent) || $0.detail?.contains(agent) == true }, "没有内容的代理不应占一行：\(agent)")
        }

        publish([source("R2a A", ["r2a-old.md"], version: 1), source("R2a B", [], version: 1)])
        _ = visibleRow(["r2a-old.md"])
        requireNoRow("R2a B")

        library.reloadFeedback.begin()
        publish([source("R2a A", ["r2a-old.md"], version: 2, failed: true),
                 source("R2a B", ["r2a-new.md"], version: 2), firstFailure, unsupported])
        let oldIndex = visibleRow(["r2a-old.md"])
        _ = visibleRow(["r2a-new.md"])
        _ = visibleRow(["R2a A", L10n.text("读取失败：{value}", "fixture source outage"),
                        L10n.text("上次成功（{value}）", Date(timeIntervalSince1970: 1_700_000_000).formatted(date: .abbreviated, time: .shortened))], retry: true)
        _ = visibleRow(["R2a C", L10n.text("读取失败：{value}", "fixture source outage")], retry: true)
        requireNoRow("R2a D")
        require(unsupported.caption == L10n.text("不支持：{value}", "fixture unsupported")
                && source("R2a B", [], version: 1).caption == nil, "导入页的空与不支持说明不符")
        RunLoop.main.run(until: Date().addingTimeInterval(0.75))
        require(library.reloadFeedback.phase == .idle, "部分失败刷新显示整体成功")
        capture(window, to: output, as: "resource-source-partial")
        table.scrollRowToVisible(oldIndex)
        table.selectRowIndexes(IndexSet(integer: oldIndex), byExtendingSelection: false)
        settle(window)
        require(navigation.selection == .native(runtimeID: "R2a A", path: "r2a-old.md"), "失败后的旧条目不可选择")

        publish([source("R2a A", [], version: 3), source("R2a B", ["r2a-new.md"], version: 3)])
        requireNoRow("R2a A")
        _ = visibleRow(["r2a-new.md"])
        require(!table.rows.contains { $0.title.contains("r2a-old.md") || $0.detail?.contains("fixture source outage") == true },
                "恢复为空仍显示旧结果或失败")
        require(navigation.selection == nil, "恢复为空仍保留已消失条目的选择")
        capture(window, to: output, as: "resource-source-recovered")
        print("PASS 资源库逐来源观察：旧项、首次失败、确认空、不支持、部分刷新反馈")
    }

    static func checkResourceDetailReadRecovery(transport: Transport, summary: ResourceTemplateSummary, body: String) {
        let selection = LibrarySelection.resource(summary.id)
        let calls = OSAllocatedUnfairLock(initialState: 0)
        let library = ResourceLibraryModel(transport: transport) { transport, id in
            let number = calls.withLock { count in count += 1; return count }
            if number == 1 { throw TransportError.unavailable }
            return try transport.readResourceTemplate(id)
        }
        func wait(_ message: String, until condition: () -> Bool) {
            let end = Date().addingTimeInterval(12)
            while Date() < end && !condition() { RunLoop.main.run(until: Date().addingTimeInterval(0.05)) }
            require(condition(), "\(message) detail=\(library.detailFailure(selection) ?? "-") catalog=\(library.readFailure ?? "-")")
        }
        library.open(selection)
        require(!library.isReadingDetail(selection), "没有目录时不应抢先读取详情")
        library.settleCatalog(.success(ResourceCatalog(summaries: [summary])))
        library.refreshOpenResource(selection)
        library.open(selection)
        wait("首次详情读取失败应独立保留") { library.detailFailure(selection) != nil && !library.isRefreshing }
        require(calls.withLock { $0 } == 1, "同一资源的重复打开发起了多次首读")
        library.failure = "unrelated write error"
        library.failure = nil
        require(library.detailFailure(selection) != nil, "其他操作清除了详情读取失败")
        library.refreshOpenResource(selection)
        library.open(selection)
        wait("目录恢复后应重新读取详情") { library.drafts[selection]?.body == body && !library.isRefreshing }
        require(calls.withLock { $0 } == 2 && library.detailFailure(selection) == nil, "恢复读取重复或保留了旧错误")
        library.forget(selection)
        library.open(selection)
        library.forget(selection)
        wait("已撤销的读取应结清") { !library.isWorking }
        require(library.drafts[selection] == nil && library.detailFailure(selection) == nil, "迟到详情恢复了已经撤销的草稿")
        print("PASS 资源详情读取：目录前等待、重复选择去重、失败后恢复、撤销后丢弃迟到结果")
    }

    /// Both fixture agents are called Codex and both have the local ID "same".
    /// Drive the real table and target controls, then check the two native homes.
    static func checkNetworkResources(homes: [URL], local: DeviceStore, target: NetworkAgentID,
                                      settings: AgentSettingsController, directory: NetworkEnvironments, output: URL) {
        let name = "代码约定"
        let first = "修改代码前，先阅读项目根目录的 AGENTS.md。\n\n提交前运行受影响模块的测试，并在回复中说明未验证的部分。"
        let second = "修改代码前，先阅读项目根目录的 AGENTS.md。\n\n提交前运行受影响模块的测试，并列出尚未覆盖的场景。"
        let files = homes.map { $0.appendingPathComponent("native/AGENTS.md") }
        func body(_ index: Int) -> String? { try? String(contentsOf: files[index], encoding: .utf8) }
        let saved = try! local.transport!.saveResourceTemplate(ResourceTemplate(
            id: "", name: name, content: .instructions(body: first)))
        let id = saved.summary.id
        // Use the same appearance for AppKit's cached selection and the offscreen window.
        let originalAppearance = NSApp.appearance
        defer { NSApp.appearance = originalAppearance }
        NSApp.appearance = NSAppearance(named: .darkAqua)
        let navigation = ResourceLibraryNavigator()
        navigation.kind = .userInstructions
        let panel = ResourceLibraryWindowController(directory: directory, navigator: navigation)
        let host = AuxiliaryWindowController(kind: .resourceLibrary, content: panel, onClose: {})
        guard let window = host.window, let source = panel.network.node(nil)?.library,
              let table = nativeCheckControl(panel.view, "library-resources", as: ToolTable.self)
        else { fail("无法打开网络资源库") }
        defer { window.close() }
        window.setContentSize(NSSize(width: 820, height: 500))
        func snapshot(_ name: String) {
            window.effectiveAppearance.performAsCurrentDrawingAppearance {
                capture(window, to: output, as: name)
            }
        }
        func expect(_ description: String, _ condition: () -> Bool) {
            let end = Date().addingTimeInterval(12)
            while Date() < end && !condition() { settle(window) }
            settle(window)
            let failures = panel.network.nodes.compactMap { $0.issue ?? $0.library.failure }
            let detail = panel.children.compactMap { $0 as? ResourceDetailController }.first?.detailStateForCheck ?? "none"
            require(condition(), "\(description) \(failures) \(table.rows.map(\.title)) " +
                    "selected=\(table.selection) owner=\(String(describing: navigation.owner)) " +
                    "selection=\(String(describing: navigation.selection)) detail=\(detail) " +
                    "scopeButton=\(scopeButton() != nil) scopePanel=\(currentSheet() != nil) attachedSheet=\(window.attachedSheet != nil)")
        }
        func currentSheet() -> ResourceScopePanel? {
            panel.children.flatMap(\.children).compactMap { ($0 as? ResourceTargetsController)?.scopePanel }.first
        }
        func presentedScope() -> ResourceScopePanel {
            guard let sheet = currentSheet() else { fail("未打开范围表单") }
            return sheet
        }
        func scopeRoot() -> NSView { presentedScope().contentView! }
        func scope(_ key: NetworkAgentID) -> ToolButton? {
            guard let root = currentSheet()?.contentView else { return nil }
            return nativeCheckControl(root, "resource-target-" + key.rowID, as: ToolButton.self)
        }
        func range(_ key: NetworkAgentID) -> String? {
            guard let root = currentSheet()?.contentView else { return nil }
            return nativeCheckControl(root, "resource-range-" + key.rowID, as: NSTextField.self)?.stringValue
        }
        func finishScope() {
            nativeCheckClick(nativeCheckButton(scopeRoot(), "完成"))
            settle(window)
            require(currentSheet() == nil, "完成后应回到正文")
        }
        func applyScope() {
            nativeCheckClick(nativeCheckControl(scopeRoot(), "resource-scope-apply", as: ToolButton.self))
        }
        func chooseMode(_ index: Int) {
            guard let picker = nativeCheckControl(scopeRoot(), "resource-scope-mode", as: ToolPicker.self) else { fail("缺少范围选择") }
            picker.selectItem(at: index)
            performAction(picker, description: "更改启用范围")
            settle(presentedScope())
        }
        func agentToggle() -> ToolToggle? {
            nativeCheckControl(settings.view, "agent-resource-:" + id, as: ToolToggle.self)
        }
        panel.network.refresh(manual: true)
        expect("应能在资源库找到保存的指令") { table.rows.contains { $0.title == name } }
        func scopeButton() -> ToolButton? {
            nativeCheckControl(panel.view, "resource-scope", as: ToolButton.self)
        }
        func showsSummaryOnce(_ summary: String) -> Bool {
            guard table.rows.first(where: { $0.title == name })?.detail == summary, let button = scopeButton() else { return false }
            let bar = button.convert(button.bounds, to: nil)
            return !nativeCheckViews(panel.view).compactMap { $0 as? NSTextField }.contains { field in
                guard !field.isHiddenOrHasHiddenAncestor, field.visibleRect.intersects(field.bounds), field.stringValue == summary else { return false }
                let rect = field.convert(field.bounds, to: nil)
                return rect.minX >= bar.minX && rect.minY < bar.midY && rect.maxY > bar.midY
            }
        }
        func checkScopeText() {
            let labels = nativeCheckText(in: scopeRoot())
            let joined = labels.filter { $0.contains("·") || $0.contains("•") }
            require(joined.isEmpty, "范围标题、设备和条件不能用点号拼接：\(joined)")
        }
        func instructionEditor() -> ResourceTextEditor {
            guard let field = nativeCheckViews(panel.view).compactMap({ $0 as? ResourceTextEditor }).first,
                  field.text.isEditable && field.borderType != .noBorder else { fail("正文应有可辨认的输入边界并允许编辑") }
            return field
        }
        func checkWritingSpace() -> CGFloat {
            let field = instructionEditor()
            let height = field.text.visibleRect.height
            require(height >= window.contentLayoutRect.height * 0.5 && abs(height - field.contentSize.height) <= 1,
                    "正文实际可输入区域应占详情至少一半并填满边框：\(height)，视口 \(field.contentSize)，详情 \(window.contentLayoutRect)")
            let blank = NSPoint(x: field.text.visibleRect.midX, y: field.text.visibleRect.maxY - 10)
            let hit = panel.view.hitTest(field.text.convert(blank, to: panel.view.superview))
            require(hit === field.text, "编辑器底部留白应直接接受文本点击")
            if let button = scopeButton(), let save = nativeCheckButton(panel.view, "保存") {
                let action = button.convert(button.bounds, to: nil)
                let commit = save.convert(save.bounds, to: nil)
                let gap = field.convert(field.bounds, to: nil).minY - action.maxY
                require(abs(action.midY - commit.midY) <= 2 && action.maxX < commit.minX && (0...28).contains(gap),
                        "启用范围和保存应在同一底栏，正文下方不留空行。范围 \(action)，保存 \(commit)，间距 \(gap)")
            }
            print("PASS 资源正文可编辑高度 \(height) / \(window.contentLayoutRect.height) pt")
            return height
        }
        nativeCheckClick(nativeCheckControl(panel.view, "library-new", as: NSButton.self))
        expect("连接多台设备时新建也应直接打开编辑器，无需指定保存设备") {
            nativeCheckButton(panel.view, "创建") != nil && scopeButton() == nil && window.attachedSheet == nil
        }
        let newSpace = checkWritingSpace()
        snapshot("resource-editor-new")
        let index = table.rows.firstIndex { $0.title == name }!
        table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
        let localKey = NetworkAgentID(peer: nil, id: target.id)
        expect("已保存的指令应直接显示正文，未启用状态只出现于资源列表") {
            showsSummaryOnce("未启用") && scope(target) == nil && scope(localKey) == nil
        }
        let writingSpace = checkWritingSpace()
        require(abs(writingSpace - newSpace) <= 1, "已有资源的启用范围入口不应比新建时多占一行")
        let originalField = instructionEditor()
        let originalPosition = originalField.convert(originalField.bounds, to: nil)
        require(instructionEditor().text.string == first && !nativeCheckText(in: panel.view).contains { $0.hasPrefix("保存在 ") },
                "初始界面应优先显示正文并省去保存位置")
        nativeCheckClick(scopeButton())
        expect("应能分别选择两台设备上的同名代理") {
            source.drafts[.resource(id)]?.body == first && scope(target)?.isEnabled == true
                && range(localKey) == "未启用" && range(target) == "未启用"
        }
        let sheet = presentedScope()
        settle(sheet)
        require(nativeCheckText(in: scopeRoot()).contains { $0.contains(name) && $0.contains("启用范围") },
                "代理列表应标明资源和操作")
        checkScopeText()
        for key in [target, localKey, target, localKey, target] {
            nativeCheckClick(scope(key))
            let text = nativeCheckText(in: scopeRoot())
            let node = key == localKey ? "本机" : "合成执行设备"
            require(currentSheet() === sheet && text.contains(node) && scope(target) == nil,
                    "快速切换同名代理时应只显示本次选择的设备：\(node)")
            checkScopeText()
            nativeCheckClick(nativeCheckButton(scopeRoot(), "取消"))
        }
        require(originalField.convert(originalField.bounds, to: nil) == originalPosition, "打开代理列表不能改变正文大小或位置")
        nativeCheckClick(scope(target))
        chooseMode(2)
        nativeCheckClick(nativeCheckButton(scopeRoot(), "取消"))
        settle(window)
        require(currentSheet() === sheet && range(target) == "未启用" && body(1) == nil,
                "取消应回到同一张表单的代理列表，不写入原生配置")
        nativeCheckClick(scope(target))
        settle(presentedScope())
        capture(presentedScope(), to: output, as: "resource-scope-all")
        chooseMode(2)
        guard let project = nativeCheckControl(scopeRoot(), "resource-scope-project", as: ToolField.self) else { fail("项目路径不可用") }
        project.stringValue = "/projects/Design"
        project.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: project))
        // The fixture executable cannot supply a model catalog. Keep the project draft
        // and allow the user to set the exact model and provider IDs anyway.
        func input(_ id: String) -> ToolField? {
            nativeCheckControl(scopeRoot(), "resource-scope-" + id, as: ToolField.self)
        }
        expect("目录不可用时仍应能手动输入模型 ID") { input("model")?.isHiddenOrHasHiddenAncestor == false }
        guard let provider = input("provider"), let model = input("model") else { fail("缺少模型条件") }
        nativeCheckEdit(provider, value: "local")
        nativeCheckEdit(model, value: "review")
        settle(window)
        settle(presentedScope())
        require(currentSheet() === sheet && scope(target) == nil && sheet.attachedSheet == nil &&
                originalField.convert(originalField.bounds, to: nil) == originalPosition,
                "条件编辑应复用同一张表单，主窗口正文保持原位")
        require(nativeCheckText(in: scopeRoot()).contains { $0.contains(name) && $0.contains("Codex") },
                "范围表单必须标明代理与资源")
        let labels = nativeCheckViews(scopeRoot()).compactMap { $0 as? NSTextField }
        func baseline(_ field: NSTextField) -> CGFloat {
            field.convert(field.bounds, to: nil).maxY - field.alignmentRectInsets.top - field.firstBaselineOffsetFromTop
        }
        for field in [project, provider, model] {
            guard let label = labels.first(where: { !$0.isEditable && $0.stringValue == field.accessibilityLabel() })
            else { fail("范围输入框缺少对应的标签") }
            let delta = abs(baseline(field) - baseline(label))
            require(delta <= 1, "\(label.stringValue)与输入文字的基线相差 \(delta) pt")
        }
        capture(presentedScope(), to: output, as: "resource-scope-editor")
        applyScope()
        expect("为远端代理单独设置范围应保留本机同名实例") {
            guard let description = range(target) else { return false }
            return ["/projects/Design", "local", "review"].allSatisfy { description.contains($0) }
                && range(localKey) == "未启用" && scope(target)?.isEnabled == true
        }
        checkScopeText()
        expect("仅按条件加载的资源不应显示为始终启用") {
            table.rows.first(where: { $0.title == name })?.detail == "按条件启用"
        }
        capture(presentedScope(), to: output, as: "resource-scope-conditional")
        require(body(1) == nil && body(0) == nil, "按条件启用不应写入任一代理的原生配置")
        nativeCheckClick(scope(target))
        chooseMode(0)
        applyScope()
        expect("取消唯一的条件后，目标应恢复为未启用") {
            range(target) == "未启用" && scope(target)?.isEnabled == true
        }
        nativeCheckClick(scope(target))
        applyScope()
        expect("启用后，代理页和资源库应指向同一个启用关系") {
            range(target) == "所有项目" && agentToggle()?.state == .on && body(1)?.contains(first) == true
        }
        require(body(0) == nil && range(localKey) == "未启用", "资源写到了另一台设备上的同 ID 代理")
        require(table.rows.filter { $0.title == name }.count == 1, "远端副本不应重复显示")
        let field = instructionEditor()
        let editor = field.text
        func checkLayout() {
            let textRect = field.convert(field.bounds, to: nil)
            require(editor.visibleRect.height >= editor.bounds.height - 1,
                    "两台代理和短正文应能同时展示，正文 \(editor.bounds) 可见 \(editor.visibleRect)")
            guard let types = nativeCheckViews(panel.view).compactMap({ $0 as? ToolTable }).first(where: { $0.accessibilityLabel() == "资源类别" }),
                  let scroll = types.enclosingScrollView else { fail("未显示类别列表") }
            require(types.numberOfRows == RuntimeResourceKind.templateKinds.count && types.visibleRect.height >= types.bounds.height - 1,
                    "所有资源类别应完整展示，列表 \(types.frame) 视口 \(scroll.contentSize)")
            settle(presentedScope())
            for key in [localKey, target] {
                guard let button = scope(key) else { fail("同名代理应能分别操作") }
                let rect = button.convert(button.bounds, to: nil)
                require(button.window === currentSheet() && !rect.isEmpty && button.visibleRect.intersection(button.bounds).height >= button.bounds.height - 1,
                        "两台同名代理应在范围表单中完整显示，\(rect) / \(button.visibleRect)")
            }
            let texts = nativeCheckViews(panel.view).compactMap { $0 as? NSTextField }
            guard let field = texts.first(where: { $0.isEditable && $0.stringValue == name && $0.accessibilityLabel() == "标题" }) else { fail("标题应可直接编辑并保留辅助名称") }
            let title = field.convert(field.bounds, to: nil)
            require(abs(title.minX - textRect.minX) <= 2 && title.minY >= textRect.maxY - 1 && title.minY - textRect.maxY <= 12,
                    "标题与正文应在同一列并且相邻：\(title)，\(textRect)")
            guard let search = nativeCheckControl(panel.view, "library-search", as: NSSearchField.self),
                  let add = nativeCheckControl(panel.view, "library-new", as: NSButton.self)
            else { fail("列表缺少搜索或新建入口") }
            let queryRect = search.convert(search.bounds, to: nil)
            let addRect = add.convert(add.bounds, to: nil)
            let tableRect = table.convert(table.bounds, to: nil)
            require(queryRect.width >= 120 && queryRect.maxX <= addRect.minX && addRect.maxX <= tableRect.maxX + 2
                    && abs(queryRect.midY - addRect.midY) <= 2, "资源搜索与新建按钮应在列表栏并排，\(queryRect)，\(addRect)")
            guard let category = types.view(atColumn: 0, row: 0, makeIfNecessary: true) as? NSTableCellView else { fail("类别行不可见") }
            for id in ["library-git", "library-native"] {
                guard let button = nativeCheckControl(panel.view, id, as: NSButton.self) else { fail("来源入口不可见") }
                require(button.isEnabled && button.convert(button.bounds, to: nil).maxX < queryRect.minX,
                        "来源应在侧栏并可直接操作")
                checkSidebarAction(button, beside: category)
            }
            let rowHeight = types.rect(ofRow: 0).height
            require(rowHeight <= 32, "单行类别不应占用双行资源的行高：\(rowHeight)")
            print("PASS 资源库单行类别 \(rowHeight) pt，短正文 \(textRect.height) pt，窗口宽 \(window.frame.width) pt")
        }
        checkLayout()
        let original = window.frame
        require(abs(original.width - 820) < 1, "窄窗检查需要使用资源库最小宽度，实际 \(original.width)")
        window.setFrame(NSRect(origin: original.origin, size: NSSize(width: 1040, height: 730)), display: false)
        settle(window)
        checkLayout()
        capture(presentedScope(), to: output, as: "resource-scope-dark")
        window.setFrame(original, display: false)
        settle(window)
        checkLayout()
        require(abs(editor.visibleRect.height - writingSpace) <= 1, "打开范围时不应占用正文空间")
        finishScope()
        expect("关闭后仅资源列表显示最新启用数量，代理行不再可操作") {
            showsSummaryOnce("已启用于 1 个代理") && scope(target) == nil
        }
        require(abs(checkWritingSpace() - writingSpace) <= 1, "关闭范围时不应改变正文高度")
        snapshot("resource-editor-dark")
        NSApp.appearance = NSAppearance(named: .aqua)
        window.appearance = NSApp.appearance
        settle(window)
        require(window.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .aqua, "浅色验收窗口没有切换外观")
        snapshot("resource-editor-light")
        window.setFrame(NSRect(origin: original.origin, size: NSSize(width: 1040, height: 730)), display: false)
        settle(window)
        require(checkWritingSpace() >= writingSpace + 730 - original.height - 2, "放大窗口应增加正文可编辑高度")
        snapshot("resource-editor-wide")
        window.setFrame(original, display: false)
        settle(window)
        require(abs(checkWritingSpace() - writingSpace) <= 1, "缩小窗口后正文应随之收缩")
        nativeCheckClick(scopeButton())
        settle(window)
        checkLayout()
        capture(presentedScope(), to: output, as: "resource-scope-light")
        guard let line = scope(target)?.superview, let action = scope(target) else { fail("无法定位代理行") }
        let labelsInRow = nativeCheckViews(line).compactMap { $0 as? NSTextField }
        guard let identity = labelsInRow.first(where: { $0.stringValue == "Codex" }),
              let location = labelsInRow.first(where: { $0.stringValue == "合成执行设备" }) else { fail("缺少代理名或设备名") }
        require(identity.toolTip == identity.stringValue && location.toolTip?.contains("直接运行") == true,
                "代理名和接入路径应可悬停查看原文")
        // Stress the actual row before dismissing it. Only the fixture labels change.
        let originalName = identity.stringValue, originalLocation = location.stringValue
        identity.stringValue = "Codex ProductionWorkspaceReleaseEngineeringAppleSilicon-02"
        location.stringValue = "跨区协作环境（远程构建与部署专用工作站）-上海"
        settle(presentedScope())
        let actionRect = action.convert(action.bounds, to: nil)
        require(action.visibleRect.intersection(action.bounds).width >= action.bounds.width - 1 && actionRect.maxX <= scopeRoot().bounds.width
                && [identity, location].allSatisfy { $0.visibleRect.intersects($0.bounds) && $0.convert($0.bounds, to: nil).maxX < actionRect.minX },
                "超长名称不应遮住操作按钮")
        capture(presentedScope(), to: output, as: "resource-scope-long")
        identity.stringValue = originalName
        location.stringValue = originalLocation
        presentedScope().cancelOperation(nil)
        require(currentSheet() == nil, "Esc 应关闭代理列表")
        window.appearance = nil
        NSApp.appearance = originalAppearance
        settle(window)
        if let button = agentToggle(), let settingsWindow = button.window {
            button.scrollToVisible(button.bounds)
            capture(settingsWindow, to: output, as: "network-agent-resources")
        }
        let writingHeight = field.bounds.height
        guard let initialScope = scopeButton() else { fail("已有指令缺少启用范围入口") }
        let scopeFrame = initialScope.convert(initialScope.bounds, to: nil)
        snapshot("resource-editor-ready")
        guard let layout = editor.layoutManager, let container = editor.textContainer else { fail("正文没有文字容器") }
        require(window.makeFirstResponder(editor), "正文应能获得键盘焦点")
        editor.selectAll(nil)
        let longText = String(repeating: "核对当前项目的资源和代理。", count: 180)
        editor.insertText(longText, replacementRange: editor.selectedRange())
        settle(window)
        layout.ensureLayout(for: container)
        let wrapped = layout.usedRect(for: container)
        require(wrapped.height > window.contentLayoutRect.height && editor.bounds.height >= wrapped.maxY - 1
                && abs(writingHeight - field.bounds.height) <= 1 && scopeButton()?.visibleRect.isEmpty == false,
                "长指令应在编辑器内滚动。正文 \(wrapped)，编辑区域 \(editor.bounds)，视口高度 \(writingHeight) → \(field.bounds.height)")
        editor.scrollRangeToVisible(NSRange(location: (longText as NSString).length, length: 0))
        settle(window)
        require(editor.visibleRect.maxY >= editor.bounds.maxY - 2, "应能滚动至长指令的插入点")
        let selected = NSRange(location: longText.utf16.count - 6, length: 4)
        editor.setSelectedRange(selected)
        let visible = editor.visibleRect
        nativeCheckClick(scopeButton())
        settle(presentedScope())
        require(scope(target) != nil && editor.visibleRect == visible, "打开范围不应挤占长正文或滚回开头")
        nativeCheckClick(scope(target))
        chooseMode(2)
        nativeCheckClick(nativeCheckButton(scopeRoot(), "取消"))
        finishScope()
        require(editor.string == longText && editor.selectedRange() == selected && instructionEditor().text === editor &&
                editor.visibleRect == visible && source.isDirty(.resource(id)),
                "设置范围后应保留正文草稿、选区和阅读位置")
        editor.string = second
        editor.didChangeText()
        expect("改回短指令后正文仍应铺满输入框，且不残留滚动空间") {
            abs(editor.bounds.height - field.contentSize.height) <= 1 && editor.visibleRect.minY == 0
        }
        expect("编辑内容后应可保存") { nativeCheckButton(panel.view, "保存")?.isEnabled == true }
        guard let save = nativeCheckButton(panel.view, "保存"), let currentScope = scopeButton() else {
            fail("编辑时找不到保存或启用范围")
        }
        require(save.toolTip == "保存后同步到已启用的代理" && !nativeCheckText(in: panel.view).contains("保存后同步到已启用的代理"),
                "同步说明随保存按钮提供，输入后不应在底栏插入另一段文字")
        require(scopeFrame == currentScope.convert(currentScope.bounds, to: nil) && abs(field.bounds.height - writingHeight) <= 1,
                "编辑时启用范围和正文视口应保持稳定")
        snapshot("resource-editor-dirty")
        save.performClick(nil)
        expect("更新源资源后远端应同步到新版本") {
            body(1)?.contains(second) == true && body(0) == nil && scopeButton() != nil && currentSheet() == nil
                && !source.isWorking && !source.isDirty(.resource(id))
        }
        guard let item = panel.network.resources.first(where: { $0.item.id == id }),
              let row = panel.network.bindings(item).first(where: { $0.agent.key == target })
        else { fail("找不到刚刚启用的资源") }
        func marked(_ key: NetworkAgentID) -> Bool {
            guard let parent = scope(key)?.superview else { return false }
            return (parent.layer?.backgroundColor?.alpha ?? 0) > 0 && !parent.visibleRect.isEmpty
        }
        panel.reveal(target)
        expect("从代理跳转应定位高亮对应设备，并完整保留同名的另一台代理") {
            range(localKey) == "未启用" && range(target) == "所有项目" && marked(target) && !marked(localKey)
                && table.rows.first(where: { $0.title == name })?.detail?.contains("已启用于 1 个代理") == true
        }
        settle(presentedScope())
        capture(presentedScope(), to: output, as: "resource-agent-jump")
        panel.reveal(localKey, resource: item.key)
        expect("再次定位同名代理应只改变高亮，不改变原生配置或启用范围") {
            marked(localKey) && !marked(target) && range(target) == "所有项目" && body(0) == nil && body(1)?.contains(second) == true
        }
        expect("定位提示应自行消失，不保留隐藏筛选") {
            !marked(localKey) && !marked(target) && scope(localKey) != nil && scope(target) != nil
        }
        finishScope()
        navigation.kind = .skills
        navigation.selection = nil
        expect("切换类别应离开刚才的指令") { scope(target) == nil && !table.rows.contains { $0.title == name } }
        panel.reveal(target, resource: item.key)
        expect("从代理的具体资源跳转应回到对应类别，并显示两台设备的启用范围") {
            table.selectedRow >= 0 && table.rows[table.selectedRow].title == name
                && marked(target) && range(localKey) == "未启用" && range(target) == "所有项目"
        }
        panel.network.resolve(row, .unmanage)
        expect("停止同步应同时更新两个入口，并保留原生内容") {
            range(target) == "未启用" && agentToggle() == nil && body(1)?.contains(second) == true
                && panel.network.linkedNodes(for: item.key).isEmpty
        }
        // The user removes the unmanaged file, then adds the resource back
        // from the other end of the relationship.
        try! FileManager.default.removeItem(at: files[1])
        guard let targets = settings.detail?.children.compactMap({ $0 as? ResourceTargetsController }).first,
              let choices = targets.resourceMenu().items.first(where: { $0.title == navigation.kind.templateTitle })?.submenu,
              let choice = choices.items.firstIndex(where: { $0.title.hasPrefix(name) && $0.isEnabled })
        else { fail("代理的添加资源菜单应列出其他节点的指令") }
        choices.performActionForItem(at: choice)
        expect("从代理添加资源应同时更新资源库中的该代理") {
            agentToggle()?.state == .on && range(target) == "所有项目" && body(1)?.contains(second) == true && body(0) == nil
        }
        finishScope()
        let edited = "A new version from a different editor"
        let draft = "Keep this unsaved draft"
        source.drafts[.resource(id)]?.body = draft
        let concurrent = try! local.transport!.saveResourceTemplate(ResourceTemplate(
            id: id, name: name, content: .instructions(body: edited)))
        expect("应自动收到来源节点的外部修改") { source.catalog.summaries.contains(concurrent.summary) }
        require(source.drafts[.resource(id)]?.body == draft, "外部修改不能覆盖正在编辑的草稿")
        expect("应能验证草稿和来源的版本") { nativeCheckButton(panel.view, "保存")?.isEnabled == true }
        nativeCheckButton(panel.view, "保存")?.performClick(nil)
        expect("草稿不能覆盖来源节点上已发生的改动") {
            source.failure != nil && source.drafts[.resource(id)]?.body == draft
        }
        nativeCheckButton(panel.view, "还原")?.performClick(nil)
        expect("还原时应重新读取来源节点保存的版本") {
            source.drafts[.resource(id)]?.body == edited && showsSummaryOnce("有代理需要处理")
        }
        nativeCheckClick(scopeButton())
        expect("范围表单应能同步过期副本") { nativeCheckButton(scopeRoot(), "同步")?.isEnabled == true }
        nativeCheckButton(scopeRoot(), "同步")?.performClick(nil)
        expect("同步应让旧副本跟上新版") { body(1)?.contains(edited) == true && body(0) == nil }
        finishScope()
        let newest = "Follow this saved version in the clean editor"
        _ = try! local.transport!.saveResourceTemplate(ResourceTemplate(
            id: id, name: name, content: .instructions(body: newest)))
        expect("未修改的编辑器应自动跟随来源变化") { source.drafts[.resource(id)]?.body == newest }
        // Reverse the direction with a different saved instruction. The local
        // target has the same runtime ID as the source node's agent.
        guard let peer = panel.network.node(target.peer), let transport = peer.store.transport,
              let localNode = panel.network.node(nil) else { fail("缺少测试节点") }
        let remoteText = "From the remote library"
        let remote = try! transport.saveResourceTemplate(ResourceTemplate(
            id: "", name: "远端约定", content: .instructions(body: remoteText))).summary
        let remoteKey = LibraryResourceKey(peer: target.peer, id: remote.id)
        let remoteRow = remoteKey.rowID
        expect("另一台设备创建的资源应出现在同一目录") { table.rows.contains { $0.id == remoteRow } }
        table.selectRowIndexes(IndexSet(integer: table.rows.firstIndex { $0.id == remoteRow }!), byExtendingSelection: false)
        expect("切换资源后范围表单不应自动打开") {
            table.selection == [remoteRow] && navigation.owner == remoteKey.peer && navigation.selection == .resource(remote.id)
                && panel.children.compactMap { $0 as? ResourceDetailController }.first?.showsResourceForCheck(remoteKey, body: remoteText) == true
                && scopeButton() != nil && currentSheet() == nil && window.attachedSheet == nil
        }
        nativeCheckClick(scopeButton())
        expect("远端创建的指令也可选择本机同名代理") { scope(localKey)?.isEnabled == true && range(target) == "未启用" }
        nativeCheckClick(scope(localKey))
        applyScope()
        expect("远端资源应只写入所选的本机代理") {
            body(0)?.contains(remoteText) == true && body(1)?.contains(remoteText) == false && range(localKey) == "所有项目"
        }
        guard let back = panel.network.resources.first(where: { $0.key == LibraryResourceKey(peer: target.peer, id: remote.id) }),
              let localRow = panel.network.bindings(back).first(where: { $0.agent.key == localKey })
        else { fail("跨设备应用后失去启用关系") }
        panel.network.resolve(localRow, .remove)
        expect("解除本机启用后应移除测试指令") { body(0)?.contains(remoteText) != true && range(localKey) == "未启用" }
        finishScope()
        checkResourceDetailReadRecovery(transport: transport, summary: remote, body: remoteText)
        checkScopeListScrolling(output: output)
        checkSessionResources(localNode, file: files[0], template: id, output: output)
        checkRelatedRules(in: panel.network, resource: item.key, navigator: navigation, nativeFile: files[1], window: window, output: output)
        print("PASS 网络资源库：同名代理、双向启用、保存分发、保留原生内容、并发草稿、重新同步")
    }

    private static func checkScopeListScrolling(output: URL) {
        let rows = (1...32).map { ToolUI.label("代理 \($0)") }
        let name = "跨平台构建、发布和回滚规程（macOS、iPadOS 与 Android）面向外部贡献者的代码审查与兼容性测试清单 2026 年 12 月版"
        let sheet = ResourceScopePanel(name: name, rows: ToolUI.column(rows)) {}
        defer { sheet.close() }
        settle(sheet)
        guard let first = rows.first, let last = rows.last, let scroll = last.enclosingScrollView,
              let document = scroll.documentView, let done = nativeCheckButton(sheet.contentView!, "完成") else {
            fail("代理列表缺少滚动区域或完成操作")
        }
        let heading = nativeCheckViews(sheet.contentView!).compactMap { $0 as? NSTextField }.first { $0.stringValue.contains(name) }
        require(heading?.toolTip?.contains(name) == true && sheet.contentView!.bounds.width <= 490,
                "超长资源名应能查看原文，表单宽度保持不变")
        // A nonclipping view's visibleRect can extend beyond its own bounds.
        // Compare the actual row positions in the scroll view's document.
        func visibleHeight(_ row: NSView) -> CGFloat {
            scroll.documentVisibleRect.intersection(row.convert(row.bounds, to: document)).height
        }
        let footer = done.convert(done.bounds, to: nil)
        require(visibleHeight(first) >= first.bounds.height - 1 && visibleHeight(last) == 0
                && sheet.contentView!.convert(sheet.contentView!.bounds, to: nil).contains(footer),
                "打开时应看到首行和完成按钮，末行仍在视口外：\(scroll.documentVisibleRect)，\(footer)")
        last.scrollToVisible(last.bounds)
        settle(sheet)
        require(visibleHeight(first) == 0 && visibleHeight(last) >= last.bounds.height - 1
                && done.convert(done.bounds, to: nil) == footer,
                "列表应能滚动到最后一个代理，完成按钮保持原位：\(scroll.documentVisibleRect)")
        capture(sheet, to: output, as: "resource-scope-scrolled")
        print("PASS 32 行列表与超长标题：滚动到最后一行时完成按钮保持原位")
    }
}
#endif
