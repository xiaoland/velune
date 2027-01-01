import AppKit

/// Switching files must leave the full column available for reading and writing.
/// The manifest is fixed. A secondary file can be renamed without editing its body.
@MainActor final class SkillFilesController: NSViewController {
    private var files: [DraftSkillFile]
    private let editable: Bool
    private let changed: ([DraftSkillFile]) -> Void
    private let content = NSView()
    private var selected: Int
    private lazy var picker = ToolPicker([], selected: -1) { [weak self] index in
        self?.select(index)
    }
    private let name = ToolUI.heading("")
    private let add = WorkspaceActionButton(symbol: "plus", label: L10n.text("添加文件"))
    private let rename = WorkspaceActionButton(symbol: "pencil", label: L10n.text("重命名…"))
    private let remove = WorkspaceActionButton(symbol: "minus", label: L10n.text("移除文件"))

    var filePath: String? { files.indices.contains(selected) ? files[selected].path : nil }

    init(files: [DraftSkillFile], editable: Bool, filePath: String? = nil,
         changed: @escaping ([DraftSkillFile]) -> Void = { _ in }) {
        self.files = files
        self.editable = editable
        self.changed = changed
        selected = files.firstIndex { $0.path == (filePath ?? "SKILL.md") }
            ?? files.firstIndex { $0.path == "SKILL.md" } ?? 0
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        add.perform = { [weak self] in self?.editPath(adding: true) }
        rename.perform = { [weak self] in self?.editPath(adding: false) }
        remove.perform = { [weak self] in self?.removeSelected() }
        picker.setAccessibilityLabel(L10n.text("技能文件"))
        picker.cell?.lineBreakMode = .byTruncatingMiddle
        picker.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        picker.setContentHuggingPriority(.init(240), for: .horizontal)
        let tools = ToolUI.row(name, picker, rename, remove, add, spacing: 6)
        tools.distribution = .fill
        tools.setHuggingPriority(.required, for: .vertical)
        let stack = ToolUI.column([tools, content])
        stack.distribution = .fill
        ToolUI.pin(stack, in: view)
        ToolUI.width(tools, in: stack)
        ToolUI.width(content, in: stack)
        if editable { view.heightAnchor.constraint(greaterThanOrEqualToConstant: 255).isActive = true }
        select(selected)
    }

    private func select(_ index: Int) {
        selected = index
        let titles = files.map { file in
            let title = file.path.isEmpty ? L10n.text("未命名") : file.path
            return !editable && file.executable ? "+x " + title : title
        }
        picker.replace(titles, selected: index)
        picker.isHidden = files.count < 2
        name.isHidden = !picker.isHidden
        name.stringValue = titles.first ?? L10n.text("选择一个文件")
        add.isHidden = !editable
        rename.isHidden = !editable || filePath == "SKILL.md" || filePath == nil
        remove.isHidden = rename.isHidden
        content.subviews.forEach { $0.removeFromSuperview() }
        guard files.indices.contains(index) else { return }
        let file = files[index]
        let body: NSView
        if let text = file.text {
            let editor = ResourceTextEditor(text, editable: editable) { [weak self] text in
                self?.modify(file.id) { $0.text = text }
            }
            editor.text.setAccessibilityLabel(file.path)
            body = editor
        } else {
            body = ToolUI.label(L10n.text("二进制文件（{value} 字节）", file.bytes.count), secondary: true)
        }
        guard editable else { ToolUI.pin(body, in: content); return }
        let executable = ToolToggle(L10n.text("可执行"), checked: file.executable) { [weak self] value in
            self?.modify(file.id) { $0.executable = value }
        }
        let stack = ToolUI.column([body, executable])
        stack.distribution = .fill
        ToolUI.width(body, in: stack)
        ToolUI.pin(stack, in: content)
    }

    private func modify(_ id: UUID, _ update: (inout DraftSkillFile) -> Void) {
        guard let index = files.firstIndex(where: { $0.id == id }) else { return }
        update(&files[index])
        changed(files)
    }

    private func editPath(adding: Bool) {
        let original = adding ? nil : filePath
        let title = adding ? L10n.text("添加文件") : L10n.text("重命名")
        ToolUI.sheet(in: view.window, size: NSSize(width: 380, height: 120)) { [weak self] close in
            let field = ToolField.resource(original ?? "", placeholder: L10n.text("相对路径")) { _ in }
            field.setAccessibilityLabel(L10n.text("文件路径"))
            let confirm = ToolButton(title, key: "\r") { [weak self, weak field] in
                guard let self, let path = field?.stringValue else { return }
                close()
                if adding {
                    files.append(.init(path: path, text: ""))
                    select(files.count - 1)
                } else {
                    files[selected].path = path
                    select(selected)
                }
                changed(files)
            }
            field.changed = { [weak self, weak confirm] value in
                confirm?.isEnabled = !value.trimmingCharacters(in: .whitespaces).isEmpty
                    && self?.files.contains(where: { $0.path == value }) == false
            }
            confirm.isEnabled = false
            let actions = ToolUI.row(NSView(), ToolButton(L10n.text("取消"), key: "\u{1b}", perform: close), confirm)
            let stack = ToolUI.column([ToolUI.heading(title), field, NSView(), actions])
            stack.distribution = .fill
            let controller = NSViewController()
            controller.view = NSView()
            ToolUI.pin(stack, in: controller.view, inset: 16)
            ToolUI.width(field, in: stack)
            ToolUI.width(actions, in: stack)
            return controller
        }
    }

    private func removeSelected() {
        guard let path = filePath, path != "SKILL.md" else { return }
        files.remove(at: selected)
        select(max(0, min(selected, files.count - 1)))
        changed(files)
    }
}
