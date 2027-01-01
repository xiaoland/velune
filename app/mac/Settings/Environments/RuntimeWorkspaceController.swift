import AppKit
import Combine
import VeluneBindings

@MainActor
final class RuntimeWorkspaceController: EnvironmentSheetController {
    let store: DeviceStore
    let presentation: WorkspaceProvisionPresentation
    private let onSaved: (RuntimeWorkspace) -> Void
    private var draft: WorkspaceProvisionDraft
    private var saving = false
    private var recovery: WorkspaceRecovery?
    private var issue: WorkspaceProvisionPresentation.Issue?
    private weak var submitButton: NSButton?
    private var inventory: AnyCancellable?
    var hostFolderPicker: ((NSWindow?, @escaping ([String]) -> Void) -> Void)?

    init(store: DeviceStore, presentation: WorkspaceProvisionPresentation,
         onSaved: @escaping (RuntimeWorkspace) -> Void) {
        self.store = store
        self.presentation = presentation
        self.draft = presentation.draft
        self.issue = presentation.issue
        self.recovery = presentation.recovery
        self.onSaved = onSaved
        super.init(size: NSSize(width: 560, height: 420))
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        rebuild()
        inventory = store.runtimeWorkspaces.$mutatingRuntimeIDs.sink { [weak self] ids in
            self?.updateSubmit(changing: ids)
        }
    }

    private var editing: Bool { draft.existingWorkspaceID != nil }

    private func rebuild() {
        let form = SettingsFormView(grouped: true)
        form.note(presentation.runtime.localizedName)
        if let issue { form.warning(issue.message, id: "runtime-workspace-issue") }
        if presentation.modes.count > 1 {
            form.choice(L10n.text("方式"), presentation.modes.map(\.workspaceTitle),
                        selected: presentation.modes.firstIndex(of: draft.mode) ?? 0) { [weak self] index in
                guard let self else { return }
                draft.mode = presentation.modes[index]
                issue = nil
                rebuild()
            }.isEnabled = !saving && recovery == nil
        }
        form.input(L10n.text("显示名称（可选）"), draft.name) { [weak self] in self?.draft.name = $0 }
            .isEnabled = !saving && recovery == nil
        addProvisionFields(to: form, store: store, draft: draft, enabled: !saving && recovery == nil, window: { [weak self] in self?.view.window },
                           choose: hostFolderPicker, change: { [weak self] draft, structureChanged in
            guard let self else { return }
            let name = self.draft.name
            self.draft = draft
            self.draft.name = name
            if structureChanged { rebuild() } else { updateSubmit() }
        })
        let save = environmentButton(recovery != nil ? L10n.text("完成保存") : issue != nil ? L10n.text("重试") : editing ? L10n.text("保存") : L10n.text("添加"),
                                     id: "runtime-workspace-save", key: "\r") { [weak self] in self?.submit() }
        submitButton = save
        updateSubmit()
        render(title: editing ? L10n.text("编辑工作区") : L10n.text("添加工作区"), form: form,
               leading: saving ? SettingsControls.label(L10n.text("正在保存工作区…"), secondary: true) : nil,
               footer: [cancel(enabled: !saving), save])
    }

    private func updateSubmit(changing: Set<String>? = nil) {
        let changes = changing ?? store.runtimeWorkspaces.mutatingRuntimeIDs
        submitButton?.isEnabled = (recovery != nil || draft.request != nil) && !saving && !changes.contains(presentation.runtime.id)
    }

    private func submit() {
        guard let request = recovery.map({ WorkspaceProvisionRequest.recover(recovery: $0) }) ?? draft.request, !saving else { return }
        saving = true
        rebuild()
        store.runtimeWorkspaces.provision(runtimeId: presentation.runtime.id, request: request) { [weak self] result in
            guard let self else { return }
            saving = false
            switch result {
            case .success(.provisioned(let workspace)): onSaved(workspace); dismissSheet()
            case .success(.pending(let recovery, let failure)):
                self.recovery = recovery
                issue = .pending(failure)
                rebuild()
            case .success(.approvalRequired(let detail)): issue = .approval(detail); rebuild()
            case .failure(let failure): issue = .failure(ResourceFailure(failure).message); rebuild()
            }
        }
    }

    #if VELUNE_DEV_CHECKS
    var issueForCheck: WorkspaceProvisionPresentation.Issue? { issue }
    #endif
}

// The runtime and projection editors use the same fields and request rules.
@MainActor
func addProvisionFields(to form: SettingsFormView, store: DeviceStore, draft: WorkspaceProvisionDraft,
                        enabled: Bool = true, window: @escaping () -> NSWindow?,
                        choose: ((NSWindow?, @escaping ([String]) -> Void) -> Void)? = nil,
                        change: @escaping (WorkspaceProvisionDraft, Bool) -> Void) {
    // All of the field callbacks update the current form draft, including edits made in sibling fields.
    var current = draft
    func update(_ path: WritableKeyPath<WorkspaceProvisionDraft, String>, _ value: String) {
        current[keyPath: path] = value
        change(current, false)
    }
    switch draft.mode {
    case .hostMount where store.peerID != nil || store.transport?.isRemote == true:
        form.multiline(L10n.text("执行设备上的宿主目录"), draft.hostPaths.joined(separator: "\n"),
                       id: "workspace-host-paths", editable: enabled) { value in
            current.hostPaths = value.split(whereSeparator: \.isNewline).compactMap { optionalRuntimeSetting(String($0)) }
            change(current, false)
        }
        form.note(L10n.text("每行一个宿主目录。"))
    case .hostMount:
        form.section(L10n.text("宿主目录"))
        for path in draft.hostPaths {
            let remove = environmentButton(L10n.text("移除"), enabled: enabled) {
                current.hostPaths.removeAll { $0 == path }
                change(current, true)
            }
            let label = SettingsControls.label(path)
            label.lineBreakMode = .byTruncatingMiddle
            label.maximumNumberOfLines = 1
            label.isSelectable = true
            label.toolTip = path
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            remove.setAccessibilityLabel(L10n.text("移除{value}", path))
            form.add(ToolUI.row(label, NSView(), remove))
        }
        form.add(environmentButton(L10n.text("选择目录…"), id: "workspace-choose-host-paths", enabled: enabled) {
            let apply: ([String]) -> Void = { paths in
                for path in paths where !current.hostPaths.contains(path) { current.hostPaths.append(path) }
                change(current, true)
            }
            if let choose { choose(window(), apply) }
            else { chooseRuntimeWorkspaceHostFolders(attachedTo: window(), completion: apply) }
        })
    case .createDirectory:
        form.input(L10n.text("运行环境目录"), draft.runtimePath, id: "workspace-runtime-path") { update(\.runtimePath, $0) }.isEnabled = enabled
    case .gitClone:
        form.input(L10n.text("Git 仓库地址"), draft.repoURL, id: "workspace-git-url") { update(\.repoURL, $0) }.isEnabled = enabled
        form.input(L10n.text("运行环境中的目标目录"), draft.runtimePath, id: "workspace-runtime-path") { update(\.runtimePath, $0) }.isEnabled = enabled
        form.input(L10n.text("分支或标签（可选）"), draft.gitRef, id: "workspace-git-ref") { update(\.gitRef, $0) }.isEnabled = enabled
    }
}
