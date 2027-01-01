import AppKit
import Combine
import VeluneBindings

@MainActor final class ChangeReviewController: NSViewController, NSTableViewDataSource, NSTableViewDelegate, NSMenuDelegate {
    private struct Scope: Equatable {
        let conversation: String?
        let directory: String?
    }

    private let store: ConversationStore
    private let repository = NSTextField(labelWithString: L10n.text("变更"))
    private let branch = NSTextField(labelWithString: "")
    private let spinner = NSProgressIndicator()
    private let files = NSTableView()
    private let split = NSSplitView()
    private let empty = NSTextField(wrappingLabelWithString: "")
    private let diffPane = ChangeReviewDiffView()
    private let root = NSStackView()
    private lazy var refresh = WorkspaceActionButton(symbol: "arrow.clockwise", label: L10n.text("刷新变更"))
    private let reloadFeedback = ReloadFeedback()
    private var workingFailure: ReadFailureView?
    private var changes: WorkingChanges?
    private var selection: String?
    private var generation: UInt64 = 0
    private var diffGeneration: UInt64 = 0
    private var lastScope: Scope?
    private var generating = false
    private var suppressSelection = false
    private var updateScheduled = false
    private var splitSized = false
    private var watch: AnyCancellable?

    private var scope: Scope {
        Scope(conversation: store.loadedConversationID, directory: store.loadedConversationWorkingDirectory)
    }

    init(store: ConversationStore) {
        self.store = store
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let appearance = AppearancePreferences.shared.values
        repository.font = appearance.uiFont(size: 14, weight: .semibold)
        repository.lineBreakMode = .byTruncatingMiddle
        branch.font = appearance.uiFont(size: 11)
        branch.textColor = .secondaryLabelColor
        branch.lineBreakMode = .byTruncatingTail
        let identity = NSStackView(views: [repository, branch])
        identity.orientation = .vertical
        identity.alignment = .leading
        identity.spacing = 2
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.isDisplayedWhenStopped = false
        spinner.widthAnchor.constraint(equalToConstant: 16).isActive = true
        spinner.heightAnchor.constraint(equalToConstant: 16).isActive = true
        spinner.setAccessibilityLabel(L10n.text("正在读取变更"))
        refresh.observeFeedback(reloadFeedback)
        refresh.perform = { [weak self] in self?.reload(manual: true) }
        let header = NSStackView(views: [identity, NSView(), spinner, refresh])
        header.spacing = 8
        header.edgeInsets = NSEdgeInsets(top: 8, left: 12, bottom: 8, right: 12)
        identity.bottomAnchor.constraint(lessThanOrEqualTo: header.bottomAnchor, constant: -header.edgeInsets.bottom).isActive = true
        let divider = NSBox()
        divider.boxType = .separator

        configureFiles()
        empty.alignment = .center
        empty.textColor = .secondaryLabelColor
        empty.isSelectable = true
        empty.isHidden = true

        root.orientation = .vertical
        root.alignment = .leading
        root.spacing = 0
        for item in [header, divider, empty, split] { addRow(item) }
        split.isHidden = true
        view = root
        syncStore()
        watch = store.objectWillChange.sink { [weak self] in self?.scheduleSync() }
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        if !splitSized, !split.isHidden, split.bounds.height >= 180 {
            splitSized = true
            split.setPosition(min(200, split.bounds.height * 0.4), ofDividerAt: 0)
        }
    }

    private func addRow(_ item: NSView, at index: Int? = nil) {
        if let index { root.insertArrangedSubview(item, at: index) } else { root.addArrangedSubview(item) }
        item.widthAnchor.constraint(equalTo: root.widthAnchor).isActive = true
    }

    private func configureFiles() {
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("file"))
        column.resizingMask = .autoresizingMask
        files.addTableColumn(column)
        files.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        files.headerView = nil
        files.style = .inset
        files.rowHeight = 34
        files.rowSizeStyle = .custom
        files.delegate = self
        files.dataSource = self
        files.target = self
        files.doubleAction = #selector(openClickedFile)
        files.setAccessibilityLabel(L10n.text("变更文件"))
        let menu = NSMenu.workspace()
        menu.delegate = self
        files.menu = menu
        let scroll = NSScrollView()
        scroll.documentView = files
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        split.isVertical = false
        split.dividerStyle = .thin
        split.addArrangedSubview(scroll)
        split.addArrangedSubview(diffPane)
    }

    private func scheduleSync() {
        guard !updateScheduled else { return }
        updateScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            updateScheduled = false
            syncStore()
        }
    }

    private func syncStore() {
        let current = scope
        let finished = generating && !store.isGenerating
        generating = store.isGenerating
        if current != lastScope {
            lastScope = current
            reloadFeedback.reset()
            changes = nil
            selection = nil
            setWorkingFailure(nil)
            refreshFiles()
            loadDiff(nil)
            reload()
        } else if finished {
            reload()
        }
    }

    private func reload(manual: Bool = false) {
        if manual {
            guard reloadFeedback.phase != .reading else { return }
            reloadFeedback.begin()
        }
        generation &+= 1
        let request = generation
        let expected = scope
        workingFailure?.retryEnabled = false
        if reloadFeedback.phase != .reading { spinner.startAnimation(nil) }
        store.readWorkingChanges { [weak self] result in
            guard let self, generation == request, scope == expected else { return }
            reloadFeedback.finish(succeeded: (try? result.get()) != nil)
            spinner.stopAnimation(nil)
            switch result {
            case .success(let value):
                setWorkingFailure(nil)
                changes = value.unavailable ? nil : value
                if let selection, changes?.files.contains(where: { $0.path == selection }) != true { self.selection = nil }
                refreshFiles()
                loadDiff(selection)
            case .failure(let error):
                setWorkingFailure(error.localizedDescription)
            }
        }
    }

    private func setWorkingFailure(_ detail: String?) {
        workingFailure?.removeFromSuperview()
        workingFailure = nil
        if let detail {
            let notice = ReadFailureView(title: L10n.text("无法读取变更"), detail: detail,
                                         retry: { [weak self] in self?.reload(manual: true) })
            addRow(notice, at: 2)
            workingFailure = notice
        }
    }

    private func refreshFiles() {
        let directory = changes?.repository ?? changes?.directory
        repository.toolTip = directory
        repository.stringValue = changes?.repository.map { URL(fileURLWithPath: $0).lastPathComponent } ?? L10n.text("变更")
        branch.stringValue = changes?.branch ?? (changes?.repository == nil ? "" : L10n.text("分离的 HEAD"))
        branch.isHidden = branch.stringValue.isEmpty
        suppressSelection = true
        files.reloadData()
        if let selection, let row = changes?.files.firstIndex(where: { $0.path == selection }) {
            files.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        } else { files.deselectAll(nil) }
        suppressSelection = false
        let hasFiles = changes?.repository != nil && changes?.files.isEmpty == false
        split.isHidden = !hasFiles
        empty.isHidden = hasFiles || changes == nil
        if let changes {
            empty.stringValue = changes.repository == nil
                ? L10n.text("不是 git 仓库\n{value}", changes.directory)
                : L10n.text("没有未提交的变更\n工作区与 HEAD 一致。")
        }
    }

    private func loadDiff(_ path: String?) {
        diffGeneration &+= 1
        let request = diffGeneration
        let expected = scope
        guard let path else { diffPane.showSelectionPrompt(); return }
        diffPane.begin(path: path)
        store.readFileDiff(path: path) { [weak self] result in
            guard let self, diffGeneration == request, scope == expected, selection == path else { return }
            switch result {
            case .success(let value): diffPane.show(value.unavailable ? nil : value)
            case .failure(let error):
                diffPane.fail(error.localizedDescription) { [weak self] in self?.loadDiff(path) }
            }
        }
    }

    func numberOfRows(in tableView: NSTableView) -> Int { changes?.files.count ?? 0 }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard let file = file(at: row) else { return nil }
        return ChangedFileCell(file: file)
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !suppressSelection else { return }
        let path = file(at: files.selectedRow)?.path
        guard path != selection else { return }
        selection = path
        loadDiff(path)
    }

    private func file(at row: Int) -> ChangedFile? {
        guard let files = changes?.files, files.indices.contains(row) else { return nil }
        return files[row]
    }

    private func fileURL(at row: Int) -> URL? {
        guard let repository = changes?.repository, let file = file(at: row) else { return nil }
        return URL(fileURLWithPath: repository).appendingPathComponent(file.path)
    }

    @objc private func openClickedFile() {
        if let url = fileURL(at: files.clickedRow), FileManager.default.fileExists(atPath: url.path) {
            NSWorkspace.shared.open(url)
        }
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        let row = files.clickedRow >= 0 ? files.clickedRow : files.selectedRow
        guard let url = fileURL(at: row) else { return }
        let exists = FileManager.default.fileExists(atPath: url.path)
        menu.command(L10n.text("打开"), enabled: exists) { NSWorkspace.shared.open(url) }
        menu.command(L10n.text("在访达中显示"), enabled: exists) { NSWorkspace.shared.activateFileViewerSelecting([url]) }
        menu.divider()
        menu.command(L10n.text("拷贝路径")) {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(url.path, forType: .string)
        }
    }
}
