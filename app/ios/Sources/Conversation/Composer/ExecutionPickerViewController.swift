import Combine
import UIKit

@MainActor
final class ExecutionPickerViewController: UIViewController, UICollectionViewDelegate, UITextFieldDelegate {
    private let model: ConversationModel
    private let workspace: WorkspaceController
    private let showQuota: () -> Void
    private let agent = UIButton(type: .system)
    private let permission = UIButton(type: .system)
    private let more = UIButton(type: .system)
    private let effort = UIButton(type: .system)
    private let location = UIButton(type: .system)
    private let locationDetail = UILabel()
    private lazy var locationRow = UIStackView(arrangedSubviews: [location, locationDetail])
    private var locations: [ComposerExecutionLocation] = []
    private var pendingModel: ExecutionModelWait<ComposerModelCatalog.Target, ModelSelection?>?
    private var reloadingModels = false
    private var modelsReloaded = false
    private let search = UISearchTextField()
    private let list = WorkspacePanelList()
    private let note = UILabel()
    private var models: [String: PaletteItem] = [:]
    private var observation: AnyCancellable?
    private var scheduled = false
    #if DEBUG
    private(set) var acceptanceCompletionCount = 0
    #endif

    init(model: ConversationModel, workspace: WorkspaceController, showQuota: @escaping () -> Void) {
        self.model = model
        self.workspace = workspace
        self.showQuota = showQuota
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .popover
        preferredContentSize = CGSize(width: 470, height: 380)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        view.accessibilityIdentifier = "executionPicker"
        configureMenu(agent, label: L10n.text("选择代理"), mode: .runtime)
        configureMenu(permission, label: L10n.text("权限模式"), mode: .permission)
        configureMenu(more, label: L10n.text("更多执行选项"), mode: nil)
        more.configuration?.image = UIImage(systemName: "ellipsis")
        more.toolTip = L10n.text("更多执行选项")
        configureMenu(effort, label: L10n.text("推理强度"), mode: .effort)
        agent.accessibilityIdentifier = "executionAgent"
        effort.accessibilityIdentifier = "executionEffort"
        permission.accessibilityIdentifier = "executionPermission"
        more.accessibilityIdentifier = "executionMore"
        location.configuration = .plain()
        location.accessibilityLabel = L10n.text("执行位置")
        location.addAction(UIAction { [weak self] _ in self?.openLocation() }, for: .touchUpInside)
        locationDetail.font = .preferredFont(forTextStyle: .footnote)
        locationDetail.adjustsFontForContentSizeCategory = true
        locationDetail.textColor = .secondaryLabel
        locationDetail.lineBreakMode = .byTruncatingMiddle
        locationDetail.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        more.setContentCompressionResistancePriority(.required, for: .horizontal)
        agent.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        search.placeholder = L10n.text("搜索模型")
        search.accessibilityIdentifier = "executionModelSearch"
        search.clearButtonMode = .whileEditing
        search.autocorrectionType = .no
        search.autocapitalizationType = .none
        search.returnKeyType = .go
        search.delegate = self
        search.addTarget(self, action: #selector(queryChanged), for: .editingChanged)

        list.delegate = self
        list.accessibilityIdentifier = "executionModelList"
        note.font = .preferredFont(forTextStyle: .footnote)
        note.adjustsFontForContentSizeCategory = true
        note.textColor = .secondaryLabel
        note.numberOfLines = 0
        note.setContentHuggingPriority(.required, for: .vertical)

        locationRow.alignment = .center
        locationRow.spacing = 8
        locationRow.accessibilityIdentifier = "executionLocationRow"
        let footer = UIStackView(arrangedSubviews: [agent, effort, UIView(), permission, more])
        footer.accessibilityIdentifier = "executionPickerFooter"
        footer.spacing = 8
        footer.alignment = .center
        let stack = UIStackView(arrangedSubviews: [search, list, note, locationRow, footer])
        stack.axis = .vertical
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: area.topAnchor, constant: 10),
            stack.leadingAnchor.constraint(equalTo: area.leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: area.trailingAnchor, constant: -12),
            stack.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor, constant: -8),
            search.heightAnchor.constraint(greaterThanOrEqualToConstant: 36)
        ])
        observation = model.objectWillChange.merge(with: workspace.objectWillChange)
            .sink { [weak self] _ in self?.scheduleRefresh() }
        refresh()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if HardwareKeyboard.isConnected { search.becomeFirstResponder() }
        if let checked = models.values.first(where: \.checked), checked.id != "default:model" {
            list.layoutIfNeeded()
            list.scrollToEnd(checked.id)
        }
    }

    private func configureMenu(_ button: UIButton, label: String, mode: PaletteMode?) {
        var style = UIButton.Configuration.plain()
        style.titleLineBreakMode = .byTruncatingTail
        button.configuration = style
        button.accessibilityLabel = label
        button.isPointerInteractionEnabled = true
        button.showsMenuAsPrimaryAction = true
        button.menu = UIMenu(children: [
            UIDeferredMenuElement.uncached { [weak self] complete in
                complete(self?.menuActions(mode) ?? [])
            }
        ])
    }

    private func items(for mode: PaletteMode?) -> [PaletteItem] {
        if let mode { return ExecutionMenu.choices(mode, model: model, workspace: workspace) }
        return ExecutionMenu.moreChoices(model: model, workspace: workspace)
    }

    private func menuActions(_ mode: PaletteMode?) -> [UIAction] {
        let target = model.composer.catalogTarget
        let selected = model.composer.selection
        var rows: [UIAction] = []
        if mode == nil {
            if model.composer.canReadQuota && workspace.windowStore.directory.isConnected(model.peer) {
                rows.append(UIAction(title: WorkspaceCommand.composerQuota.title) { [weak self] _ in
                    guard let self, workspace.model === model, model.composer.canReadQuota else { return }
                    dismiss(animated: true, completion: showQuota)
                })
            }
            let hasProjectPicker = !model.isNew || model.composer.destination.project == nil
            if locationRow.isHidden && (hasProjectPicker || !locations.isEmpty) {
                rows.append(UIAction(title: L10n.text("执行位置")) { [weak self] _ in self?.openLocation() })
            }
        }
        rows += items(for: mode).map { item in
            UIAction(title: item.title, subtitle: mode == .effort ? nil : item.detail,
                     attributes: item.enabled ? [] : .disabled, state: item.checked ? .on : .off) { [weak self] _ in
                self?.applyMenuChoice(item.id, mode: mode, target: target, selection: selected)
            }
        }
        return rows
    }

    private func applyMenuChoice(_ id: String, mode: PaletteMode?, target: ComposerModelCatalog.Target,
                                 selection: ModelSelection?) {
        guard workspace.model === model, model.composer.catalogTarget == target,
              mode != .effort || (model.composer.effortReady && model.composer.selection == selection),
              let choice = items(for: mode).first(where: { $0.id == id && $0.enabled }) else { return }
        if mode == nil && id == "reload" {
            reloadModels()
        } else {
            choice.action()
        }
        if mode == .effort { finishSelection() }
    }

    private func reloadModels() {
        guard !reloadingModels else { return }
        reloadingModels = true
        modelsReloaded = false
        refresh()
        let target = model.composer.catalogTarget
        Task { [weak self] in
            guard let self else { return }
            let started = ContinuousClock.now
            await model.composer.loadModels()
            let remaining = Duration.milliseconds(600) - started.duration(to: .now)
            if remaining > .zero { try? await Task.sleep(for: remaining) }
            guard !Task.isCancelled else { return }
            reloadingModels = false
            if model.composer.catalogTarget == target, model.composer.catalog.catalogFailure == nil {
                modelsReloaded = true
                Task { [weak self] in
                    try? await Task.sleep(for: .milliseconds(1200))
                    guard let self, modelsReloaded else { return }
                    modelsReloaded = false
                    refresh()
                }
            }
            refresh()
        }
    }

    private func openLocation() {
        guard workspace.model === model, presentedViewController == nil else { return }
        let picker: UIViewController
        if model.isNew, let project = model.composer.destination.project {
            guard !locations.isEmpty else { return }
            picker = ExecutionLocationPicker(locations: locations) { [weak self] location in
                guard let self, workspace.model === model, model.composer.destination.project == project else { return }
                workspace.chooseExecutionLocation(location, project: project, for: model)
            }
        } else {
            picker = projectPicker()
        }
        let navigation = UINavigationController(rootViewController: picker)
        navigation.modalPresentationStyle = .formSheet
        navigation.preferredContentSize = CGSize(width: 440, height: model.isNew ? 460 : 200)
        present(navigation, animated: true)
    }

    private func projectPicker() -> UIViewController {
        ComposerProjectPicker(model: model, controller: workspace)
    }

    private func updateButton(_ button: UIButton, title: String, enabled: Bool, symbol: String, tint: UIColor? = nil) {
        if var style = button.configuration, style.title != title || style.baseForegroundColor != tint {
            style.title = title
            style.image = UIImage(systemName: symbol)
            style.imagePadding = 5
            style.baseForegroundColor = tint
            button.configuration = style
            button.accessibilityValue = title == button.accessibilityLabel ? nil : title
        }
        button.isEnabled = enabled
    }

    private func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.refresh()
        }
    }

    private func refresh() {
        guard workspace.model === model else {
            if viewIfLoaded?.window != nil { dismiss(animated: true) }
            return
        }
        let composer = model.composer
        let mode = composer.nextTurn?.permissionMode ?? composer.permissionOptions.first { $0.id == composer.shownPermission }
        let fullAccess = mode?.id == "full-access" || mode?.id == "bypassPermissions"
        updateButton(agent, title: workspace.browser(for: model)?.runtimeName(model.runtimeID).nonEmpty ?? L10n.text("选择代理"),
                     enabled: items(for: .runtime).contains(where: \.enabled), symbol: "chevron.up.chevron.down")
        updateButton(permission, title: mode.map { L10n.text($0.label) } ?? L10n.text("代理默认权限"),
                     enabled: items(for: .permission).contains(where: \.enabled),
                     symbol: fullAccess ? "exclamationmark.shield.fill" : "shield",
                     tint: fullAccess ? .systemOrange : nil)
        permission.isHidden = mode == nil && composer.permissionOptions.isEmpty && composer.nextTurn?.chosenPermissionUnavailable != true
        let awaitingEffort = updatePendingModel()
        let effortTitle = awaitingEffort ? L10n.text("正在读取推理强度…") : composer.effectiveEffort ?? L10n.text("推理强度")
        updateButton(effort, title: effortTitle, enabled: !awaitingEffort && composer.effortReady &&
                     items(for: .effort).contains(where: \.enabled), symbol: "chevron.up.chevron.down")
        let browser = workspace.browser(for: model)
        let place = ComposerProjectPicker.location(model, in: browser)
        let device = workspace.windowStore.directory.deviceName(model.peer)
        location.configuration?.title = composer.projectAvailable ? device : L10n.text("选择执行位置")
        let environment = browser?.agentChoices(for: model).first(where: { $0.id == model.runtimeID })?.environment
        locationDetail.text = composer.projectAvailable ? [environment, place.title, place.path].compactMap { $0 }.joined(separator: L10n.text("，")) : nil
        location.accessibilityValue = [device, locationDetail.text].compactMap { $0 }.joined(separator: L10n.text("，"))
        let project = composer.destination.project
        locations = model.isNew ? project.map { workspace.executionLocations(for: $0, model: model) } ?? [] : []
        location.isEnabled = locations.contains { $0.enabled }
        locationRow.isHidden = !model.isNew || project == nil || (composer.projectAvailable && locations.count <= 1)
        more.isHidden = menuActions(nil).isEmpty
        updateModels()
    }

    @objc private func queryChanged() {
        list.selectItem(at: nil, animated: false, scrollPosition: [])
        updateModels()
        list.setContentOffset(.zero, animated: false)
    }

    private func updateModels() {
        let query = (search.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let choices = ExecutionMenu.modelChoices(model)
        let groups: [(String, String?, [PaletteItem])] = [
            ("unavailable", nil, choices.unavailable.map { [$0] } ?? []),
            ("default", nil, [choices.inherited]),
            ("native", L10n.text("代理原生"), choices.native),
            ("managed", L10n.text("Velune 管理"), choices.managed)
        ]
        models.removeAll(keepingCapacity: true)
        let sections = groups.compactMap { group -> WorkspacePanelList.Section? in
            let (id, title, items) = group
            let matching = items.filter { item in
                query.isEmpty || ([item.title, item.detail ?? ""] + item.aliases).contains { $0.localizedStandardContains(query) }
            }
            guard !matching.isEmpty else { return nil }
            let rows = matching.map { item in
                models[item.id] = item
                return WorkspacePanelList.Row(id: item.id, title: item.title, detail: item.detail,
                                              symbol: item.checked ? "checkmark" : nil,
                                              tint: .tintColor, enabled: item.enabled)
            }
            return .init(id: id, title: title, rows: rows)
        }
        list.apply(sections)
        let composer = model.composer
        let lock = ExecutionMenu.readOnlyReason(model)
        let catalog: String?
        if reloadingModels {
            catalog = L10n.text("正在重新读取模型…")
        } else if modelsReloaded {
            catalog = L10n.text("模型已重新读取")
        } else if composer.catalog.loading {
            catalog = L10n.text("正在读取代理的模型…")
        } else if let failure = composer.catalog.catalogFailure {
            catalog = L10n.text("无法读取代理的模型：{value}", failure)
        } else if composer.modelUnavailable {
            let detail = composer.nextTurn?.unavailableModelMessage ?? L10n.text("所选模型不可用，请重新选择。")
            catalog = detail
        } else if sections.isEmpty {
            catalog = L10n.text("没有匹配的模型。")
        } else {
            catalog = nil
        }
        let text = [lock, catalog, composer.catalog.staleNote].compactMap { $0 }.joined(separator: "\n")
        if note.text != text { note.text = text }
        note.isHidden = text.isEmpty
    }

    override var keyCommands: [UIKeyCommand]? {
        pickerKeyCommands(search, next: #selector(nextRow), previous: #selector(previousRow),
                          cancel: #selector(cancel), closeTitle: L10n.text("关闭执行设置"))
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
        guard let id = list.item(at: indexPath) else { return false }
        return models[id]?.enabled == true
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        let composer = model.composer
        guard workspace.model === model, ExecutionMenu.readOnlyReason(model) == nil, composer.projectAvailable,
              let id = list.item(at: indexPath), let choice = models[id], choice.enabled else { return }
        let previous = composer.modelSelectionRevision
        choice.action()
        if composer.modelSelectionRevision != previous {
            pendingModel = .init(target: composer.catalogTarget, selection: composer.selection,
                                 revision: composer.modelSelectionRevision)
        }
        refresh()
    }

    private func updatePendingModel() -> Bool {
        guard let pendingModel else { return false }
        let composer = model.composer
        let result = pendingModel.resolve(target: composer.catalogTarget, selection: composer.selection,
                                          revision: composer.modelSelectionRevision,
                                          failed: composer.catalog.catalogFailure != nil || composer.targetWriteFailed
                                              || composer.modelUnavailable,
                                          effortsKnown: !composer.catalog.loading && composer.effortReady,
                                          hasEfforts: !composer.effortOptions.isEmpty)
        if result == .waiting { return true }
        self.pendingModel = nil
        if result == .close { finishSelection() }
        return false
    }

    private func finishSelection() {
        #if DEBUG
        acceptanceCompletionCount += 1
        #endif
        dismiss(animated: true)
    }
}

#if DEBUG
extension ExecutionPickerViewController {
    func acceptanceRefresh() { refresh() }

    func acceptanceSelectEffort(_ value: String) {
        applyMenuChoice("effort:" + value, mode: .effort, target: model.composer.catalogTarget,
                        selection: model.composer.selection)
    }
}
#endif

@MainActor
func pickerKeyCommands(_ search: UISearchTextField, next: Selector, previous: Selector,
                       cancel: Selector, closeTitle: String) -> [UIKeyCommand] {
    guard search.markedTextRange == nil else { return [] }
    return [
        (UIKeyCommand.inputDownArrow, next, L10n.text("下一项")),
        (UIKeyCommand.inputUpArrow, previous, L10n.text("上一项")),
        (UIKeyCommand.inputEscape, cancel, closeTitle)
    ].map { input, action, title in
        let key = UIKeyCommand(title: title, action: action, input: input, modifierFlags: [])
        key.wantsPriorityOverSystemBehavior = true
        return key
    }
}

extension WorkspacePanelList {
    private var selectablePickerPaths: [IndexPath] {
        (0..<numberOfSections).flatMap { section in
            (0..<numberOfItems(inSection: section)).map { IndexPath(item: $0, section: section) }
        }.filter { delegate?.collectionView?(self, shouldSelectItemAt: $0) == true }
    }

    var pickerSelection: IndexPath? {
        let available = selectablePickerPaths
        return available.first { indexPathsForSelectedItems?.contains($0) == true } ?? available.first
    }

    func movePickerSelection(_ offset: Int) {
        let available = selectablePickerPaths
        let current = indexPathsForSelectedItems?.first.flatMap { available.firstIndex(of: $0) }
        let next = (current ?? (offset > 0 ? -1 : available.count)) + offset
        guard available.indices.contains(next) else { return }
        selectItem(at: available[next], animated: false, scrollPosition: .centeredVertically)
    }
}
