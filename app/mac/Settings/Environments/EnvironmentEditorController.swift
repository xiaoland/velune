import AppKit
import VeluneBindings

@MainActor
final class EnvironmentEditorController: EnvironmentSheetController {
    let store: DeviceStore
    let request: AgentRuntimeEditorRequest
    private let onSaved: (String) -> Void
    private let connection: EnvironmentConnectionFields
    private var runtime: AgentRuntimeDraft
    private var governance: AgentRuntimeGovernanceDraft
    private var reconciliation: RuntimeConfigurationReconciliation?
    private var token = ""
    private var error: String?
    private var pending = false
    private var showsAdvanced = false
    private var showsProxy = false
    private weak var saveButton: NSButton?

    init(store: DeviceStore, request: AgentRuntimeEditorRequest, onSaved: @escaping (String) -> Void) {
        self.store = store
        self.request = request
        self.onSaved = onSaved
        connection = EnvironmentConnectionFields(store: store)
        let existing: AgentRuntime?
        switch request {
        case .connection(let runtime): existing = runtime
        case .governance(let runtime, _, let status):
            existing = runtime
            reconciliation = status
        case .credential: existing = nil
        }
        runtime = AgentRuntimeDraft(runtime: existing)
        governance = AgentRuntimeGovernanceDraft(settings: existing?.environmentSettings
            ?? RuntimeEnvironmentSettings(proxy: nil, timezone: nil, locale: nil, computeProfile: nil))
        let height: CGFloat = switch request {
        case .credential: 184
        case .governance(_, let capabilities, _): capabilities.resizeCompute ? 428 : 294
        case .connection: 362
        }
        super.init(size: NSSize(width: 555, height: height))
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        rebuild()
    }

    private func rebuild() {
        let form = SettingsFormView(grouped: true)
        if let error {
            form.warning(error, id: "agent-runtime-editor-error")
            form.group()
        }
        var saveTitle = L10n.text("保存")
        var leading: NSView?
        switch request {
        case .connection:
            let advanced = connection.add(to: form, draft: runtime, guided: false, token: nil, enabled: !pending,
                                          refresh: { [weak self] in self?.rebuild() },
                                          change: { [weak self] path, value in
                                              self?.runtime[keyPath: path] = value
                                              self?.updateSave()
                                          },
                                          cageLocal: { [weak self] in self?.runtime.cageLocal = $0 },
                                          loopback: { [weak self] in self?.runtime.allowHostLoopbackTunnel = $0 })
            advanced?.isExpanded = showsAdvanced
            advanced?.onChange = { [weak self] in self?.showsAdvanced = $0 }
        case .governance(let runtime, let capabilities, _):
            saveTitle = L10n.text("应用")
            switch reconciliation {
            case .pending:
                form.note(L10n.text("宿主有一份待生效的 Cloudflare 配置。"))
                let id = runtime.id
                let retry = environmentButton(L10n.text("重新应用待生效配置"), id: "agent-runtime-reconcile") { [weak self] in
                    self?.submit(id: id, source: "重新应用运行环境配置") {
                        try $0.reconcileAgentRuntimeConfiguration(runtimeId: id)
                    }
                }
                retry.isEnabled = !pending
                form.add(retry)
            case .superseded:
                form.warning(L10n.text("目标已重绑或配置已更新，旧的待生效配置已作废。"), id: "agent-runtime-reconcile-obsolete")
            case nil:
                break
            }
            addGovernance(to: form, capabilities: capabilities)
        case .credential(let runtime):
            if runtime.auth == .configured && !pending {
                leading = environmentButton(L10n.text("清除凭据…"), id: "agent-runtime-clear-credential") { [weak self] in
                    self?.confirmCredentialRemoval(runtime)
                }
            }
            form.input(L10n.text("新凭据"), token, prompt: L10n.text("Bearer 凭据"), id: "agent-runtime-token", secure: true) { [weak self] value in
                self?.token = value
                self?.updateSave()
            }.isEnabled = !pending
            form.note(L10n.text("凭据由执行端私有保存，并绑定当前端点和 Sandbox ID。"))
        }
        let save = environmentButton(saveTitle, id: "agent-runtime-save", key: "\r") {
            [weak self] in self?.save()
        }
        saveButton = save
        updateSave()
        render(title: request.title, form: form, leading: pending ? SettingsControls.label(L10n.text("正在保存…"), secondary: true) : leading,
               footer: [cancel(enabled: !pending), save])
    }

    private func updateSave() {
        guard let saveButton else { return }
        let reason: String? = switch request {
        case .connection: runtime.hasRequiredFields ? nil : L10n.text("请填写名称和连接信息。")
        case .credential: optionalRuntimeSetting(token) != nil ? nil : L10n.text("请输入凭据。")
        case .governance: nil
        }
        ToolUI.availability(saveButton, blocked: pending ? L10n.text("正在保存…") : reason)
    }

    private func confirmCredentialRemoval(_ runtime: AgentRuntimeSummary) {
        let id = runtime.id
        ToolUI.confirm(in: view.window, title: L10n.text("清除凭据？"),
                       detail: L10n.text("清除后，可能需要重新输入凭据才能连接「{value}」。", runtime.localizedName),
                       action: L10n.text("清除凭据"), destructive: true) { [weak self] in
            self?.submit(id: id, source: "清除运行环境凭据") { try $0.clearAgentRuntimeCredential(runtimeId: id) }
        }
    }

    private func addGovernance(to form: SettingsFormView, capabilities: RuntimeCapabilitiesSummary) {
        func field(_ title: String, _ path: WritableKeyPath<AgentRuntimeGovernanceDraft, String>) {
            form.input(title, governance[keyPath: path], prompt: L10n.text("使用默认设置")) { [weak self] value in
                self?.governance[keyPath: path] = value
            }.isEnabled = !pending
        }
        let region = capabilities.supportsTimezone || capabilities.supportsLocale
        if region { form.section(L10n.text("区域")) }
        if capabilities.supportsTimezone { field(L10n.text("时区"), \.timezone) }
        if capabilities.supportsLocale { field(L10n.text("区域设置"), \.locale) }
        if capabilities.resizeCompute {
            form.section(L10n.text("计算规格"))
            field(L10n.text("实例类型"), \.instanceType)
            field(L10n.text("CPU 核数"), \.cpuCores)
            field(L10n.text("内存（MiB）"), \.memoryMiB)
            field(L10n.text("磁盘（GiB）"), \.diskGiB)
        }
        if capabilities.supportsProxy {
            let proxy = SettingsFormView()
            let fields: [(String, WritableKeyPath<AgentRuntimeGovernanceDraft, String>)] = [
                ("HTTP_PROXY", \.httpProxy), ("HTTPS_PROXY", \.httpsProxy), ("ALL_PROXY", \.allProxy), ("NO_PROXY", \.noProxy),
            ]
            let title = L10n.text("网络代理")
            func summary(_ draft: AgentRuntimeGovernanceDraft) -> String {
                fields.contains { optionalRuntimeSetting(draft[keyPath: $0.1]) != nil } ? L10n.text("已配置") : L10n.text("未配置")
            }
            for (key, path) in fields {
                proxy.input(key, governance[keyPath: path], prompt: L10n.text("未设置")) { [weak self] value in
                    guard let self else { return }
                    governance[keyPath: path] = value
                }.isEnabled = !pending
            }
            if region || capabilities.resizeCompute {
                form.group()
                let row = form.disclosure(title, content: proxy, expanded: showsProxy, summary: summary(governance))
                row.onChange = { [weak self, weak row] expanded in
                    guard let self else { return }
                    showsProxy = expanded
                    row?.summary = summary(governance)
                }
            } else {
                form.section(title)
                form.add(proxy)
            }
        }
    }

    private func save() {
        guard !pending, saveButton?.isEnabled == true else { return }
        do {
            switch request {
            case .connection:
                let draft = try runtime.runtime()
                submit(id: draft.id, source: "保存运行环境连接") { application in
                    var updated = draft
                    let current = try application.readAgentRuntime(runtimeId: draft.id).runtime
                    updated.environmentSettings = current.environmentSettings
                    updated.enabled = current.enabled
                    return try application.upsertAgentRuntime(runtime: updated)
                }
            case let .governance(runtime, capabilities, _):
                let settings = try governance.settings(capabilities: capabilities)
                let id = runtime.id
                submit(id: id, source: "配置运行环境治理") {
                    try $0.configureAgentRuntime(runtimeId: id, settings: settings)
                }
            case .credential(let runtime):
                let credential = token
                let id = runtime.id
                submit(id: id, source: "保存运行环境凭据") {
                    try $0.setAgentRuntimeCredential(runtimeId: id, token: credential)
                }
            }
        } catch {
            if case .connection = request, runtime.usesSSH { showsAdvanced = true }
            self.error = AppProblem.failure(error).localizedDetail
            rebuild()
        }
    }

    private func submit<T: Sendable>(id: String, source: String, operation: @escaping @Sendable (VeluneApplication) throws -> T) {
        pending = true
        error = nil
        rebuild()
        store.catalogOperation(.write, source: source, operation: operation) { [weak self] result in
            guard let self else { return }
            pending = false
            guard case .failure(let error) = result else {
                token = ""
                onSaved(id)
                dismissSheet()
                return
            }
            switch AppProblem.failure(error).code {
            case "runtime_environment_configuration_pending", "runtime_environment_configuration_accepted",
                 "runtime_environment_configuration_cleanup_pending": reconciliation = .pending
            case "runtime_environment_configuration_superseded": reconciliation = .superseded
            case "runtime_environment_configuration_committed": reconciliation = nil
            default: break
            }
            self.error = store.recordProblem(error, source: source)?.localizedDetail
            rebuild()
        }
    }
}
