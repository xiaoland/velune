import AppKit
import VeluneBindings

extension GitLibraryIndex {
    static func read(_ transport: Transport) throws -> Self {
        try readGitLibraryIndex(homeDirectory: transport.stateDirectory.path)
    }

    func state(_ item: ResourceTemplateSummary?, directory: String, commit: String) -> GitResourceState {
        gitResourceState(index: self, current: item, directory: directory, commit: commit)
    }
}

@MainActor final class GitLibraryController: NSViewController {
    private let source: LibraryNode
    private let dismiss: () -> Void
    private let reveal: (ResourceTemplateSummary) -> Void
    private var library: ResourceLibraryModel { source.library }
    private let path = ToolUI.heading(L10n.text("从 Git 仓库导入"))
    private let content = NSView()
    private let empty = ToolUI.label(secondary: true, lines: 0)
    private let table = ToolTable(label: L10n.text("Git 资源"))
    private let detail = NSView()
    private let status = ToolUI.label(secondary: true, lines: 3)
    private lazy var choose = ToolButton(L10n.text("选择仓库…")) { [weak self] in self?.pick() }
    private let feedback = ReloadFeedback()
    private let refresh = WorkspaceActionButton(symbol: "arrow.clockwise", label: L10n.text("检查更新"))
    private lazy var save = ToolButton(L10n.text("加入资源库")) { [weak self] in self?.saveSelected() }
    private lazy var done = ToolButton(L10n.text("完成"), key: "\u{1b}") { [dismiss] in dismiss() }
    private var observation: ToolObservation?
    private var index = GitLibraryIndex(links: [:], recent: nil)
    private var directory: String?
    private var commit = ""
    private var items: [ResourceTemplate] = []
    private var preview: ResourcePreviewController?
    private var unchanged: Set<String> = []
    private var selected: ResourceTemplate? {
        let i = table.selectedRow
        guard items.indices.contains(i) else { return nil }
        return items[i]
    }

    init(source: LibraryNode, dismiss: @escaping () -> Void, reveal: @escaping (ResourceTemplateSummary) -> Void) {
        self.source = source
        self.dismiss = dismiss
        self.reveal = reveal
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        refresh.observeFeedback(feedback)
        refresh.perform = { [weak self] in
            guard let self, let directory else { return }
            load(directory, manual: true)
        }
        path.lineBreakMode = .byTruncatingMiddle
        let title = ToolUI.row(path, refresh, NSView(), choose)
        table.selectionChanged = { [weak self] in self?.showItem() }
        let list = table.scrollHost()
        let body = NSView()
        ToolUI.pin(content, in: body)
        empty.alignment = .center
        ToolUI.center(empty, in: body, inset: 24)
        for child in [list, detail] {
            child.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(child)
            child.topAnchor.constraint(equalTo: content.topAnchor).isActive = true
            child.bottomAnchor.constraint(equalTo: content.bottomAnchor).isActive = true
        }
        NSLayoutConstraint.activate([
            list.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            list.widthAnchor.constraint(equalToConstant: 200),
            detail.leadingAnchor.constraint(equalTo: list.trailingAnchor, constant: 12),
            detail.trailingAnchor.constraint(equalTo: content.trailingAnchor),
        ])
        let footer = ToolUI.row(status, done, save)
        status.setContentHuggingPriority(.defaultLow, for: .horizontal)
        footer.distribution = .fill
        // Both bars fit their controls. Only the document viewport takes extra height.
        for bar in [title, footer] { bar.setHuggingPriority(.required, for: .vertical) }
        let stack = ToolUI.column([title, body, footer], spacing: 12)
        stack.distribution = .fill
        ToolUI.pin(stack, in: view, inset: 16)
        for part in stack.arrangedSubviews { ToolUI.width(part, in: stack) }
        let changes = ToolObservation { [weak self] in self?.validate() }
        changes.watch(library)
        observation = changes
        if let transport = source.store.transport, let recent = try? GitLibraryIndex.read(transport).recent {
            load(recent)
        } else {
            validate()
        }
    }

    private func pick() {
        guard let window = view.window else { return }
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.beginSheetModal(for: window) { [weak self] result in
            guard result == .OK, let url = panel.url else { return }
            self?.load(url.resolvingSymlinksInPath().path)
        }
    }

    func load(_ directory: String, manual: Bool = false) {
        if self.directory != directory {
            self.directory = directory
            clear()
        }
        let name = URL(fileURLWithPath: directory).lastPathComponent
        if !manual { path.stringValue = name; path.toolTip = directory }
        library.run({ transport in
            (try GitLibraryIndex.read(transport), readGitLibrary(directory: directory))
        }, feedback: manual ? feedback : nil) { [weak self] index, result in
            guard let self, self.directory == directory else { return }
            self.index = index
            switch result {
            case .rejected(let reason):
                feedback.reset()
                path.stringValue = name
                path.toolTip = directory
                library.failure = L10n.diagnostic(reason)
                clear()
            case .loaded(let revision, let templates):
                if revision != commit { unchanged.removeAll() }
                commit = revision
                path.stringValue = L10n.text("{0}（{1}）", name, String(commit.prefix(10)))
                path.toolTip = directory + "\n" + commit
                let previous = table.selection.first
                items = templates
                let rows = templates.map { item in
                    let kind = TemplateDraft(item).kind
                    return ToolTable.Row(id: String(describing: kind) + "/" + item.name, title: item.name,
                                         detail: kind.templateTitle, symbol: kind.templateSymbol, help: item.name)
                }
                let selection = rows.first { $0.id == previous } ?? rows.first
                table.apply(rows, selection: selection.map { [$0.id] })
                if table.selectedRow >= 0 { table.scrollRowToVisible(table.selectedRow) }
                showItem()
            }
        }
        validate()
    }

    private func clear() {
        commit = ""
        items = []
        unchanged.removeAll()
        table.apply([])
        showItem()
    }

    private func showItem() {
        defer { validate() }
        guard preview?.item != selected else { return }
        let previous = preview
        previous?.view.removeFromSuperview()
        previous?.removeFromParent()
        preview = nil
        guard let item = selected else { return }
        let next = ResourcePreviewController(item, store: source.store,
            filePath: previous?.item.name == item.name ? previous?.filePath : nil)
        addChild(next)
        preview = next
        ToolUI.pin(next.view, in: detail)
    }

    private func validate() {
        let busy = library.isWorking
        choose.isEnabled = !busy
        refresh.isHidden = directory == nil
        refresh.isEnabled = !busy
        done.isEnabled = !busy
        content.isHidden = items.isEmpty
        empty.isHidden = !items.isEmpty
        empty.stringValue = directory == nil ? L10n.text("选择本地 Git 仓库。只读取当前提交的 velune/v1/ 目录。")
            : library.failure ?? L10n.text("正在读取…")
        save.isHidden = true
        save.isEnabled = false
        status.stringValue = items.isEmpty ? "" : library.failure ?? ""
        guard let item = selected, let directory else { return }
        var action: String?
        let message: String
        let current = library.catalog.summary(named: item.name, kind: TemplateDraft(item).kind)
        if let current, library.isDirty(.resource(current.id)) {
            message = L10n.text("请先保存或还原本地草稿。")
        } else {
            switch index.state(current, directory: directory, commit: commit) {
            case .new:
                message = L10n.text("导入后默认停用。")
                action = L10n.text("加入资源库")
            case .current: message = L10n.text("已收录此版本")
            case .conflict: message = L10n.text("同名资源来自其他来源或已在本地修改，保留原件。")
            case .update where current.map({ unchanged.contains($0.id) }) == true:
                message = L10n.text("内容没有变化。")
            case .update:
                message = L10n.text("请核对本次提交中的改动。")
                action = L10n.text("核对更新…")
            }
        }
        status.stringValue = library.failure ?? message
        if let action {
            save.title = action
            save.isHidden = false
            save.isEnabled = !busy
        }
    }

    private func saveSelected() {
        guard let item = selected, let directory, save.isEnabled else { return }
        let kind = TemplateDraft(item).kind
        guard let current = library.catalog.summary(named: item.name, kind: kind) else {
            apply(item, directory: directory, replacing: nil)
            return
        }
        guard index.state(current, directory: directory, commit: commit) == .update, !library.isDirty(.resource(current.id)) else { return }
        library.run({ try $0.readResourceTemplate(current.id) }) { [weak self] old in
            guard let self else { return }
            if old.content == item.content {
                unchanged.insert(current.id)
                validate()
                return
            }
            ToolUI.sheet(in: view.window, size: NSSize(width: 590, height: 470)) { [weak self] close in
                let diff = ResourceTextDiffView(native: Self.text(old), library: Self.text(item))
                let apply = ToolButton(L10n.text("采用更新")) { [weak self] in
                    close()
                    self?.apply(item, directory: directory, replacing: current)
                }
                let note = ToolUI.label(L10n.text("更新会同步到已启用的代理，并影响匹配条件的新会话。"), secondary: true, lines: 0)
                let stack = ToolUI.column([ToolUI.heading(item.name), note, diff,
                    ToolUI.row(NSView(), ToolButton(L10n.text("取消"), key: "\u{1b}", perform: close), apply)])
                let controller = NSViewController()
                controller.view = NSView()
                ToolUI.pin(stack, in: controller.view, inset: 14)
                for part in stack.arrangedSubviews { ToolUI.width(part, in: stack) }
                return controller
            }
        }
    }

    private static func text(_ item: ResourceTemplate) -> String {
        if case .skill(let files) = item.content {
            return files.map { file in
                let text = String(data: file.bytes, encoding: .utf8) ?? file.bytes.base64EncodedString()
                return (file.executable ? "+x " : "") + file.path + "\n" + text
            }.joined(separator: "\n\n")
        }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        return (try? String(decoding: encoder.encode(item.content), as: UTF8.self)) ?? ""
    }

    private func apply(_ item: ResourceTemplate, directory: String, replacing: ResourceTemplateSummary?) {
        if let replacing, library.isDirty(.resource(replacing.id)) { validate(); return }
        let revision = commit
        let name = item.name
        let kind = TemplateDraft(item).kind
        library.run({ transport in
            try transport.importGitResource(directory: directory, commit: revision, kind: kind,
                                            name: name, version: replacing?.version)
        }) { [weak self] result in
            guard let self else { return }
            let issues = result.reports.compactMap(\.incompleteDetail)
            if !issues.isEmpty { library.failure = issues.joined(separator: "\n") }
            dismiss()
            reveal(result.summary)
        }
    }
}
