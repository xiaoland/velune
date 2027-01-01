import AppKit
import VeluneBindings

struct EnvironmentWorkspaceStatus {
    var refreshedID: String?
    var error: String?
    var retry: (() -> Void)?
}

extension EnvironmentSettingsController {
    func addWorkspaces(_ runtime: AgentRuntimeSummary, spec: RuntimeEnvironmentSpec?, to form: SettingsFormView) {
        let state = store.runtimeWorkspaces.catalogs[runtime.id]
        let changing = store.runtimeWorkspaces.mutatingRuntimeIDs.contains(runtime.id)
        let disabled = !runtime.enabled
        let modes = state?.settingsProvisionModes(for: spec) ?? []
        let add = SettingsPopUpButton(frame: .zero, pullsDown: true)
        add.font = SettingsControls.font()
        add.addItem(withTitle: L10n.text("添加…"))
        add.setAccessibilityLabel(L10n.text("添加工作区…"))
        add.setAccessibilityIdentifier("runtime-workspace-add")
        add.menu?.autoenablesItems = false
        if let mode = modes.first {
            add.menu?.command(L10n.text("添加工作区…"), enabled: !changing && !disabled) { [weak self] in
                self?.workspaceEditor(WorkspaceProvisionPresentation(runtime: runtime, modes: modes, initialMode: mode))
            }
        }
        add.menu?.command(L10n.text("跨环境工作区"), enabled: crossCatalog.value != nil && !disabled) { [weak self] in
            guard let self, let catalog = crossCatalog.value else { return }
            let controller = LogicalWorkspacesController(store: store, catalog: catalog, initialRuntimeID: runtime.id)
            openSheet(controller, title: L10n.text("跨环境工作区")) { [weak self] in self?.readCrossCatalog() }
        }
        ToolUI.availability(add, blocked: disabled ? L10n.text("此运行环境已停用。") : modes.isEmpty ? crossCatalog.unavailableReason : nil)

        SettingsInspector.action(add)
        let actions = ToolUI.row(add)
        if runtime.kind != .local {
            let title: String
            switch state {
            case nil: title = L10n.text("读取列表")
            case .failed: title = L10n.text("重试")
            case .loading, .available: title = L10n.text("刷新")
            }
            let refresh = environmentButton(title, id: "runtime-workspace-reload", enabled: !changing && !disabled && state?.isLoading != true) { [weak self] in
                self?.store.runtimeWorkspaces.list(runtimeId: runtime.id, force: true, manual: true)
            }
            SettingsInspector.action(refresh)
            refresh.observeFeedback(store.runtimeWorkspaces.feedback(for: runtime.id))
            actions.insertArrangedSubview(refresh, at: 0)
        }
        let heading = form.section(L10n.text("工作区"), trailing: actions)
        func markEmpty() {
            let help = L10n.text("暂无工作区")
            heading.toolTip = help
            heading.setAccessibilityHelp(help)
        }
        let crossCatalogFailed: Bool
        if case .failed(let message) = crossCatalog {
            form.warning(message)
            crossCatalogFailed = true
        } else {
            crossCatalogFailed = false
        }
        if crossCatalogFailed || crossCatalogFeedback.phase != .idle {
            let retry = environmentButton(L10n.text("重试读取跨环境工作区")) { [weak self] in self?.readCrossCatalog(manual: true) }
            retry.observeFeedback(crossCatalogFeedback)
            form.add(retry)
        }
        if runtime.kind == .local {
            if let catalog = crossCatalog.value {
                let hasWorkspaces = catalog.workspaces.contains { workspace in
                    workspace.projections.contains { $0.runtimeId == runtime.id }
                }
                if hasWorkspaces { form.note(L10n.text("在「跨环境工作区」中查看")) }
                else { markEmpty() }
            } else if case .loading = crossCatalog {
                form.note(L10n.text("正在读取工作区…"))
            }
        } else if state == nil {
            form.note(L10n.text("尚未读取"))
        } else {
            if let catalog = state?.catalog, case .available = state, catalog.workspaces.isEmpty {
                if catalog.capabilities.canList { markEmpty() }
                else { form.note(L10n.text("不支持列出工作区")) }
            }
            addRuntimeWorkspaces(state, runtime: runtime, changing: changing, to: form)
        }
    }

    private func addRuntimeWorkspaces(_ state: RuntimeWorkspaceCatalogState?, runtime: AgentRuntimeSummary,
                                      changing: Bool, to form: SettingsFormView) {
        let unavailable = changing || state?.isLoading == true || !runtime.enabled
        if state?.isLoading == true { form.note(L10n.text("正在读取工作区…")) }
        if case .failed(let message, _) = state { form.warning(message) }
        if changing { form.note(L10n.text("正在处理配置。")) }
        if let error = workspaceStatus?.error {
            form.warning(error)
            form.add(environmentButton(L10n.text("重试"), enabled: !changing && runtime.enabled) { [weak self] in self?.workspaceStatus?.retry?() })
        }
        guard let catalog = state?.catalog else { return }
        for workspace in catalog.workspaces {
            let details = SettingsFormView()
            details.value(L10n.text("交换方式"), workspace.exchangeMode.workspaceTitle)
            for root in workspace.roots {
                details.value(L10n.text("工作目录"), root.runtimePath)
                if root.readOnly { details.value(L10n.text("访问标记"), L10n.text("只读")) }
                if let host = root.hostPath, host != root.runtimePath { details.value(L10n.text("宿主目录"), host) }
            }
            var actions: [NSView] = []
            if catalog.capabilities.canEdit && workspace.exchangeMode == .hostMount {
                actions.append(environmentButton(L10n.text("编辑工作区"), enabled: !unavailable) { [weak self] in
                    self?.workspaceEditor(WorkspaceProvisionPresentation(runtime: runtime, editing: workspace))
                })
            }
            if workspace.canRefresh || catalog.capabilities.canRefresh {
                actions.append(environmentButton(L10n.text("刷新工作区"), enabled: !unavailable) { [weak self] in
                    self?.refreshWorkspace(workspace, in: runtime)
                })
            }
            if let removal = RuntimeWorkspaceRemoval(workspace: workspace, capabilities: catalog.capabilities) {
                actions.append(environmentButton(removal.action, enabled: !unavailable) { [weak self] in
                    self?.confirmWorkspaceRemoval(removal, in: runtime)
                })
            }
            if !actions.isEmpty { details.add(environmentActions(actions)) }
            if workspaceStatus?.refreshedID == workspace.id { details.note(L10n.text("已刷新")) }
            let summary = workspace.roots.count > 1 ? L10n.text("{value} 个目录", workspace.roots.count) : workspace.roots.first?.runtimePath
            addDisclosure(.workspace(workspace.id), workspace.name, summary: summary, content: details, to: form)
        }
    }

    private func workspaceEditor(_ presentation: WorkspaceProvisionPresentation) {
        let editor = RuntimeWorkspaceController(store: store, presentation: presentation) { [weak self] _ in self?.renderDetail() }
        openSheet(editor, title: presentation.draft.existingWorkspaceID == nil ? L10n.text("添加工作区") : L10n.text("编辑工作区"))
    }

    private func refreshWorkspace(_ workspace: RuntimeWorkspace, in runtime: AgentRuntimeSummary) {
        workspaceStatus = nil
        store.runtimeWorkspaces.refresh(runtimeId: runtime.id, workspaceId: workspace.id) { [weak self] result in
            guard let self, selectedID == runtime.id else { return }
            switch result {
            case .success: workspaceStatus = EnvironmentWorkspaceStatus(refreshedID: workspace.id)
            case .failure(let error):
                workspaceStatus = EnvironmentWorkspaceStatus(error: ResourceFailure(error).message, retry: { [weak self] in
                    self?.refreshWorkspace(workspace, in: runtime)
                })
            }
            renderDetail()
        }
    }

    private func confirmWorkspaceRemoval(_ removal: RuntimeWorkspaceRemoval, in runtime: AgentRuntimeSummary) {
        ToolUI.confirm(in: view.window, title: removal.title, detail: removal.message, action: removal.action,
                       destructive: true) { [weak self] in
            guard let self else { return }
            workspaceStatus = nil
            store.runtimeWorkspaces.remove(runtimeId: runtime.id, workspaceId: removal.workspaceID) { [weak self] result in
                guard let self, selectedID == runtime.id else { return }
                if case .failure(let error) = result {
                    workspaceStatus = EnvironmentWorkspaceStatus(error: ResourceFailure(error).message, retry: { [weak self] in
                        self?.confirmWorkspaceRemoval(removal, in: runtime)
                    })
                }
                renderDetail()
            }
        }
    }
}
