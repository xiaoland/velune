import AppKit
import Combine
import VeluneBindings

@MainActor final class ProjectLibraryController: NSViewController, NSTableViewDataSource, NSTableViewDelegate, NSSearchFieldDelegate {
    private enum Row {
        case heading(String)
        case project(UserProject)
        case suggestion(ProjectHost, ProjectSuggestion)
    }

    private let local: DeviceStore
    private let hub: DeviceHub?
    private var hosts: [ProjectHost] { ProjectHost.choices(local: local, hub: hub) }
    private var library: ProjectLibrary?
    private var suggestions: [ObjectIdentifier: [ProjectSuggestion]] = [:]
    private var selected: String?
    private var rows: [Row] = []
    private var applyingRows = false
    private var populated = false
    private var loading = false
    private var catalogRead = LatestRead()
    private var reloadPending = false
    private var watches: [AnyCancellable] = []
    private var editing = false
    private var failures: [ObjectIdentifier: String] = [:]
    private let search = NSSearchField()
    private let table = NSTableView()
    private let detail = NSView()
    private let status = ToolUI.label(secondary: true, lines: 3)
    private let plus = NSButton()
    private let minus = NSButton()
    private var form: ProjectFormController?

    init(local: DeviceStore, hub: DeviceHub?) {
        self.local = local
        self.hub = hub
        super.init(nibName: nil, bundle: nil)
        if let hub {
            watches = [
                hub.$state.map { state in
                    state?.controllers.map { "\($0.peerId):\($0.phase):\($0.connectionEpoch)" } ?? []
                }.removeDuplicates().dropFirst().receive(on: RunLoop.main).sink { [weak self] _ in
                    self?.form?.refreshAvailability()
                    self?.reload()
                },
                hub.projectLibrarySync.catalogChanged.receive(on: RunLoop.main).sink { [weak self] _ in
                    self?.reload()
                },
            ]
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        search.placeholderString = L10n.text("搜索项目")
        search.setAccessibilityIdentifier("project-library-search")
        search.delegate = self
        table.headerView = nil
        table.style = .inset
        table.selectionHighlightStyle = .regular
        table.backgroundColor = .clear
        table.rowHeight = 30
        table.dataSource = self
        table.delegate = self
        table.setAccessibilityIdentifier("project-library-list")
        table.addTableColumn(NSTableColumn(identifier: .init("project")))
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        configure(plus, symbol: "plus", name: L10n.text("新建项目…"), action: #selector(add))
        configure(minus, symbol: "minus", name: L10n.text("删除项目"), action: #selector(remove))
        let controls = ToolUI.row(plus, minus, NSView(), spacing: 2)
        let sidebar = NSStackView(views: [search, scroll, controls])
        sidebar.orientation = .vertical
        sidebar.alignment = .width
        sidebar.spacing = 8
        sidebar.edgeInsets = NSEdgeInsets(top: 14, left: 10, bottom: 8, right: 10)
        let material = NSVisualEffectView()
        material.material = .sidebar
        material.blendingMode = .withinWindow
        ToolUI.pin(sidebar, in: material)
        let root = NSView()
        for column in [material, detail] {
            column.translatesAutoresizingMaskIntoConstraints = false
            root.addSubview(column)
        }
        NSLayoutConstraint.activate([
            material.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            material.topAnchor.constraint(equalTo: root.topAnchor),
            material.bottomAnchor.constraint(equalTo: root.bottomAnchor),
            material.widthAnchor.constraint(equalToConstant: 230),
            detail.leadingAnchor.constraint(equalTo: material.trailingAnchor),
            detail.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            detail.topAnchor.constraint(equalTo: root.topAnchor),
            detail.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
        view = root
        rebuildRows()
        showEmpty()
    }

    private func configure(_ button: NSButton, symbol: String, name: String, action: Selector) {
        button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: name)
        button.bezelStyle = .regularSquare
        button.contentTintColor = .labelColor
        button.isBordered = false
        button.target = self
        button.action = action
        button.toolTip = name
        button.setAccessibilityLabel(name)
    }

    func open(projectID: String? = nil, on store: DeviceStore? = nil) {
        loadViewIfNeeded()
        if let projectID, !editing {
            if selected != projectID || form == nil {
                selected = projectID
                search.stringValue = ""
                showSelection()
            }
        }
        if let store, let peer = store.peerID { hub?.projectLibrarySync.sync(peerID: peer) }
        reload()
    }

    func create(seed: ProjectLocationSeed? = nil, preferred: DeviceStore? = nil,
                completed: ((DeviceStore, String, String) -> Void)? = nil) {
        loadViewIfNeeded()
        guard !editing, view.window?.attachedSheet == nil else { return }
        install(ProjectFormController(hosts: hosts, local: local, seed: seed, preferred: preferred) { [weak self] library, id, name in
            guard let self, let id else { return }
            accept(library, selecting: id)
            completed?(local, id, name)
        })
        form?.cancel = { [weak self] in self?.showSelection() }
        rebuildRows()
    }

    private func reload() {
        guard isViewLoaded else { return }
        guard !loading else { reloadPending = true; return }
        loading = true
        let ticket = catalogRead.begin()
        let candidates = hosts
        for host in candidates where host.available && !host.store.isPreview && !host.store.hasExecutionCatalog {
            host.store.refreshExecutionCatalog()
        }
        Task {
            do {
                let incoming = try await local.readProjectLibrary()
                let current = catalogRead.finish(ticket)
                if current || incoming.revision > (library?.revision ?? 0) {
                    let snapshot = installLibrary(incoming)
                    form?.receive(snapshot)
                }
            } catch {
                if catalogRead.finish(ticket) {
                    failures[ObjectIdentifier(local)] = L10n.diagnostic(error.localizedDescription)
                }
            }
            populated = true
            if form == nil {
                if selected == nil { selectFirstProject() }
                showSelection()
            }
            var nextSuggestions: [ObjectIdentifier: [ProjectSuggestion]] = [:]
            for host in candidates where host.available && !host.store.isPreview {
                if let suggestions = try? await host.store.readProjectSuggestions() {
                    nextSuggestions[ObjectIdentifier(host.store)] = suggestions
                }
            }
            suggestions = nextSuggestions
            loading = false
            rebuildRows()
            if reloadPending {
                reloadPending = false
                reload()
            }
        }
    }

    private func rebuildRows() {
        let query = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        func matches(_ value: String) -> Bool { query.isEmpty || value.localizedStandardContains(query) }
        let projects = (library?.projects ?? []).filter { matches($0.name) }
        var suggestionRows: [Row] = []
        for host in hosts {
            guard let available = suggestions[ObjectIdentifier(host.store)] else { continue }
            suggestionRows += available.filter { suggestion in
                host.available && matches(suggestion.name)
                && !(library?.projects.contains { $0.matchClues && $0.clues.contains(suggestion.clue) } ?? false)
            }.map { .suggestion(host, $0) }
        }
        rows = projects.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }.map { .project($0) }
        if !suggestionRows.isEmpty { rows += [.heading(L10n.text("建议"))] + suggestionRows }
        // Row indexes belong to the old snapshot until selection is restored by ID.
        applyingRows = true
        table.reloadData()
        if let row = rows.firstIndex(where: isSelected) { table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false) }
        else { table.deselectAll(nil) }
        applyingRows = false
        minus.isEnabled = !editing && form?.project != nil
        plus.isEnabled = !editing && (form?.project != nil || form == nil)
    }

    private func isSelected(_ row: Row) -> Bool {
        guard case .project(let project) = row else { return false }
        return project.id == selected
    }

    private func selectFirstProject() {
        selected = library?.projects.first?.id
    }

    /// The core's revision also orders snapshots carried by write receipts and
    /// conflict recovery, which can resume after another read on the main actor.
    @discardableResult private func installLibrary(_ incoming: ProjectLibrary) -> ProjectLibrary {
        if let library, library.revision > incoming.revision { return library }
        library = incoming
        failures[ObjectIdentifier(local)] = nil
        catalogRead.invalidate()
        return incoming
    }

    private func accept(_ updated: ProjectLibrary, selecting id: String?) {
        installLibrary(updated)
        selected = id
        editing = false
        if selected == nil { selectFirstProject() }
        showSelection()
        rebuildRows()
        reload()
    }

    private func showSelection() {
        guard let selected, let library,
              let project = library.projects.first(where: { $0.id == selected }) else {
            showEmpty()
            return
        }
        install(ProjectFormController(hosts: hosts, local: local, project: project, revision: library.revision,
                                      receivedLibrary: { [weak self] updated in
            guard let self else { return updated }
            let current = installLibrary(updated)
            rebuildRows()
            reload()
            return current
        }) { [weak self] updated, id, _ in
            self?.accept(updated, selecting: id)
        })
    }

    private func install(_ next: ProjectFormController?) {
        for child in children {
            child.view.removeFromSuperview()
            child.removeFromParent()
        }
        detail.subviews.forEach { $0.removeFromSuperview() }
        form = next
        if let next {
            next.busyChanged = { [weak self, weak next] busy in
                guard let self, let next, form === next else { return }
                editing = busy
                if !busy, let library { next.receive(library) }
                rebuildRows()
            }
            addChild(next)
            ToolUI.pin(next.view, in: detail)
        }
        rebuildRows()
    }

    private func showEmpty() {
        install(nil)
        let label = ToolUI.label(populated ? L10n.text("还没有项目。") : L10n.text("正在读取项目…"), secondary: true)
        let create = NSButton(title: L10n.text("新建项目…"), target: self, action: #selector(add))
        let stack = ToolUI.column([label, create], spacing: 12)
        stack.alignment = .centerX
        detail.addSubview(stack)
        stack.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: detail.centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: detail.centerYAnchor),
        ])
        if let message = failures[ObjectIdentifier(local)] {
            status.stringValue = message
            stack.addArrangedSubview(status)
            status.widthAnchor.constraint(lessThanOrEqualTo: detail.widthAnchor, constant: -40).isActive = true
            stack.addArrangedSubview(NSButton(title: L10n.text("重新读取"), target: self, action: #selector(retry)))
        }
    }

    @objc private func retry() { reload() }
    @objc private func add() { create() }

    @objc private func remove() {
        guard let form, let project = form.project, let window = view.window, window.attachedSheet == nil else { return }
        let alert = Self.deletionAlert(project)
        alert.beginSheetModal(for: window) { [weak form] response in
            if response == .alertFirstButtonReturn { form?.deleteProject() }
        }
    }

    static func deletionAlert(_ project: UserProject) -> NSAlert {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = L10n.text("删除「{value}」？", project.name)
        alert.informativeText = L10n.text("会话会保留，并移回「未归属」。")
        alert.addButton(withTitle: L10n.text("删除项目")).hasDestructiveAction = true
        alert.addButton(withTitle: L10n.text("取消")).keyEquivalent = "\u{1b}"
        return alert
    }

    func controlTextDidChange(_ notification: Notification) { rebuildRows() }
    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

    func tableView(_ tableView: NSTableView, isGroupRow row: Int) -> Bool {
        if case .heading = rows[row] { return true }
        return false
    }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        guard !editing, form?.project != nil || form == nil else { return false }
        if case .project = rows[row] { return true }
        return false
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        switch rows[row] {
        case .heading(let title):
            return ToolUI.heading(title)
        case .project(let project):
            let duplicates = library?.projects.filter { $0.name == project.name }.count ?? 0
            return rowView(duplicates > 1 ? L10n.text("{0}（{1}）", project.name, qualifier(for: project)) : project.name,
                           symbol: "folder")
        case .suggestion(let host, let suggestion):
            let duplicate = rows.filter { if case .suggestion(_, let value) = $0 { return value.name == suggestion.name }; return false }.count > 1
            let title = duplicate || !host.available ? L10n.text("{0}（{1}）", suggestion.name, host.name) : suggestion.name
            let button = NSButton(title: title, image: NSImage(systemSymbolName: "plus.circle", accessibilityDescription: nil) ?? NSImage(),
                                  target: self, action: #selector(adoptRow(_:)))
            button.alignment = .left
            button.imagePosition = .imageLeading
            button.isBordered = false
            button.lineBreakMode = .byTruncatingTail
            button.setAccessibilityLabel(L10n.text("添加「{value}」", title))
            button.isEnabled = !editing && (form == nil || form?.project != nil)
            button.tag = row
            let cell = NSTableCellView()
            ToolUI.pin(button, in: cell, inset: 4)
            return cell
        }
    }

    private func qualifier(for project: UserProject) -> String {
        for location in project.locations {
            if case .directory(let site, _, _) = location,
               let host = hosts.first(where: { $0.hostID == site.hostId }) {
                return host.name
            }
        }
        return L10n.text("同名项目")
    }

    private func rowView(_ title: String, symbol: String, secondary: Bool = false) -> NSTableCellView {
        let cell = NSTableCellView()
        let text = NSTextField(labelWithString: title)
        text.lineBreakMode = .byTruncatingTail
        if secondary { text.textColor = .secondaryLabelColor }
        let image = NSImageView(image: NSImage(systemSymbolName: symbol, accessibilityDescription: nil) ?? NSImage())
        image.contentTintColor = .secondaryLabelColor
        let row = ToolUI.row(image, text, NSView())
        ToolUI.pin(row, in: cell, inset: 4)
        cell.textField = text
        return cell
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !applyingRows, !editing, rows.indices.contains(table.selectedRow) else { return }
        switch rows[table.selectedRow] {
        case .heading, .suggestion: break
        case .project(let project):
            guard project.id != selected || form == nil else { return }
            selected = project.id
            showSelection()
        }
    }

    @objc private func adoptRow(_ button: NSButton) {
        guard rows.indices.contains(button.tag), case .suggestion(let host, let suggestion) = rows[button.tag] else { return }
        adopt(suggestion, on: host)
    }

    private func adopt(_ suggestion: ProjectSuggestion, on host: ProjectHost) {
        guard !editing, let library else { return }
        let current = form
        let progress = ToolUI.label(L10n.text("正在添加「{value}」…", suggestion.name), secondary: true)
        if current == nil { ToolUI.pin(progress, in: detail, inset: 18) }
        editing = true
        rebuildRows()
        Task {
            do {
                let locations = suggestion.locations.map {
                    ConfirmedProjectLocation(location: .directory(site: $0.site, path: $0.path, canonicalPath: $0.path),
                                             clues: [suggestion.clue])
                }
                let (updated, id) = try await local.editProjectLibrary(
                    .adoptSuggestion(name: suggestion.name, clue: suggestion.clue, locations: locations),
                    revision: library.revision)
                accept(updated, selecting: id)
            } catch {
                if let fresh = try? await local.readProjectLibrary() {
                    let snapshot = installLibrary(fresh)
                    form?.receive(snapshot)
                }
                editing = false
                let message = L10n.diagnostic(error.localizedDescription)
                if let form { form.showFailure(message) }
                else {
                    failures[ObjectIdentifier(local)] = message
                    showEmpty()
                }
                rebuildRows()
            }
        }
    }
}

#if VELUNE_DEV_CHECKS
extension ProjectLibraryController {
    func installLibraryForCheck(_ snapshot: ProjectLibrary) -> UInt64 { installLibrary(snapshot).revision }
}
#endif
