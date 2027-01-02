import AppKit
import Combine
import VeluneBindings

@MainActor final class ProjectFormController: NSViewController, NSTextFieldDelegate {
    typealias Saved = (ProjectLibrary, String?, String) -> Void
    private(set) var project: UserProject?
    private let local: DeviceStore
    private var revision: UInt64?
    private var locations: [ConfirmedProjectLocation] = []
    private let hosts: [ProjectHost]
    private let seed: ProjectLocationSeed?
    private let preferred: DeviceStore?
    private let receivedLibrary: ((ProjectLibrary) -> ProjectLibrary)?
    private let saved: Saved

    private let name = NSTextField()
    private let folders = ToolUI.column([], spacing: 7)
    private let match = NSButton(checkboxWithTitle: L10n.text("同仓库的其他检出也归入"), target: nil, action: nil)
    private let failure = ToolUI.label(secondary: true, lines: 0)
    private lazy var save = ToolButton(project == nil ? L10n.text("创建项目") : L10n.text("保存")) { [weak self] in
        self?.submit()
    }
    private let reload = NSButton()
    private let add = NSButton()
    private var fields: ProjectLocationFields?
    private var folderLabels: [(name: NSTextField, status: NSTextField)] = []
    private var folderButtons: [NSButton] = []
    private var catalogWatches: [AnyCancellable] = []
    private var busy = false
    private var changedProject: ProjectLibrary?
    private var manualName = false
    var busyChanged: ((Bool) -> Void)?
    var cancel: (() -> Void)?

    init(hosts: [ProjectHost], local: DeviceStore, seed: ProjectLocationSeed?, preferred: DeviceStore?, saved: @escaping Saved) {
        self.hosts = hosts
        self.local = local
        self.seed = seed
        self.preferred = preferred
        self.saved = saved
        receivedLibrary = nil
        super.init(nibName: nil, bundle: nil)
    }

    init(hosts: [ProjectHost], local: DeviceStore, project: UserProject, revision: UInt64,
         receivedLibrary: @escaping (ProjectLibrary) -> ProjectLibrary, saved: @escaping Saved) {
        self.hosts = hosts
        self.local = local
        self.project = project
        self.revision = revision
        self.receivedLibrary = receivedLibrary
        self.saved = saved
        seed = nil
        preferred = local
        super.init(nibName: nil, bundle: nil)
        resetLocations(project)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let creating = project == nil
        name.stringValue = project?.name ?? ""
        name.placeholderString = L10n.text("项目名称")
        name.setAccessibilityLabel(L10n.text("项目名称"))
        name.setAccessibilityIdentifier("project-name")
        name.delegate = self
        match.state = project?.matchClues == true ? .on : .off
        match.target = self
        match.action = #selector(formChanged)
        save.showFeedback(.idle)
        save.setAccessibilityIdentifier("project-save")
        add.title = L10n.text("添加文件夹…")
        add.target = self
        add.action = #selector(addFolder)
        reload.title = L10n.text("载入最新版本")
        reload.target = self
        reload.action = #selector(reloadProject)
        reload.isHidden = true
        failure.textColor = .systemRed
        failure.isHidden = true

        let heading = ToolUI.heading(creating ? L10n.text("新建项目") : L10n.text("项目详情"))
        heading.font = .systemFont(ofSize: 18, weight: .semibold)
        let locationTitle = ToolUI.heading(L10n.text("文件夹"))
        let locationCard = card([locationTitle, folders])
        let actions = ToolUI.row(reload, NSView())
        if creating {
            actions.addArrangedSubview(NSButton(title: L10n.text("取消"), target: self, action: #selector(cancelCreation)))
        }
        actions.addArrangedSubview(save)
        let stack = ToolUI.column([heading, card([name]), locationCard], spacing: 14)
        if !creating { stack.addArrangedSubview(card([match])) }
        stack.addArrangedSubview(failure)
        stack.addArrangedSubview(actions)
        stretchChildren(stack)
        view = ToolUI.scroll(stack, inset: 20)
        if creating, let seed { showLocationFields(seed: seed) }
        else { renderLocations() }
        catalogWatches = hosts.map {
            $0.store.$executionCatalog.dropFirst().receive(on: RunLoop.main).sink { [weak self] _ in
                self?.refreshFolderLabels()
            }
        }
        updateControls()
    }

    private func card(_ entries: [NSView]) -> NSView {
        let container = NSBox()
        container.boxType = .custom
        container.titlePosition = .noTitle
        container.borderWidth = 0
        container.cornerRadius = 9
        container.fillColor = .quaternaryLabelColor.withAlphaComponent(0.09)
        container.contentViewMargins = .zero
        let stack = ToolUI.column(entries, spacing: 9)
        stretchChildren(stack)
        let content = NSView()
        ToolUI.pin(stack, in: content, inset: 12)
        container.contentView = content
        return container
    }

    private func stretchChildren(_ stack: NSStackView) {
        for item in stack.arrangedSubviews {
            item.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        }
    }

    private func resetLocations(_ project: UserProject) {
        locations = project.locations.map { location in
            ConfirmedProjectLocation(location: location, clues: project.clues.filter { clue in
                guard let site = clue.site else { return true }
                if case .directory(let locationSite, _, _) = location { return site == locationSite }
                return false
            })
        }
    }

    func refreshAvailability() {
        refreshFolderLabels()
        updateControls()
    }

    private func refreshFolderLabels() {
        for (row, location) in zip(folderLabels, locations) {
            let description = describe(location.location)
            row.name.stringValue = description.title
            row.name.toolTip = description.title
            row.status.isHidden = description.available
        }
    }

    func receive(_ snapshot: ProjectLibrary) {
        guard !busy, let project, let revision,
              snapshot.revision > max(revision, changedProject?.revision ?? 0) else { return }
        let updated = snapshot.projects.first { $0.id == project.id }
        guard updated != project else {
            self.revision = snapshot.revision
            if changedProject != nil {
                changedProject = nil
                failure.isHidden = true
                updateControls()
            }
            return
        }
        let dirty = trimmedName != project.name || (match.state == .on) != project.matchClues
            || fields != nil || locations.map(\.location) != project.locations
        changedProject = snapshot
        if !dirty { reloadProject() }
        else {
            showFailure(L10n.text("项目已在别处更新。载入最新版本后再编辑。"))
            updateControls()
        }
    }

    private func renderLocations() {
        folders.arrangedSubviews.forEach { $0.removeFromSuperview() }
        folderLabels = []
        folderButtons = []
        for index in locations.indices {
            let field = ToolUI.label()
            field.lineBreakMode = .byTruncatingMiddle
            field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            field.setContentHuggingPriority(.defaultLow, for: .horizontal)
            let status = ToolUI.label(L10n.text("暂时连不上"), secondary: true)
            status.setAccessibilityIdentifier("project-folder-offline")
            status.setContentCompressionResistancePriority(.required, for: .horizontal)
            let button = NSButton(image: NSImage(systemSymbolName: "minus.circle", accessibilityDescription: L10n.text("移除文件夹")) ?? NSImage(),
                                  target: self, action: #selector(removeFolder(_:)))
            button.isBordered = false
            button.tag = index
            folderLabels.append((field, status))
            folderButtons.append(button)
            let row = ToolUI.row(field, status, NSView(), button)
            appendFolderView(row)
        }
        refreshFolderLabels()
        if locations.isEmpty { appendFolderView(ToolUI.label(L10n.text("还没有文件夹。"), secondary: true)) }
        folders.addArrangedSubview(add)
        if let fields { appendFolderView(fields) }
    }

    private func owner(withID id: String) -> ProjectHost? {
        hosts.first { $0.hostID == id }
            ?? (id == "local" ? hosts.first { $0.store.peerID == nil } : nil)
    }

    private func describe(_ location: ProjectLocation) -> (title: String, available: Bool) {
        let host: ProjectHost?
        let environment: String
        let path: String
        switch location {
        case .native(let space):
            host = owner(withID: space.hostId)
            environment = host?.store.executionCatalog?.environment(for: AgentID(space.runtimeId))?.localizedName
                ?? L10n.text("Cohub 云端")
            path = space.spaceId
        case .directory(let site, let folder, _):
            host = owner(withID: site.hostId)
            path = folder
            if site.filesystem == "local" {
                return (L10n.text("{0}：{1}", host?.name ?? L10n.text("运行环境"), path), host?.available == true)
            }
            environment = host?.store.executionEnvironments.first { $0.filesystem == site.filesystem }?.localizedName
                ?? (site.filesystem.hasPrefix("claude-cage-") ? "Claude Cage" : L10n.text("运行环境"))
        }
        let duplicate = ProjectEnvironment.choices(hosts).filter { $0.kind != .local && $0.name == environment }.count > 1
        let title = (duplicate ? host.map { L10n.text("{0}（{1}）", environment, $0.name) } : nil) ?? environment
        return (L10n.text("{0}：{1}", title, path), host?.available == true)
    }

    private func appendFolderView(_ item: NSView) {
        folders.addArrangedSubview(item)
        item.widthAnchor.constraint(equalTo: folders.widthAnchor).isActive = true
    }

    private func showLocationFields(seed: ProjectLocationSeed?) {
        let location = ProjectLocationFields(hosts: hosts, seed: seed, preferred: preferred)
        location.changed = { [weak self] in self?.locationChanged() }
        fields = location
        add.title = L10n.text("取消添加")
        renderLocations()
        locationChanged()
    }

    private func locationChanged() {
        if project == nil, !manualName, let fields {
            let item = fields.value.isEmpty ? seed?.value ?? "" : fields.value
            let suggested = seed?.value == item ? seed?.name : nil
            if !item.isEmpty { name.stringValue = suggested ?? URL(fileURLWithPath: item).lastPathComponent }
        }
        updateControls()
    }

    func controlTextDidChange(_ notification: Notification) {
        manualName = true
        updateControls()
    }

    @objc private func formChanged() { updateControls() }
    @objc private func cancelCreation() { if !busy { cancel?() } }

    @objc private func addFolder() {
        if fields == nil { showLocationFields(seed: nil) }
        else {
            fields = nil
            renderLocations()
        }
        add.title = fields == nil ? L10n.text("添加文件夹…") : L10n.text("取消添加")
        updateControls()
    }

    @objc private func removeFolder(_ sender: NSButton) {
        guard locations.indices.contains(sender.tag), !busy else { return }
        locations.remove(at: sender.tag)
        renderLocations()
        updateControls()
    }

    private var trimmedName: String { name.stringValue.trimmingCharacters(in: .whitespacesAndNewlines) }

    private func updateControls() {
        let valid = fields?.valid ?? true
        name.isEnabled = !busy
        add.isEnabled = !busy
        match.isEnabled = !busy
        fields?.environments.isEnabled = !busy
        fields?.path.isEnabled = !busy && fields?.selected?.host.available == true
        fields?.choose.isEnabled = !busy && fields?.selected?.host.available == true
        folderButtons.forEach { $0.isEnabled = !busy }
        save.showFeedback(busy ? .reading : .idle)
        save.isEnabled = !busy && changedProject == nil && valid && !trimmedName.isEmpty
        reload.isHidden = changedProject == nil
    }

    func showFailure(_ text: String) {
        failure.stringValue = text
        failure.isHidden = false
    }

    @objc private func submit() {
        guard save.isEnabled else { return }
        let input = fields.flatMap { fields in fields.valid ? fields.selected?.input(fields.value) : nil }
        let confirmationStore = fields?.selected?.host.store
        let proposedName = trimmedName
        let project = self.project
        let matchClues = match.state == .on
        var entries = locations
        commit(name: proposedName) {
            let fresh: ConfirmedProjectLocation?
            if let input, let confirmationStore {
                fresh = try await confirmationStore.confirmProjectLocation(input)
            } else {
                fresh = nil
            }
            if let fresh { entries.append(fresh) }
            if let project {
                return .edit(projectId: project.id, name: proposedName, locations: entries, matchClues: matchClues)
            }
            return .create(name: proposedName, location: fresh, matchClues: fresh?.clues.isEmpty == false)
        }
    }

    func deleteProject() {
        guard let project, !busy, changedProject == nil else { return }
        commit(name: project.name) { .delete(projectId: project.id) }
    }

    private func commit(name: String, edit: @escaping @MainActor () async throws -> ProjectLibraryEdit) {
        busy = true
        busyChanged?(true)
        failure.isHidden = true
        updateControls()
        Task {
            var attemptedRevision: UInt64?
            defer {
                busy = false
                updateControls()
                busyChanged?(false)
            }
            do {
                let action = try await edit()
                let revision: UInt64
                if let basis = self.revision { revision = basis }
                else { revision = try await local.readProjectLibrary().revision }
                attemptedRevision = revision
                let (snapshot, selected) = try await local.editProjectLibrary(action, revision: revision)
                saved(snapshot, selected, name)
            } catch {
                showFailure(L10n.diagnostic(error.localizedDescription))
                if let attemptedRevision, let fresh = try? await local.readProjectLibrary(),
                   fresh.revision != attemptedRevision {
                    let latest = receivedLibrary?(fresh) ?? fresh
                    if let project, latest.projects.first(where: { $0.id == project.id }) != project {
                        changedProject = latest
                        showFailure(L10n.text("项目已在别处更新。载入最新版本后再编辑。"))
                    } else {
                        revision = latest.revision
                    }
                }
            }
        }
    }

    @objc private func reloadProject() {
        guard let fresh = changedProject, let old = project else { return }
        guard let updated = fresh.projects.first(where: { $0.id == old.id }) else {
            saved(fresh, nil, old.name)
            return
        }
        project = updated
        revision = fresh.revision
        changedProject = nil
        name.stringValue = updated.name
        match.state = updated.matchClues ? .on : .off
        fields = nil
        add.title = L10n.text("添加文件夹…")
        resetLocations(updated)
        failure.isHidden = true
        renderLocations()
        updateControls()
    }
}
