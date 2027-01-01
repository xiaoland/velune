import Combine
import UIKit

/// A project key is local to its browser. Keep the peer even when two
/// machines have the same project name and absolute path.
@MainActor
final class ComposerProjectPicker: UIViewController, UICollectionViewDelegate, UITextFieldDelegate {
    private let controller: WorkspaceController
    private let model: ConversationModel
    private let list = WorkspacePanelList()
    private let search = UISearchTextField()
    private var deviceRows: [WorkspacePanelList.Row] = []
    private var projectRows: [WorkspacePanelList.Row] = []
    private var choices: [String: (peer: String, project: WorkingDirectoryProject?)] = [:]
    private var observation: AnyCancellable?
    private var scheduled = false

    init(model: ConversationModel, controller: WorkspaceController) {
        self.model = model
        self.controller = controller
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    static func location(_ model: ConversationModel, in browser: ConversationBrowserModel?) -> (title: String, path: String?) {
        let destination = model.composer.destination
        if model.isNew, destination.temporary == true { return (L10n.text("新建临时工作目录"), nil) }
        if let key = destination.project {
            let project = browser?.project(key, for: model.runtimeID)
            let title = project?.name ?? destination.projectName ?? key
            return (title, model.composer.projectAvailable ? project?.directories.first ?? key : nil)
        }
        if let cwd = model.cwd {
            let name = browser?.workingDirectoryProjects[model.runtimeID]?.first { $0.directories.contains(cwd) }?.name
            return (name ?? URL(fileURLWithPath: cwd).lastPathComponent, cwd)
        }
        return (L10n.text("无项目"), nil)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = model.isNew ? L10n.text("选择项目") : L10n.text("执行位置")
        navigationItem.leftBarButtonItem = UIBarButtonItem(systemItem: model.isNew ? .cancel : .done,
                                                          primaryAction: UIAction { [weak self] _ in self?.cancel() })
        view.backgroundColor = .systemBackground
        search.placeholder = L10n.text("搜索项目、目录或设备")
        search.clearButtonMode = .whileEditing
        search.returnKeyType = .go
        search.delegate = self
        search.isHidden = !model.isNew
        search.addTarget(self, action: #selector(queryChanged), for: .editingChanged)
        list.delegate = self
        list.keyboardDismissMode = .onDrag
        for item in [search, list] {
            item.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(item)
        }
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            search.leadingAnchor.constraint(equalTo: area.leadingAnchor, constant: 16),
            search.trailingAnchor.constraint(equalTo: area.trailingAnchor, constant: -16),
            search.topAnchor.constraint(equalTo: area.topAnchor, constant: 8),
            search.heightAnchor.constraint(equalToConstant: 36),
            list.topAnchor.constraint(equalTo: model.isNew ? search.bottomAnchor : area.topAnchor, constant: 8),
            list.leadingAnchor.constraint(equalTo: area.leadingAnchor),
            list.trailingAnchor.constraint(equalTo: area.trailingAnchor),
            list.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor)
        ])
        observation = controller.objectWillChange.sink { [weak self] _ in
            guard let self, !scheduled else { return }
            scheduled = true
            DispatchQueue.main.async { [weak self] in
                self?.scheduled = false
                self?.refresh()
            }
        }
        refresh()
    }

    override var canBecomeFirstResponder: Bool { true }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if model.isNew, HardwareKeyboard.isConnected { search.becomeFirstResponder() }
        else { becomeFirstResponder() }
    }

    private func refresh() {
        let deviceName = controller.windowStore.directory.deviceName(model.peer)
        if !model.isNew {
            let location = Self.location(model, in: controller.browser(for: model))
            let environment = controller.browser(for: model)?.agentChoices(for: model)
                .first(where: { $0.id == model.runtimeID })?.environment
            let detail = [environment, location.path].compactMap { $0 }.joined(separator: L10n.text("，"))
            list.apply([.init(id: "location", title: deviceName, rows: [
                .init(id: "current", title: location.title, detail: detail.nonEmpty, symbol: "folder", enabled: false)
            ])])
            return
        }
        let selected = model.composer.destination.project
        let temporary = model.composer.destination.temporary == true
        let clear = selected != nil || model.cwd != nil || temporary
        let noneDetail = clear ? [deviceName, L10n.text("清除项目和工作目录")].joined(separator: L10n.text("，")) : deviceName
        let editable = !model.busy && !model.composer.discardingDraft
        projectRows = [.init(id: "none", title: L10n.text("无项目"), detail: noneDetail,
                             symbol: clear ? "folder.badge.minus" : "checkmark", enabled: editable && clear)]
        if let kind = model.composer.projects?.runtimeKind(model.runtimeID), kind != .cohub {
            projectRows.append(.init(id: "temporary", title: L10n.text("新建临时工作目录"), detail: deviceName,
                                     symbol: temporary ? "checkmark" : "folder.badge.plus", enabled: editable && !temporary))
        }
        deviceRows.removeAll(keepingCapacity: true)
        choices.removeAll(keepingCapacity: true)
        for browser in controller.newConversationDevices {
            let peer = browser.peer
            let device = controller.windowStore.directory.deviceName(peer)
            let connected = browser.isPreview || controller.windowStore.directory.isConnected(peer)
            let current = peer == model.peer
            if editable, !current, connected, !browser.enabledHarnesses.isEmpty {
                let id = "device:" + peer
                deviceRows.append(.init(id: id, title: device, detail: L10n.text("无项目"), symbol: "desktopcomputer"))
                choices[id] = (peer, nil)
            }
            let selectedKey = selected.flatMap { browser.project($0, for: model.runtimeID)?.project } ?? selected
            let location = current ? Self.location(model, in: browser) : nil
            for project in browser.selectableProjects {
                let key = project.project
                let checked: Bool
                if current, selected == nil, let cwd = model.cwd {
                    checked = browser.project(key, for: model.runtimeID)?.directories.contains(cwd) == true
                } else { checked = current && selectedKey == key }
                let locations = browser.enabledHarnesses.compactMap { browser.project(key, for: $0.id) }
                let paths = Set(locations.compactMap { $0.directories.first })
                let path = checked ? location?.path : nil
                let directories = path ?? (paths.isEmpty ? key : paths.sorted().joined(separator: L10n.text("、")))
                let alreadySelected = checked && selected != nil && model.composer.projectAvailable && !model.composer.targetWriteFailed
                let enabled = editable && connected && !alreadySelected && !locations.isEmpty
                let issue = connected ? (locations.isEmpty ? L10n.text("项目当前没有可用的执行目标。") : nil) : controller.windowStore.directory.status(peer)
                let detail = [device, directories, issue].compactMap { $0 }.joined(separator: L10n.text("，"))
                let id = peer + "/" + key
                if enabled { choices[id] = (peer, project) }
                projectRows.append(.init(id: id, title: project.name, detail: detail, symbol: checked ? "checkmark" : "folder", enabled: enabled))
            }
        }
        filterRows()
    }

    @objc private func queryChanged() {
        list.selectItem(at: nil, animated: false, scrollPosition: [])
        filterRows()
        list.setContentOffset(.zero, animated: false)
    }

    private func filterRows() {
        let query = (search.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        func matches(_ row: WorkspacePanelList.Row) -> Bool {
            query.isEmpty || row.title.localizedStandardContains(query) || row.detail?.localizedStandardContains(query) == true
        }
        let projects = projectRows.filter { $0.id != "none" && $0.id != "temporary" && matches($0) }
        let locations = projectRows.filter { ($0.id == "none" || $0.id == "temporary") && matches($0) }
        let devices = deviceRows.filter(matches)
        var sections: [WorkspacePanelList.Section] = []
        if !locations.isEmpty { sections.append(.init(id: "default", rows: locations)) }
        if !devices.isEmpty { sections.append(.init(id: "devices", title: L10n.text("切换执行设备"), rows: devices)) }
        if !projects.isEmpty { sections.append(.init(id: "projects", title: L10n.text("项目"), rows: projects)) }
        if sections.isEmpty {
            sections.append(.init(id: "empty", rows: [.init(id: "empty", title: L10n.text("没有匹配项"), enabled: false)]))
        }
        list.apply(sections)
    }

    override var keyCommands: [UIKeyCommand]? {
        pickerKeyCommands(search, next: #selector(nextRow), previous: #selector(previousRow),
                          cancel: #selector(cancel), closeTitle: L10n.text("关闭项目选择器"))
    }

    @objc private func nextRow() { list.movePickerSelection(1) }
    @objc private func previousRow() { list.movePickerSelection(-1) }
    @objc private func cancel() { dismiss(animated: true) }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        if textField.markedTextRange == nil, let path = list.pickerSelection {
            collectionView(list, didSelectItemAt: path)
        }
        return false
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        guard model.isNew, let id = list.item(at: indexPath) else { return false }
        return projectRows.contains { $0.id == id && $0.enabled } || choices[id] != nil
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        guard model.isNew, !model.busy, !model.composer.discardingDraft,
              let id = list.item(at: indexPath) else { return }
        if id == "none" {
            model.composer.chooseProject(nil)
        } else if id == "temporary" {
            model.composer.chooseProject(nil, temporary: true)
        } else if let choice = choices[id] {
            if choice.peer != model.peer {
                switchDevice(to: choice.peer, selecting: choice.project)
                return
            }
            controller.chooseProject(choice.project, for: model)
        }
        dismiss(animated: true)
    }

    private func switchDevice(to peer: String, selecting project: WorkingDirectoryProject?) {
        let move = { [weak self] in
            guard let self else { return }
            controller.moveNewConversation(model, to: peer, selecting: project)
            if controller.model?.peer == peer { dismiss(animated: true) }
        }
        guard model.composer.hasAttachments else { move(); return }
        let alert = UIAlertController(title: L10n.text("切换执行设备"),
                                      message: L10n.text("只复制正文。原设备会保留原稿和附件，正在上传的附件也留在原设备。"),
                                      preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: L10n.text("切换到 {value}", controller.windowStore.directory.deviceName(peer)), style: .default) { _ in move() })
        present(alert, animated: true)
    }
}
