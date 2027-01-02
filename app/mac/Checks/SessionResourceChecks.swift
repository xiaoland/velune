#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    /// The isolated Codex agent has no local binding. Copying an unmanaged instruction
    /// must neither rewrite it nor make a later edit reach the agent silently.
    static func checkSessionResources(_ node: LibraryNode, file: URL, template: String, output: URL) {
        guard let transport = node.store.transport else { fail("资源库未连接") }
        let library = node.library
        let window = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 700, height: 590),
                             styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        func expect(_ message: String, _ condition: () -> Bool) {
            let deadline = Date().addingTimeInterval(12)
            while !condition() && Date() < deadline { settle(window) }
            settle(window)
            require(condition(), "\(message) · \(library.failure ?? library.readFailure ?? "")")
        }
        let original = Data("Keep this instruction, including CRLF.\r\n".utf8)
        try! original.write(to: file)
        library.reload(manual: true)
        expect("未发现代理自己的指令") {
            library.catalog.sources.contains { $0.kind == .userInstructions && $0.runtimeId == "same" && !$0.items.isEmpty }
        }
        let importer = ResourceImportController(library: library, dismiss: {})
        window.contentViewController = importer
        window.setContentSize(NSSize(width: 620, height: 540))
        expect("默认导入应只收录副本") { nativeCheckButton(importer.view, "收录 1 项")?.isEnabled == true }
        require(nativeCheckButton(importer.view, "全选") == nil, "单项收录不应再有全选按钮")
        capture(window, to: output, as: "session-resources-import")
        nativeCheckClick(nativeCheckButton(importer.view, "收录 1 项"))
        expect("未收录原生内容") { library.catalog.summary(named: "Codex", kind: .userInstructions) != nil }
        let copy = library.catalog.summary(named: "Codex", kind: .userInstructions)!
        _ = try! transport.saveResourceTemplate(.init(id: copy.id, name: copy.name, content: .instructions(body: "Edited copy")))
        require((try? Data(contentsOf: file)) == original, "编辑副本不应改写代理的原生配置")
        let skill = try! transport.saveResourceTemplate(.init(id: "", name: "fixture-check", content: .skill(files: [
            TemplateSkillFile(path: "SKILL.md", bytes: Data("---\nname: fixture-check\ndescription: Check a change\n---\nCheck it.".utf8), executable: false)
        ]))).summary
        let style = try! transport.saveResourceTemplate(.init(id: "", name: "concise",
            content: .outputStyle(body: "Answer briefly."))).summary
        let rule = AssemblyRule(id: "fixture-check", name: "通用检查",
            condition: AssemblyCondition(project: nil, agentKind: "codex-0.166", provider: nil, model: nil, device: nil),
            effect: .enable, templateIds: [template, skill.id])
        try! transport.saveAssemblyRule(rule)
        try! transport.saveAssemblyRule(.init(id: "fixture-style", name: "简洁回复", condition: rule.condition,
                                             effect: .enable, templateIds: [style.id]))
        library.reload(manual: true)
        expect("新建技能未出现在资源库") { library.catalog.summaries.contains(skill) }
        let screen = AssemblyRulesController(source: node, runtimeID: "same", resourceID: nil, dismiss: {})
        window.contentViewController = screen
        window.setContentSize(NSSize(width: 700, height: 590))
        screen.viewWillAppear()
        guard let preview = nativeCheckControl(screen.view, "assembly-preview", as: ToolTable.self) else { fail("未显示启动预览") }
        expect("预览没有区分规则命中和代理支持") {
            preview.rows.contains { $0.id == template && $0.detail?.contains(rule.name) == true && $0.trailing == "按规则加载" }
                && preview.rows.contains { $0.id == skill.id && $0.trailing == "按规则加载" }
                && preview.rows.contains { $0.id == style.id && $0.trailing?.contains("Claude Code") == true }
                && preview.rows.contains { $0.id == copy.id && $0.trailing == "没有匹配的条件" }
        }
        require(preview.visibleRect.height > 100, "预览列表不能被压缩成空白")
        capture(window, to: output, as: "session-resources")
        let rules = ResourceAssemblyModel(transport: transport)
        let editor = AssemblyRuleEditor(source: node, model: rules, rule: rule, preselect: nil, seed: nil, dismiss: {})
        window.contentViewController = editor
        window.setContentSize(NSSize(width: 590, height: 600))
        settle(window)
        let more = nativeCheckControl(editor.view, "assembly-extra-conditions", as: DisclosureRow.self)!
        require(!more.isAccessibilityExpanded(), "没有填写的附加条件应默认收起")
        capture(window, to: output, as: "session-resources-rule")
        more.performClick(nil)
        settle(window)
        let project = nativeCheckViews(editor.view).compactMap { $0 as? ToolField }.first { $0.accessibilityLabel() == "项目路径" }!
        nativeCheckEdit(project, value: "/fixture")
        more.performClick(nil)
        require(more.toolTip == "1 项", "收起附加条件时应显示已设置的数量")
        more.performClick(nil)
        settle(window)
        require(project.stringValue == "/fixture" && !project.isHiddenOrHasHiddenAncestor, "折叠条件不应丢失项目路径")
        capture(window, to: output, as: "session-resources-conditions")
        let scoped = AssemblyRule(id: rule.id, name: rule.name,
            condition: AssemblyCondition(project: "/fixture", agentKind: nil, provider: nil, model: nil, device: nil),
            effect: rule.effect, templateIds: rule.templateIds)
        let existing = AssemblyRuleEditor(source: node, model: rules, rule: scoped, preselect: nil, seed: nil, dismiss: {})
        window.contentViewController = existing
        settle(window)
        require(nativeCheckControl(existing.view, "assembly-extra-conditions", as: DisclosureRow.self)?.isAccessibilityExpanded() == true,
                "已有的作用范围不能在编辑时被隐藏")
        let legacy = ["links": [copy.id: ["directory": "/fixture", "commit": "first", "version": copy.version]]]
        try! JSONSerialization.data(withJSONObject: legacy).write(to: transport.stateDirectory.appendingPathComponent("resource-git-sources.json"), options: .atomic)
        let restored = try! GitLibraryIndex.read(transport)
        let changed = try! transport.resourceCatalog().templates.first { $0.id == copy.id }!
        require(restored.state(copy, directory: "/fixture", commit: "next") == .update
                && restored.state(copy, directory: "/elsewhere", commit: "next") == .conflict
                && restored.state(changed, directory: "/fixture", commit: "next") == .conflict, "跨来源或本地改动不得被同名 Git 内容覆盖")
        checkGitLibrary(node, window: window, output: output)
        print("PASS 会话资源：只收录副本、预览命中与不支持、保留本地改动")
    }
}
#endif
