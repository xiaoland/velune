import AppKit
import VeluneBindings

@MainActor struct ComposerExecutionLocation {
    let project: String?
    let device: String
    let environment: String
    let path: String?
    let unresolved: Bool
    let marks: [String]

    init(_ context: ComposerContext, window: ConversationWindowModel) {
        let store = context.store
        let recorded = !store.isUnsentConversation
        let runtime = recorded ? store.loadedConversationRuntimeID ?? context.nextTurnAgentID : context.nextTurnAgentID
        device = window.aggregated.devices.first { $0.store === store.device }?.name
            ?? (store.device.peerID == nil ? L10n.text("本机") : L10n.text("远程设备"))
        environment = store.device.composerEnvironmentName(for: runtime)
        let directory = store.loadedConversationWorkingDirectory
        let workingProject = window.composerProject(for: context)
        let recordedProject = recorded ? store.loadedConversationCreationProject?.name ?? store.loadedConversationSelectedProject?.name : nil
        project = workingProject?.selection.name ?? context.draftProject?.name ?? recordedProject
        let isCohub = store.device.runtimeInstances.first(where: { $0.id == runtime })?.typeId == .cohub
        let space = (store.loadedConversationCreationProject?.key).flatMap(CohubSpaceReference.spaceID(fromProjectKey:))
        path = directory ?? (isCohub ? space ?? project ?? context.defaultWorkspaceTitle : nil)
        let temporary = store.unsentConversation?.temporaryWorkingDirectory == true
        unresolved = !recorded && !temporary && context.draftProject != nil && directory == nil && context.selectedWorkingProject == nil
        var flags: [String] = []
        if isCohub { flags.append(L10n.text("云端")) }
        else if store.device.peerID != nil || store.device.location(ofAgent: runtime).host != nil { flags.append(L10n.text("远程")) }
        if temporary || store.unsentConversation?.explicitWorkingDirectory == true { flags.append(L10n.text("临时")) }
        if unresolved { flags.append(L10n.text("待解析")) }
        marks = flags
    }

    var title: String {
        if let project { return project }
        if let path, path != "/" { return URL(fileURLWithPath: path).lastPathComponent }
        return L10n.text("无项目")
    }

    var detail: String { [device, environment, path].compactMap { $0 }.joined(separator: L10n.text("，")) }
}

@MainActor final class ExecutionLocationPickerController: NSViewController {
    static let contentWidth: CGFloat = 430
    private enum Choice: Hashable {
        case project(ComposerProjectID), none
    }

    private let locationTitle = NSTextField(labelWithString: "")
    private let details = NSTextField.executionDetail()
    private let note = NSTextField.executionDetail()
    private let tabs = NSSegmentedControl(labels: [L10n.text("最近"), L10n.text("全部项目")], trackingMode: .selectOne, target: nil, action: nil)
    private let list = ExecutionPickerList(placeholder: L10n.text("搜索项目"), identifier: "composer-project")
    private let create = NSButton(title: L10n.text("新建项目…"), target: nil, action: nil)
    private let tools = NSButton(title: L10n.text("管理项目…"), target: nil, action: nil)
    private var input: (() -> ComposerContext?)?
    private weak var windowModel: ConversationWindowModel?
    private var recentSelections: [ComposerProjectID] = []
    var chooseProject: (() -> Void)?
    var createProject: (() -> Void)?
    var manageProjects: (() -> Void)?

    override func loadView() {
        locationTitle.font = AppearancePreferences.shared.values.uiFont(size: 13, weight: .semibold)
        locationTitle.lineBreakMode = .byTruncatingMiddle
        details.setAccessibilityIdentifier("composer-location-detail")
        tabs.selectedSegment = 1
        tabs.target = self
        tabs.action = #selector(changeScope)
        tools.target = self
        tools.action = #selector(openTools)
        create.target = self
        create.action = #selector(newProject)
        create.setAccessibilityIdentifier("composer-project-create")
        tools.setAccessibilityIdentifier("composer-location-tools")
        let stack = NSStackView.executionPopoverStack([locationTitle, details, tabs, list.search, list.scroll, note, ToolUI.row(create, tools)])
        stack.widthAnchor.constraint(equalToConstant: Self.contentWidth).isActive = true
        list.scroll.heightAnchor.constraint(equalToConstant: 250).isActive = true
        list.searchChanged = { [weak self] in
            self?.renderList(resetScroll: true)
        }
        list.choose = { [weak self] row in self?.select(row) }
        view = stack
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        if !list.search.isHidden { view.window?.makeFirstResponder(list.search) }
    }

    func update(input: @escaping () -> ComposerContext?, window: ConversationWindowModel, reset: Bool) {
        loadViewIfNeeded()
        self.input = input
        windowModel = window
        if reset {
            list.reset()
        }
        guard let context = input() else { return }
        let location = ComposerExecutionLocation(context, window: window)
        locationTitle.stringValue = location.title
        let directory = location.path.map { TargetPathDisplay.path($0) }
        details.stringValue = [location.device, location.environment, directory].compactMap { $0 }.joined(separator: L10n.text("，"))
        details.toolTip = location.detail
        details.setAccessibilityLabel(location.detail)
        create.isHidden = !context.canChangeProject
        [tabs, list.search, list.scroll, note].forEach { $0.isHidden = !context.canChangeProject }
        if context.canChangeProject {
            renderList()
        } else {
            list.replace([])
        }
    }

    private func renderList(resetScroll: Bool = false) {
        guard let context = input?(), let window = windowModel, context.canChangeProject else { return }
        let catalog = window.aggregated.composerProjectCatalog
        let all = catalog.ordered
        let query = list.query
        var projects = all
        if tabs.selectedSegment == 0 {
            var seen = Set<ComposerProjectID>()
            projects = (recentSelections + recentlyUsed(in: window)).compactMap { id in
                guard let project = catalog[id], seen.insert(project.id).inserted else { return nil }
                return project
            }
        }
        let noProject = ExecutionPickerList.Row(id: Choice.none, title: L10n.text("无项目"), checked: context.draftProject == nil)
        var rows = noProject.matches(query) ? [noProject] : []
        let selectedProject = context.draftProject?.id
        for project in projects {
            let checked = selectedProject == project.id || (selectedProject.map { project.aliases.contains($0) } ?? false)
            let row = ExecutionPickerList.Row(
                id: Choice.project(project.id), title: project.selection.name, detail: projectDetail(project, in: window, context: context),
                checked: checked
            )
            guard row.matches(query) else { continue }
            rows.append(row)
        }
        if rows.isEmpty { note.stringValue = L10n.text("没有匹配的项目。") }
        else if query.isEmpty && tabs.selectedSegment == 0 && projects.isEmpty { note.stringValue = L10n.text("暂无最近使用的项目。") }
        else { note.stringValue = "" }
        note.isHidden = note.stringValue.isEmpty
        list.replace(rows, resetScroll: resetScroll)
    }

    private func recentlyUsed(in window: ConversationWindowModel) -> [ComposerProjectID] {
        window.aggregated.devices.flatMap { device in
            device.store.conversations.compactMap { conversation -> (ComposerProjectID, Int64)? in
                let id = conversation.selectedProject?.id ?? (conversation.creationProject?.key ?? conversation.project)
                    .map { ComposerProjectID.device(peerID: device.peerID, key: $0) }
                guard let id, let time = conversation.updatedAtUnixMs else { return nil }
                return (id, time)
            }
        }.sorted { $0.1 > $1.1 }.map(\.0)
    }

    private func projectDetail(_ item: ComposerProject, in window: ConversationWindowModel, context: ComposerContext) -> String {
        let targets = window.composerProjectTargets(for: item, input: context)
        guard !targets.isEmpty else { return item.project?.primaryFolder ?? "" }
        return targets.map { target in
            [target.title(among: targets), target.folderName].compactMap { $0 }.joined(separator: L10n.text("，"))
        }.joined(separator: L10n.text("、"))
    }

    private func select(_ value: AnyHashable) {
        guard let context = input?(), let window = windowModel, context.canChangeProject,
              let choice = value.base as? Choice else { return }
        let project: ComposerProject?
        switch choice {
        case .none: project = nil
        case .project(let id):
            guard let item = window.aggregated.composerProjectCatalog[id] else { return }
            recentSelections.removeAll { $0 == item.id }
            recentSelections.insert(item.id, at: 0)
            project = item
        }
        chooseProject?()
        window.selectComposerProject(project, for: context)
    }

    @objc private func changeScope() {
        renderList(resetScroll: true)
    }

    @objc private func openTools() { manageProjects?() }
    @objc private func newProject() { createProject?() }

#if VELUNE_DEV_CHECKS
    var checkList: ExecutionPickerList { list }
#endif
}
