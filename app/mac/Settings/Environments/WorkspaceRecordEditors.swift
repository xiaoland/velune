import AppKit
import Combine
import VeluneBindings

@MainActor
final class LogicalWorkspaceEditorController: EnvironmentSheetController {
    private let store: DeviceStore
    private let onSaved: (LogicalWorkspace) -> Void
    private var fields: LogicalWorkspaceInput
    private weak var saveButton: NSButton?
    private var saving = false
    private var error: String?

    init(store: DeviceStore, workspace: LogicalWorkspace?, onSaved: @escaping (LogicalWorkspace) -> Void) {
        self.store = store
        self.onSaved = onSaved
        fields = LogicalWorkspaceInput(id: workspace?.id, name: workspace?.name ?? "",
                                      description: workspace?.description, defaultBranch: workspace?.defaultBranch,
                                      repositoryUrl: workspace?.repositoryUrl)
        super.init(size: NSSize(width: 520, height: 325))
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        rebuild()
    }

    private func rebuild() {
        let form = SettingsFormView(grouped: true)
        form.input(L10n.text("名称"), fields.name, prompt: L10n.text("项目名称"), id: "logical-workspace-name") { [weak self] in
            self?.fields.name = $0
            self?.saveButton?.isEnabled = optionalRuntimeSetting($0) != nil
        }.isEnabled = !saving
        form.input(L10n.text("默认分支"), fields.defaultBranch ?? "", prompt: L10n.text("例如 main")) { [weak self] in self?.fields.defaultBranch = $0 }.isEnabled = !saving
        form.input(L10n.text("仓库地址"), fields.repositoryUrl ?? "", prompt: L10n.text("可选")) { [weak self] in self?.fields.repositoryUrl = $0 }.isEnabled = !saving
        form.multiline(L10n.text("说明"), fields.description ?? "", id: "logical-workspace-description", editable: !saving) { [weak self] in
            self?.fields.description = $0
        }
        if let error { form.warning(error) }
        let saveButton = environmentButton(L10n.text("保存"), id: "logical-workspace-save", enabled: !saving && optionalRuntimeSetting(fields.name) != nil, key: "\r") {
            [weak self] in self?.save()
        }
        self.saveButton = saveButton
        render(title: fields.id == nil ? L10n.text("新建跨环境工作区") : L10n.text("编辑跨环境工作区"), form: form,
               leading: saving ? SettingsControls.label(L10n.text("正在保存工作区…"), secondary: true) : nil,
               footer: [cancel(enabled: !saving), saveButton])
    }

    private func save() {
        guard let name = optionalRuntimeSetting(fields.name), !saving else { return }
        let input = LogicalWorkspaceInput(id: fields.id, name: name,
                                          description: fields.description.flatMap(optionalRuntimeSetting),
                                          defaultBranch: fields.defaultBranch.flatMap(optionalRuntimeSetting),
                                          repositoryUrl: fields.repositoryUrl.flatMap(optionalRuntimeSetting))
        error = nil
        saving = true
        rebuild()
        Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                onSaved(try await store.upsertWorkspace(workspace: input))
                dismissSheet()
            } catch {
                self.error = store.recordProblem(error, source: "upsertWorkspace", work: problemWork)?.localizedDetail
                saving = false
                rebuild()
            }
        }
    }
}

@MainActor
final class WorkspaceProjectionDetachController: EnvironmentSheetController {
    private let store: DeviceStore
    private let workspace: LogicalWorkspace
    private let projection: WorkspaceProjection
    private let referencedElsewhere: Bool
    private let onSaved: (LogicalWorkspace) -> Void
    private var subscription: AnyCancellable?
    private var removeRuntimeWorkspace = false
    private var lastImpact: WorkspaceRemoveEffect?
    private var detachmentRecovery: WorkspaceDetachmentRecovery?
    private var pending = false
    private var error: String?

    init(store: DeviceStore, workspace: LogicalWorkspace, projection: WorkspaceProjection,
         referencedElsewhere: Bool, onSaved: @escaping (LogicalWorkspace) -> Void) {
        self.store = store
        self.workspace = workspace
        self.projection = projection
        self.referencedElsewhere = referencedElsewhere
        self.onSaved = onSaved
        super.init(size: NSSize(width: 480, height: 275))
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        rebuild()
        if projection.runtimeAvailable, !referencedElsewhere {
            subscription = store.runtimeWorkspaces.$catalogs.dropFirst().sink { [weak self] _ in
                DispatchQueue.main.async { self?.rebuild() }
            }
            store.runtimeWorkspaces.list(runtimeId: projection.runtimeId, force: true)
        }
    }

    var removal: RuntimeWorkspaceRemoval? {
        guard !referencedElsewhere, projection.runtimeAvailable,
              case .available(let catalog) = store.runtimeWorkspaces.catalogs[projection.runtimeId],
              let target = catalog.workspaces.first(where: { $0.id == projection.runtimeWorkspaceId }) else { return nil }
        return RuntimeWorkspaceRemoval(workspace: target, capabilities: catalog.capabilities)
    }

    private func rebuild() {
        let form = SettingsFormView(grouped: true)
        form.note(L10n.text("{0}（{1}）", workspace.name, projection.localizedRuntimeName))
        form.note(L10n.text("解除投影会移除工作区与此运行环境的关联，默认保留运行环境工作区和磁盘文件。"))
        let removal = removal
        if lastImpact != removal?.effect {
            removeRuntimeWorkspace = false
            lastImpact = removal?.effect
        }
        if let removal {
            let toggle = SettingsControls.toggle(L10n.text("同时移除运行环境工作区"), value: removeRuntimeWorkspace) { [weak self] in
                self?.removeRuntimeWorkspace = $0
            }
            toggle.setAccessibilityIdentifier("workspace-detach-remove-runtime")
            toggle.isEnabled = !pending
            form.add(toggle)
            form.note(removal.message)
        } else if referencedElsewhere {
            form.note(L10n.text("还有其他投影使用此运行环境工作区，将保留它。"))
        }
        if let error { form.warning(error) }
        let detach = environmentButton(L10n.text("解除投影"), id: "workspace-detach-confirm", enabled: !pending) { [weak self] in self?.detach() }
        detach.hasDestructiveAction = true
        render(title: L10n.text("解除投影？"), form: form,
               leading: pending ? SettingsControls.label(L10n.text("正在解除投影…"), secondary: true) : nil,
               footer: [cancel(enabled: !pending), detach])
    }

    private func detach() {
        guard !pending else { return }
        let action: WorkspaceDetachmentAction
        if let detachmentRecovery {
            action = .resumeRemoval(recovery: detachmentRecovery)
        } else {
            action = removal != nil && removeRuntimeWorkspace ? .removeRuntimeWorkspace : .unlinkOnly
        }
        pending = true
        error = nil
        rebuild()
        Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                switch try await store.detachWorkspaceProjection(workspaceID: workspace.id, projection: projection, action: action) {
                case .committed(let workspace, _):
                    onSaved(workspace)
                    dismissSheet()
                case .pending(let recovery, _, let failure):
                    detachmentRecovery = recovery
                    self.error = L10n.text("运行环境侧已处理，投影尚未保存：{value}", L10n.diagnostic(failure.message))
                    pending = false
                    rebuild()
                }
            } catch {
                self.error = store.recordProblem(error, source: "detachWorkspaceProjection", work: problemWork)?.localizedDetail
                pending = false
                rebuild()
            }
        }
    }
}
