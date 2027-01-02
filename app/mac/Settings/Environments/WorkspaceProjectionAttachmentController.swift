import AppKit
import Combine
import VeluneBindings

@MainActor
final class WorkspaceProjectionAttachmentController: EnvironmentSheetController {
    private let store: DeviceStore
    private let workspace: LogicalWorkspace
    private let descriptors: [RuntimeLifecycleDescriptor]
    private let onSaved: (LogicalWorkspace) -> Void
    private var subscription: AnyCancellable?
    private weak var attachButton: NSButton?
    private var runtimeID: String
    private var useExisting = true
    private var existingWorkspaceID: String?
    private var provision: WorkspaceProvisionDraft
    private var branch = ""
    private var readOnly = false
    private var pending = false
    private var recovery: WorkspaceRecovery?
    private(set) var issue: WorkspaceProvisionPresentation.Issue?

    init(store: DeviceStore, workspace: LogicalWorkspace, descriptors: [RuntimeLifecycleDescriptor],
         initialRuntimeID: String, reconnecting: WorkspaceProjection? = nil, onSaved: @escaping (LogicalWorkspace) -> Void) {
        self.store = store
        self.workspace = workspace
        self.descriptors = descriptors
        self.onSaved = onSaved
        let ids = Set(descriptors.map(\.runtimeId))
        let runtimes = store.executionEnvironments.filter { ids.contains($0.id) }
        runtimeID = runtimes.first { $0.id == initialRuntimeID }?.id ?? runtimes.first?.id ?? ""
        var draft = WorkspaceProvisionDraft(mode: .createDirectory)
        draft.name = workspace.name
        draft.repoURL = workspace.repositoryUrl ?? ""
        draft.gitRef = workspace.defaultBranch ?? ""
        if let reconnecting {
            branch = reconnecting.branch ?? ""
            readOnly = reconnecting.readOnly
            draft.runtimePath = reconnecting.roots.first?.runtimePath ?? ""
        }
        provision = draft
        super.init(size: NSSize(width: 570, height: 520))
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        rebuild()
        subscription = store.runtimeWorkspaces.$catalogs.dropFirst().sink { [weak self] _ in
            DispatchQueue.main.async { self?.rebuild() }
        }
        reload()
    }

    private var runtimes: [AgentRuntimeSummary] {
        store.executionEnvironments.filter { runtime in descriptors.contains { $0.runtimeId == runtime.id } }
    }
    private var state: RuntimeWorkspaceCatalogState? { store.runtimeWorkspaces.catalogs[runtimeID] }
    var modes: [WorkspaceProvisionMode] { state?.catalog?.capabilities.provisionModes ?? [] }
    var candidates: [RuntimeWorkspace] {
        if case .available(let catalog) = state { return catalog.workspaces }
        return []
    }
    private var attachment: WorkspaceAttachment? {
        guard runtimes.contains(where: { $0.id == runtimeID }) else { return nil }
        let source: WorkspaceAttachmentSource
        if let recovery {
            source = .provision(request: .recover(recovery: recovery))
        } else if useExisting {
            guard let existingWorkspaceID, candidates.contains(where: { $0.id == existingWorkspaceID }) else { return nil }
            source = .existing(runtimeWorkspaceId: existingWorkspaceID)
        } else {
            guard modes.contains(provision.mode), let request = provision.request else { return nil }
            source = .provision(request: request)
        }
        return WorkspaceAttachment(workspaceId: workspace.id, runtimeId: runtimeID, source: source,
                                   branch: optionalRuntimeSetting(branch), readOnly: readOnly)
    }

    private func rebuild() {
        if !modes.contains(provision.mode), let mode = modes.first { provision.mode = mode }
        let form = SettingsFormView(grouped: true)
        form.note(workspace.name)
        let options = runtimes
        let names = options.map { runtime in
            guard let descriptor = descriptors.first(where: { $0.runtimeId == runtime.id }) else { return runtime.localizedName }
            return L10n.text("{0}（{1}）", runtime.localizedName, descriptor.instanceLifecycle.workspaceTitle)
        }
        if names.isEmpty { form.note(L10n.text("无可用运行环境")) }
        else {
            form.choice(L10n.text("运行环境"), names, selected: options.firstIndex { $0.id == runtimeID } ?? 0,
                        id: "workspace-attach-runtime") { [weak self] in self?.selectRuntime(options[$0].id) }.isEnabled = !pending && recovery == nil
        }
        form.choice(L10n.text("方式"), [L10n.text("关联已有工作区"), L10n.text("新建并绑定")], selected: useExisting ? 0 : 1,
                    id: "workspace-attach-method") { [weak self] in
            self?.useExisting = $0 == 0
            self?.issue = nil
            self?.rebuild()
        }.isEnabled = !pending && recovery == nil
        if state?.isLoading == true || (state == nil && !options.isEmpty) { form.note(L10n.text("正在读取运行环境工作区…")) }
        if case .failed(let message, _) = state {
            form.warning(message)
            form.add(environmentButton(L10n.text("重试读取"), enabled: !pending) { [weak self] in self?.reload() })
        }

        if useExisting {
            let candidates = self.candidates
            if !candidates.isEmpty {
                let titles = candidates.map { item in
                    item.roots.first.map { L10n.text("{0}（{1}）", item.name, $0.runtimePath) } ?? item.name
                }
                form.choice(L10n.text("已有工作区"), [L10n.text("选择工作区")] + titles,
                            selected: candidates.firstIndex { $0.id == existingWorkspaceID }.map { $0 + 1 } ?? 0,
                            id: "workspace-attach-existing") { [weak self] in
                    self?.existingWorkspaceID = $0 == 0 ? nil : candidates[$0 - 1].id
                    self?.updateAttach()
                }.isEnabled = !pending && recovery == nil
            } else if case .available = state { form.note(L10n.text("此运行环境没有可关联的工作区。")) }
        } else if !modes.isEmpty {
            let modes = self.modes
            form.choice(L10n.text("新建方式"), modes.map(\.workspaceTitle), selected: modes.firstIndex(of: provision.mode) ?? 0,
                        id: "workspace-attach-provision") { [weak self] in
                self?.provision.mode = modes[$0]
                self?.issue = nil
                self?.rebuild()
            }.isEnabled = !pending && recovery == nil
            addProvisionFields(to: form, store: store, draft: provision, enabled: !pending && recovery == nil, window: { [weak self] in self?.view.window },
                               choose: hostFolderPicker) { [weak self] draft, structureChanged in
                guard let self else { return }
                provision = draft
                if structureChanged { rebuild() } else { updateAttach() }
            }
        } else if case .available = state { form.note(L10n.text("此运行环境没有可用的新建方式。")) }

        form.input(L10n.text("分支覆盖"), branch, prompt: L10n.text("沿用工作区默认分支")) { [weak self] in self?.branch = $0 }.isEnabled = !pending && recovery == nil
        let readOnly = SettingsControls.toggle(L10n.text("标记为只读"), value: readOnly) { [weak self] in self?.readOnly = $0 }
        readOnly.setAccessibilityIdentifier("workspace-attach-read-only")
        readOnly.isEnabled = !pending && recovery == nil
        form.add(readOnly)
        if let issue {
            form.section(issueTitle(issue))
            form.warning(issue.message, id: "workspace-attach-issue")
        }
        let attach = environmentButton(issue == nil ? L10n.text("绑定") : L10n.text("重试"), id: "workspace-attach-save", key: "\r") { [weak self] in self?.attach() }
        attachButton = attach
        updateAttach()
        render(title: L10n.text("添加到运行环境"), form: form,
               leading: pending ? SettingsControls.label(L10n.text("正在绑定投影…"), secondary: true) : nil,
               footer: [cancel(enabled: !pending), attach])
    }

    var hostFolderPicker: ((NSWindow?, @escaping ([String]) -> Void) -> Void)? = nil

    private func issueTitle(_ issue: WorkspaceProvisionPresentation.Issue) -> String {
        switch issue { case .approval: L10n.text("需要宿主授权"); case .failure: L10n.text("未能绑定投影") }
    }

    private func reload() {
        guard !runtimeID.isEmpty else { return }
        store.runtimeWorkspaces.list(runtimeId: runtimeID, force: true)
    }

    private func selectRuntime(_ id: String) {
        guard id != runtimeID else { return }
        existingWorkspaceID = nil
        provision.hostPaths = []
        provision.runtimePath = ""
        issue = nil
        runtimeID = id
        reload()
        rebuild()
    }

    private func updateAttach() { attachButton?.isEnabled = !pending && attachment != nil }

    private func attach() {
        guard !pending, let attachment else { return }
        pending = true
        issue = nil
        rebuild()
        Task { [weak self] in
            guard let self else { return }
            defer { pending = false; rebuild() }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                switch try await store.attachWorkspaceProjection(attachment) {
                case .attached(let updated, _): onSaved(updated); dismissSheet()
                case .provisionedPending(let recovery, let failure):
                    self.recovery = recovery
                    let detail = L10n.diagnostic(failure.message)
                    issue = .failure(failure.phase == "runtime_workspace_inventory"
                        ? L10n.text("运行环境已保存工作区，清单待确认：{value}", detail)
                        : L10n.text("工作区已创建，关联待保存：{value}", detail))
                case .approvalRequired(let detail): issue = .approval(detail)
                }
            } catch {
                if let problem = store.recordProblem(error, source: "attachWorkspaceProjection", work: problemWork) {
                    issue = .failure(problem.localizedDetail)
                }
            }
        }
    }
}
