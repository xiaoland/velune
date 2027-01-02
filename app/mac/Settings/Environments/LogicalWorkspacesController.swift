import AppKit
import VeluneBindings

@MainActor
final class LogicalWorkspacesController: EnvironmentSheetController {
    private let store: DeviceStore
    private let initialRuntimeID: String
    private var catalog: WorkspaceCatalog
    private var selectedID: String?
    private var pending = false
    private var openProjections = Set<String>()
    private var error: String?

    init(store: DeviceStore, catalog: WorkspaceCatalog, initialRuntimeID: String) {
        self.store = store
        self.catalog = catalog
        self.initialRuntimeID = initialRuntimeID
        selectedID = Self.sorted(catalog.workspaces).first?.id
        super.init(size: NSSize(width: 760, height: 625))
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        rebuild()
    }

    var selected: LogicalWorkspace? { catalog.workspaces.first { $0.id == selectedID } }

    private static func sorted(_ workspaces: [LogicalWorkspace]) -> [LogicalWorkspace] {
        workspaces.sorted {
            let order = $0.name.localizedStandardCompare($1.name)
            return order == .orderedSame ? $0.id < $1.id : order == .orderedAscending
        }
    }

    private let reloadFeedback = ReloadFeedback()

    private func rebuild() {
        let form = SettingsFormView(grouped: true)
        let workspaces = Self.sorted(catalog.workspaces)
        let refresh = environmentButton(L10n.text("刷新"), enabled: !pending) { [weak self] in self?.reload() }
        refresh.observeFeedback(reloadFeedback)
        let actions = environmentActions([
            environmentButton(L10n.text("新建工作区…"), id: "logical-workspace-create", enabled: !pending) { [weak self] in self?.openEditor(nil) },
            environmentButton(L10n.text("编辑…"), enabled: !pending && selected != nil) { [weak self] in
                if let self, let selected { openEditor(selected) }
            },
            environmentButton(L10n.text("删除…"), enabled: !pending && selected != nil) { [weak self] in
                if let self, let selected { confirmDelete(selected) }
            },
            refresh,
        ])
        form.add(actions)
        if !workspaces.isEmpty {
            form.choice(L10n.text("工作区"), workspaces.map(\.name), selected: workspaces.firstIndex { $0.id == selectedID } ?? 0) {
                [weak self] in self?.selectedID = workspaces[$0].id; self?.rebuild()
            }.isEnabled = !pending
        }
        if let error { form.warning(error) }
        if let selected {
            addDetail(selected, to: form)
        } else {
            form.note(L10n.text("新建跨环境工作区后，可关联现有环境目录或新建投影。"))
        }
        render(title: L10n.text("跨环境工作区"), form: form,
               leading: pending ? SettingsControls.label(L10n.text("正在更新工作区…"), secondary: true) : nil,
               footer: [cancel(L10n.text("完成"), enabled: !pending)])
    }

    private func addDetail(_ workspace: LogicalWorkspace, to form: SettingsFormView) {
        if let branch = workspace.defaultBranch { form.value(L10n.text("默认分支"), branch) }
        if let repository = workspace.repositoryUrl { form.value(L10n.text("仓库地址"), repository) }
        if let description = workspace.description { form.value(L10n.text("说明"), description) }
        let attach = environmentButton(L10n.text("添加到运行环境…"), id: "logical-workspace-attach", enabled: !pending) { [weak self] in
            self?.openAttachment(workspace)
        }
        form.section(L10n.text("环境投影"), trailing: attach)
        if workspace.projections.isEmpty { form.note(L10n.text("暂无环境投影")) }
        for projection in workspace.projections {
            form.section(projection.localizedRuntimeName)
            if !projection.runtimeAvailable { form.warning(L10n.text("待重连。请确认当前运行环境中的工作区。")) }
            let details = SettingsFormView()
            details.value(L10n.text("实例形态"), projection.instanceLifecycle.workspaceTitle)
            if projection.storageCapability == .ephemeralDisk {
                form.value(L10n.text("文件存储"), projection.storageCapability.storageSummary)
            } else {
                details.value(L10n.text("文件存储"), projection.storageCapability.storageSummary)
            }
            details.value(L10n.text("交换方式"), projection.exchangeMode.workspaceTitle)
            let id = projection.projectionId
            let section = form.disclosure(L10n.text("运行设置"), content: details,
                                          expanded: openProjections.contains(id), summary: projection.exchangeMode.workspaceTitle)
            section.identify("projection-settings-\(id)")
            section.onChange = { [weak self] expanded in
                if expanded { self?.openProjections.insert(id) }
                else { self?.openProjections.remove(id) }
            }
            if let branch = projection.branch { form.value(L10n.text("分支覆盖"), branch) }
            if projection.readOnly { form.value(L10n.text("访问标记"), L10n.text("只读")) }
            for root in projection.roots { form.value(L10n.text("根目录"), root.runtimePath) }
            let reason = !projection.runtimeAvailable ? L10n.text("工作区投影待重连。") : projection.roots.isEmpty ? L10n.text("此投影没有工作目录。") : nil
            let command = environmentButton(L10n.text("运行命令…"), id: "logical-workspace-command-\(projection.projectionId)",
                                            enabled: !pending && reason == nil) { [weak self] in
                guard let self else { return }
                let target = RuntimeCommandTarget(runtimeID: projection.runtimeId, name: projection.localizedRuntimeName,
                                                  lifecycle: projection.instanceLifecycle)
                openChild(RuntimeCommandController(store: store, target: target, workspaces: catalog.workspaces, projection: projection))
            }
            command.toolTip = reason
            command.setAccessibilityHelp(reason)
            let detach = environmentButton(L10n.text("解除投影"), id: "logical-workspace-detach-\(projection.projectionId)", enabled: !pending) {
                [weak self] in
                guard let self else { return }
                let controller = WorkspaceProjectionDetachController(store: store, workspace: workspace, projection: projection,
                                                                      referencedElsewhere: hasOtherBinding(projection)) {
                    [weak self] in self?.save($0)
                }
                openChild(controller)
            }
            var actions = [command, detach]
            if !projection.runtimeAvailable && catalog.runtimeDescriptors.contains(where: { $0.runtimeId == projection.runtimeId }) {
                actions.insert(environmentButton(L10n.text("重新连接…"), id: "logical-workspace-reconnect-\(projection.projectionId)", enabled: !pending) { [weak self] in
                    self?.openAttachment(workspace, reconnecting: projection)
                }, at: 0)
            }
            form.add(environmentActions(actions))
        }
    }

    private func openAttachment(_ workspace: LogicalWorkspace, reconnecting: WorkspaceProjection? = nil) {
        let controller = WorkspaceProjectionAttachmentController(store: store, workspace: workspace, descriptors: catalog.runtimeDescriptors,
                                                                 initialRuntimeID: reconnecting?.runtimeId ?? initialRuntimeID,
                                                                 reconnecting: reconnecting) { [weak self] in self?.save($0) }
        openChild(controller)
    }

    private func openEditor(_ workspace: LogicalWorkspace?) {
        let editor = LogicalWorkspaceEditorController(store: store, workspace: workspace) { [weak self] in self?.save($0) }
        openChild(editor)
    }

    private func openChild(_ controller: EnvironmentSheetController) {
        controller.onDismiss = { [weak self] in self?.returnToForm() }
        showChild(controller)
    }

    private func hasOtherBinding(_ projection: WorkspaceProjection) -> Bool {
        catalog.workspaces.contains { workspace in
            workspace.projections.contains {
                $0.runtimeAvailable && $0.projectionId != projection.projectionId && $0.runtimeId == projection.runtimeId
                    && $0.runtimeWorkspaceId == projection.runtimeWorkspaceId
            }
        }
    }

    private func save(_ workspace: LogicalWorkspace) {
        if let index = catalog.workspaces.firstIndex(where: { $0.id == workspace.id }) {
            catalog.workspaces[index] = workspace
        } else {
            catalog.workspaces.append(workspace)
        }
        selectedID = workspace.id
        error = nil
        rebuild()
    }

    private func confirmDelete(_ workspace: LogicalWorkspace) {
        ToolUI.confirm(in: view.window, title: L10n.text("删除逻辑工作区？"),
                       detail: L10n.text("将从目录移除「{value}」和它的投影关联，磁盘文件会保留。", workspace.name),
                       action: L10n.text("删除"), destructive: true) { [weak self] in
            guard let self else { return }
            update(source: "deleteWorkspace") {
                try await self.store.deleteWorkspace(workspaceID: workspace.id)
                self.catalog.workspaces.removeAll { $0.id == workspace.id }
                self.selectedID = Self.sorted(self.catalog.workspaces).first?.id
            }
        }
    }

    private func reload() {
        guard !pending, reloadFeedback.phase != .reading else { return }
        reloadFeedback.begin()
        update(source: "listWorkspaces", feedback: reloadFeedback) { [self] in
            catalog = try await store.listWorkspaces()
            if selected == nil { selectedID = Self.sorted(catalog.workspaces).first?.id }
        }
    }

    private func update(source: String, feedback: ReloadFeedback? = nil, _ operation: @escaping () async throws -> Void) {
        guard !pending else { return }
        pending = true
        error = nil
        rebuild()
        Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                try await operation()
                feedback?.finish(succeeded: true)
            } catch {
                self.error = store.recordProblem(error, source: source, work: problemWork)?.localizedDetail ?? L10n.diagnostic(error.localizedDescription)
                feedback?.finish(succeeded: false)
            }
            pending = false
            rebuild()
        }
    }
}
