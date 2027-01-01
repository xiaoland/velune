#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    static func checkGitLibrary(_ node: LibraryNode, window: NSWindow, output: URL) {
        let repo = output.appendingPathComponent("library-fixture")
        func write(_ path: String, _ text: String) {
            let file = repo.appendingPathComponent("velune/v1/" + path)
            try! FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try! Data(text.utf8).write(to: file)
        }
        func git(_ arguments: String...) {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
            process.currentDirectoryURL = repo
            process.arguments = ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
                                 "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"] + arguments
            try! process.run()
            process.waitUntilExit()
            require(process.terminationStatus == 0, "无法创建 Git 验收仓库")
        }
        let body = "---\nname: ui-check\ndescription: Review changes\n---\n\n逐项检查焦点、返回层级和跨窗口操作。"
        let checklist = "核对文件切换和刷新后的选择。"
        write("instructions/review.md", "Review with a small window.")
        write("skills/ui-check/SKILL.md", body)
        write("skills/ui-check/references/checklist.md", checklist)
        git("init", "-q")
        git("add", ".")
        git("commit", "-qm", "fixture")
        var imported = false
        func open() -> GitLibraryController {
            let controller = GitLibraryController(source: node, dismiss: {}) { _ in imported = true }
            window.contentViewController = controller
            window.setContentSize(NSSize(width: 700, height: 580))
            settle(window)
            return controller
        }
        func expect(_ message: String, _ condition: () -> Bool) {
            let end = Date().addingTimeInterval(10)
            while !condition() && Date() < end { settle(window) }
            settle(window)
            require(condition(), "\(message) \(node.library.failure ?? "")")
        }
        func control<T: NSView>(_ type: T.Type) -> T? {
            nativeCheckViews(window.contentView!).compactMap { $0 as? T }.first { !$0.isHiddenOrHasHiddenAncestor }
        }
        func selectSkill() {
            expect("仓库内容未加载") { control(ToolTable.self)?.rows.count == 2 && !node.library.isWorking }
            let table = control(ToolTable.self)!
            table.selectRowIndexes(IndexSet(integer: table.rows.firstIndex { $0.title == "ui-check" }!), byExtendingSelection: false)
            settle(window)
            guard let editor = control(ResourceTextEditor.self) else { fail("没有技能正文") }
            capture(window, to: output, as: imported ? "git-current" : "git-add")
            let size = editor.text.visibleRect.size
            print("Git 正文 \(size)，资源列表 \(table.visibleRect.size)，文件栏 \(control(ToolPicker.self)?.frame ?? .zero)")
            require(editor.text.string == body && !editor.text.isEditable && size.width > 390 && size.height > 320,
                    "技能正文应默认显示 SKILL.md 并填满右栏，实际 \(size)")
        }
        let first = open()
        capture(window, to: output, as: "git-empty")
        first.load(repo.path)
        selectSkill()
        nativeCheckClick(nativeCheckButton(first.view, "加入资源库"))
        expect("未收录技能") { imported && node.library.catalog.summary(named: "ui-check", kind: .skills) != nil }
        let recent = open()
        selectSkill()
        require(nativeCheckButton(recent.view, "核对更新…") == nil, "当前版本不应显示无法使用的更新操作")
        nativeCheckChoose(control(ToolPicker.self), title: "references/checklist.md")
        write("instructions/another.md", "Read the checklist.")
        write("skills/ui-check/references/checklist.md", checklist + " 第二版")
        git("add", ".")
        git("commit", "-qm", "new revision")
        nativeCheckClick(control(WorkspaceActionButton.self))
        expect("刷新后选择丢失或仍显示旧正文") {
            control(ToolTable.self)?.rows.count == 3 && control(ResourceTextEditor.self)?.text.string == checklist + " 第二版"
                && nativeCheckButton(recent.view, "核对更新…")?.isEnabled == true
        }
        capture(window, to: output, as: "git-update")
        // The narrowest library detail column has 420 pt minus the form insets.
        var draft = TemplateDraft(kind: .skills)
        draft.name = "ui-check"
        draft.skillFiles = [.init(path: "references/checklist.md", text: checklist), .init(path: "SKILL.md", text: body)]
        let form = ResourceFormController(draft: draft, editable: true, skillNames: [], models: [], changed: { edited in
            draft = edited
        })
        let host = NSViewController()
        host.view = ResourceDetailController.detailScroll([form.view])
        window.contentViewController = host
        window.setContentSize(NSSize(width: 420, height: 445))
        settle(window)
        guard let editor = control(ResourceTextEditor.self) else { fail("未显示技能编辑器") }
        capture(window, to: output, as: "skill-edit")
        require(editor.text.isEditable && editor.text.string == body && editor.text.visibleRect.width >= 365
                && editor.text.visibleRect.height >= 240, "最窄详情栏仍应能直接编辑清单，实际 \(editor.text.visibleRect)")
        nativeCheckChoose(control(ToolPicker.self), title: "references/checklist.md")
        guard let reference = control(ResourceTextEditor.self) else { fail("未切换到参考文件") }
        reference.text.string = "Edited"
        reference.text.didChangeText()
        nativeCheckChoose(control(ToolPicker.self), title: "SKILL.md")
        require(draft.skillFiles.map(\.text) == ["Edited", body] && control(ResourceTextEditor.self)?.text.string == body,
                "切换文件不得覆盖另一份正文")
        nativeCheckChoose(control(ToolPicker.self), title: "references/checklist.md")
        nativeCheckClick(nativeCheckViews(form.view).compactMap { $0 as? WorkspaceActionButton }.first { $0.accessibilityLabel() == "移除文件" })
        require(draft.skillFiles.map(\.path) == ["SKILL.md"] && control(ToolPicker.self) == nil,
                "移除辅助文件后应直接显示唯一清单")
        print("PASS Git 来源：读取最近仓库，正文宽度，已收录状态，跨提交保留资源和文件")
    }
}
#endif
