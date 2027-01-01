import AppKit
import Combine
import VeluneBindings

@MainActor struct ProjectHost {
    let store: DeviceStore
    let name: String
    let hostID: String?

    var available: Bool {
        guard !store.isShuttingDown else { return false }
        guard let peer = store.peerID else { return true }
        return DeviceHub.shared?.controller(peer)?.phase == .connected
    }

    static func choices(local: DeviceStore, hub: DeviceHub?) -> [Self] {
        let localHost = ProjectHost(store: hub?.localStore ?? local, name: L10n.text("本机"), hostID: hub?.state?.deviceId)
        guard let hub else { return [localHost] }
        return [localHost] + (hub.state?.contacts ?? []).filter { $0.hostsSessions }.map {
            ProjectHost(store: hub.store(for: $0.peerId), name: $0.name, hostID: $0.peerId)
        }
    }
}

@MainActor struct ProjectEnvironment {
    let host: ProjectHost
    let id: String
    let name: String
    let kind: RuntimeEnvironmentKind
    var usesLocalPicker: Bool { kind == .local && host.store.peerID == nil }
    var usesSpaces: Bool { kind == .cohubRuntime }

    func input(_ value: String) -> ProjectLocationInput {
        usesSpaces ? .environmentSpace(environmentId: id, spaceId: value) : .environmentDirectory(environmentId: id, path: value)
    }

    static func choices(_ hosts: [ProjectHost]) -> [Self] {
        hosts.flatMap { host in
            host.store.executionEnvironments.map {
                ProjectEnvironment(host: host, id: $0.id, name: $0.localizedName, kind: $0.kind)
            }
        }
    }

    static func titles(_ choices: [Self]) -> [String] {
        choices.map { choice in
            if choice.kind == .local { return choice.host.name }
            let duplicated = choices.filter { $0.kind != .local && $0.name == choice.name }.count > 1
            return duplicated ? L10n.text("{0}（{1}）", choice.name, choice.host.name) : choice.name
        }
    }
}

@MainActor struct ProjectLocationSeed {
    let store: DeviceStore
    let environmentID: String?
    let agentID: AgentID?
    let value: String
    let name: String?

    init(store: DeviceStore, environmentID: String?, value: String, name: String? = nil, agentID: AgentID? = nil) {
        self.store = store
        self.environmentID = environmentID
        self.agentID = agentID
        self.value = value
        self.name = name
    }

    init?(unassigned conversation: Conversation, on store: DeviceStore) {
        guard conversation.project == nil, let folder = conversation.cwd, !folder.isEmpty else { return nil }
        if let resolved = Self(conversation, on: store) { self = resolved }
        else { self.init(store: store, environmentID: nil, value: folder, agentID: AgentID(conversation.runtimeID)) }
    }

    init?(_ conversation: Conversation, on store: DeviceStore) {
        guard let environment = store.executionCatalog?.environment(for: AgentID(conversation.runtimeID)) else { return nil }
        let value = environment.kind == .cohubRuntime
            ? conversation.creationProject.flatMap { CohubSpaceReference.spaceID(fromProjectKey: $0.key) }
            : conversation.cwd
        guard let value, !value.isEmpty else { return nil }
        self.init(store: store, environmentID: environment.id, value: value,
                  name: environment.kind == .cohubRuntime ? conversation.creationProject?.name : nil)
    }
}

@MainActor final class ProjectLocationFields: NSStackView, NSTextFieldDelegate, NSComboBoxDelegate, NSComboBoxDataSource {
    let environments = NSPopUpButton(frame: .zero, pullsDown: false)
    let path = NSComboBox()
    let choose = NSButton()
    var changed: (() -> Void)?
    private var choices: [ProjectEnvironment] = []
    private var folderChoices: [String] = []
    private var browser: ProjectFolderBrowser?
    private var watches: [AnyCancellable] = []
    private let hosts: [ProjectHost]
    private let seed: ProjectLocationSeed?
    private weak var preferred: DeviceStore?
    var selected: ProjectEnvironment? { choices.indices.contains(environments.indexOfSelectedItem) ? choices[environments.indexOfSelectedItem] : nil }
    var value: String {
        selected?.usesSpaces == true ? path.stringValue.trimmingCharacters(in: .whitespacesAndNewlines) : path.stringValue
    }
    var valid: Bool { browser == nil && selected?.host.available == true && !value.isEmpty }

    init(hosts: [ProjectHost], seed: ProjectLocationSeed? = nil, preferred: DeviceStore? = nil) {
        self.hosts = hosts
        self.seed = seed
        self.preferred = preferred
        super.init(frame: .zero)
        orientation = .vertical
        alignment = .leading
        spacing = 7
        environments.target = self
        environments.action = #selector(environmentChanged)
        environments.setAccessibilityLabel(L10n.text("运行环境"))
        path.stringValue = seed?.value ?? ""
        path.delegate = self
        path.usesDataSource = true
        path.dataSource = self
        path.completes = true
        path.numberOfVisibleItems = 8
        path.target = self
        path.action = #selector(pathChosen)
        choose.target = self
        choose.action = #selector(chooseFolder)
        choose.title = L10n.text("选择文件夹…")
        let pathRow = ToolUI.row(path, choose)
        // The default gravity distribution leaves the field at its placeholder width.
        pathRow.distribution = .fill
        path.setContentHuggingPriority(.init(1), for: .horizontal)
        path.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        path.lineBreakMode = .byTruncatingMiddle
        addArrangedSubview(environments)
        addArrangedSubview(pathRow)
        pathRow.widthAnchor.constraint(equalTo: widthAnchor).isActive = true
        refreshEnvironments()
        watches = hosts.map { host in
            host.store.$executionCatalog.dropFirst().sink { [weak self] _ in
                DispatchQueue.main.async { self?.refreshEnvironments() }
            }
        }
        if let hub = DeviceHub.shared {
            watches.append(hub.$state.dropFirst().sink { [weak self] _ in
                DispatchQueue.main.async { self?.refreshEnvironments() }
            })
        }
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private func refreshEnvironments() {
        let prior = selected
        choices = ProjectEnvironment.choices(hosts)
        environments.removeAllItems()
        environments.menu?.autoenablesItems = false
        for (choice, title) in zip(choices, ProjectEnvironment.titles(choices)) {
            environments.addItem(withTitle: "")
            environments.lastItem?.title = title
            environments.lastItem?.isEnabled = choice.host.available
        }
        let preferredHost = prior?.host.store ?? seed?.store ?? preferred
        let boundID = seed?.agentID.flatMap { seed?.store.executionCatalog?.environment(for: $0) }
            .flatMap { $0.kind == .cohubRuntime ? nil : $0.id }
        let preferredID = prior?.id ?? seed?.environmentID ?? boundID
        let matching = choices.firstIndex { $0.host.store === preferredHost && $0.id == preferredID }
        // Keep a seeded path tied to its source environment as catalogs load.
        let index = if seed == nil {
            matching ?? choices.firstIndex { $0.host.store === preferredHost && $0.host.available }
                ?? choices.firstIndex { $0.host.available }
        } else { matching }
        environments.selectItem(at: index ?? -1)
        update()
        changed?()
    }

    func controlTextDidChange(_ notification: Notification) { changed?() }
    @objc private func pathChosen() { changed?() }

    func numberOfItems(in comboBox: NSComboBox) -> Int { folderChoices.count }

    func comboBox(_ comboBox: NSComboBox, objectValueForItemAt index: Int) -> Any? {
        folderChoices.indices.contains(index) ? folderChoices[index] : nil
    }

    private func refreshFolderChoices() {
        guard let environment = selected else {
            folderChoices = []
            path.reloadData()
            return
        }
        let store = environment.host.store
        var seen = Set<String>()
        folderChoices = store.conversations.compactMap { conversation in
            guard store.executionCatalog?.environment(for: AgentID(conversation.runtimeID))?.id == environment.id else { return nil }
            let value = environment.usesSpaces
                ? conversation.creationProject.flatMap { CohubSpaceReference.spaceID(fromProjectKey: $0.key) }
                : conversation.cwd
            guard let value, !value.isEmpty, seen.insert(value).inserted else { return nil }
            return value
        }
        path.reloadData()
    }

    @objc private func environmentChanged() {
        closeBrowser()
        path.stringValue = ""
        update()
        changed?()
    }

    private func update() {
        let prompt = selected?.usesSpaces == true ? L10n.text("Space ID") : L10n.text("文件夹路径")
        path.placeholderString = prompt
        path.setAccessibilityLabel(prompt)
        path.isEditable = selected?.usesSpaces == true
        path.isEnabled = selected?.host.available == true
        choose.isHidden = selected?.usesSpaces != false
        choose.title = browser == nil ? L10n.text("选择文件夹…") : L10n.text("取消")
        if selected?.host.available != true { closeBrowser() }
        refreshFolderChoices()
    }

    private func closeBrowser() {
        browser?.removeFromSuperview()
        browser = nil
        choose.title = L10n.text("选择文件夹…")
    }

    @objc private func chooseFolder() {
        guard let environment = selected, environment.host.available else { return }
        if browser != nil {
            closeBrowser()
            changed?()
            return
        }
        guard environment.usesLocalPicker else {
            let picker = ProjectFolderBrowser(environment: environment) { [weak self] folder in
                guard let self else { return }
                self.path.stringValue = folder
                self.closeBrowser()
                self.changed?()
            }
            browser = picker
            addArrangedSubview(picker)
            picker.widthAnchor.constraint(equalTo: widthAnchor).isActive = true
            choose.title = L10n.text("取消")
            picker.open(value.isEmpty ? folderChoices.first : value)
            changed?()
            return
        }
        guard let window else { return }
        let panel = NSOpenPanel()
        panel.title = L10n.text("选择文件夹")
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        if !value.isEmpty { panel.directoryURL = URL(fileURLWithPath: value, isDirectory: true) }
        panel.beginSheetModal(for: window) { [weak self] response in
            guard response == .OK, let url = panel.url, let self else { return }
            self.path.stringValue = url.standardizedFileURL.path
            self.changed?()
        }
    }
}
