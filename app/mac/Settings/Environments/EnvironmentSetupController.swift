import AppKit
import Combine
import VeluneBindings

@MainActor
final class EnvironmentSetupController: EnvironmentSheetController {
    enum Step {
        case type, connection, check, saved, cohub

        var title: String {
            switch self {
            case .type: L10n.text("选择环境类型")
            case .connection: L10n.text("填写连接")
            case .check: L10n.text("检查并保存")
            case .saved: L10n.text("运行环境已添加")
            case .cohub: L10n.text("Cohub 运行时")
            }
        }
    }

    private enum PendingOperation { case probe, save }
    private static let kinds: [RuntimeEnvironmentKind] = [.ssh, .claudeCage, .cloudflareSandbox, .cohubRuntime]
    let store: DeviceStore
    private let onSaved: (AgentRuntime) -> Void
    let connection: EnvironmentConnectionFields
    let cloudflare: CloudflareDeployment
    private(set) var step = Step.type
    private var draft = AgentRuntimeDraft()
    private var searchedForLocalCage = false
    private var initializedCloudflare = false
    private var review: AgentRuntime?
    private(set) var report: RuntimeProbeReport?
    private var probeProblem: AppProblem?
    private var operationProblem: AppProblem?
    private var error: String?
    private var pending: PendingOperation?
    private var deployMode = true
    private var showsAdvanced = false
    private var bearer = ""
    private var usedTemporaryBearer = false
    private var savedExistingCredential = false
    private weak var nextButton: NSButton?
    private weak var deployReasonLabel: NSTextField?
    private var updates = Set<AnyCancellable>()

    init(store: DeviceStore, onSaved: @escaping (AgentRuntime) -> Void) {
        self.store = store
        self.onSaved = onSaved
        connection = EnvironmentConnectionFields(store: store)
        cloudflare = CloudflareDeployment(store: store)
        super.init(size: NSSize(width: 600, height: 540))
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        rebuild()
        store.$executionCatalog.dropFirst().sink { [weak self] _ in
            DispatchQueue.main.async {
                guard let self, self.step == .saved || self.step == .cohub else { return }
                self.rebuild()
            }
        }.store(in: &updates)
        store.$pendingOperations.dropFirst().sink { [weak self] _ in
            DispatchQueue.main.async {
                guard let self, self.step == .check, !self.busy else { return }
                self.rebuild()
            }
        }.store(in: &updates)
    }

    private var busy: Bool { pending != nil || cloudflare.deploying }
    private var isDeployConnection: Bool { step == .connection && draft.kind == .cloudflareSandbox && deployMode }
    private var refreshAction: () -> Void { { [weak self] in self?.rebuild() } }

    private func finish(_ runtime: AgentRuntime) {
        review = runtime
        bearer = ""
        step = .saved
        onSaved(runtime)
        rebuild()
    }

    var canSave: Bool { step == .check && (report != nil || probeProblem != nil) && !busy }
    private var probeFailed: Bool { canSave && !probeSucceeded }

    private var probeSucceeded: Bool {
        guard let health = report?.health, health.connection == .available, health.bootstrap == .available else { return false }
        let explicitResources = !draft.remoteResourcesDirectory.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let resourcesReady: Bool = switch health.resources {
        case .available: true
        case .unknown: !explicitResources
        case .unavailable, .unsupported: false
        }
        let cageReady = draft.kind != .claudeCage
            || draft.cageBinary.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || (health.cageAgent == .available && health.cageStatus?.ready == true)
        return resourcesReady && cageReady
    }

    private var harnessReady: Bool {
        guard let review else { return false }
        return store.executionEnvironments.contains { $0.id == review.id }
    }

    private func cageConnectionHelp(_ health: RuntimeHealth) -> String {
        if draft.cageLocal { return L10n.text("保存后可在运行环境详情中启动 Cage。") }
        if health.cageStatus?.vmRunning == false {
            return L10n.text("请在 Cage 中启动客机后重新检测。")
        }
        return L10n.text("请核对 SSH 别名。Cage 重启后，回环端口或客机密钥可能变化。")
    }

    private func advance() {
        guard !busy else { return }
        error = nil
        operationProblem = nil
        switch step {
        case .type where draft.kind == .cohubRuntime:
            step = .cohub
        case .type:
            if draft.kind == .claudeCage, !searchedForLocalCage, store.transport?.isRemote == false {
                searchedForLocalCage = true
                draft.localCageBinary = Self.installedCagePath() ?? ""
            }
            if draft.kind == .cloudflareSandbox, !initializedCloudflare {
                initializedCloudflare = true
                if optionalRuntimeSetting(draft.name) == nil { draft.name = "Cloudflare Sandbox" }
                draft.sandboxID = "default"
            }
            step = .connection
            if isDeployConnection { cloudflare.preflight(refresh: refreshAction) }
        case .connection:
            guard !isDeployConnection else { return }
            guard draft.hasRequiredFields else { return }
            do {
                review = try draft.runtime()
                step = .check
                if draft.kind == .cloudflareSandbox { probe() }
            } catch {
                if draft.usesSSH { showsAdvanced = true }
                self.error = AppProblem.failure(error).localizedDetail
            }
        case .check, .saved, .cohub:
            break
        }
        rebuild()
    }

    private static func installedCagePath() -> String? {
        let registered = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "io.github.lee-xeo.claude-cage")
        let applications = URL(fileURLWithPath: "/Applications/Cage.app", isDirectory: true)
        let files = FileManager.default
        for application in [registered, applications].compactMap({ $0 }) {
            let binary = application.appending(path: "Contents/Resources/cage").path
            var isDirectory: ObjCBool = false
            if files.fileExists(atPath: binary, isDirectory: &isDirectory), !isDirectory.boolValue,
               files.isExecutableFile(atPath: binary) {
                return binary
            }
        }
        return nil
    }

    private func back() {
        guard !busy else { return }
        error = nil
        operationProblem = nil
        switch step {
        case .connection:
            cloudflare.cancelPreflight()
            connection.reset()
            showsAdvanced = false
            step = .type
        case .check:
            report = nil
            probeProblem = nil
            step = .connection
            connection.reset()
        case .cohub:
            step = .type
        case .type, .saved: break
        }
        rebuild()
    }

    private func probe() {
        guard step == .check, !busy, let review else { return }
        pending = .probe
        error = nil
        report = nil
        operationProblem = nil
        probeProblem = nil
        rebuild()
        if draft.kind == .cloudflareSandbox {
            let token = optionalRuntimeSetting(bearer)
            usedTemporaryBearer = token != nil
            Task {
                defer { pending = nil; rebuild() }
                let problemWork = await ProblemWork.beginAsync(transport: store.transport)
                do {
                    let health = try await store.probeAgentRuntimeDraftWithCredential(runtime: review, authToken: token)
                    report = RuntimeProbeReport(hasAuthToken: token != nil, runtimeId: review.id, health: health)
                } catch {
                    probeProblem = store.recordProblem(error, source: "probeAgentRuntimeDraftWithCredential", work: problemWork)
                }
            }
            return
        }
        store.probeAgentRuntimeDraft(review) { [weak self] result in
            guard let self else { return }
            pending = nil
            switch result {
            case .success(let value): report = value
            case .failure(let error): probeProblem = store.recordProblem(error, source: "probeAgentRuntimeDraft")
            }
            rebuild()
        }
    }

    private func save() {
        guard canSave, let review else { return }
        pending = .save
        rebuild()
        error = nil
        operationProblem = nil
        if draft.kind == .cloudflareSandbox {
            let token = optionalRuntimeSetting(bearer)
            Task {
                defer { pending = nil; rebuild() }
                let problemWork = await ProblemWork.beginAsync(transport: store.transport)
                do {
                    let saved = try await store.saveCloudflareRuntime(review, authToken: token)
                    savedExistingCredential = token != nil
                    finish(saved)
                } catch {
                    operationProblem = store.recordProblem(error, source: "upsertAgentRuntime", work: problemWork)
                }
            }
            return
        }
        store.catalogOperation(.write, source: "upsertAgentRuntime", operation: {
            try $0.upsertAgentRuntime(runtime: review)
        }) { [weak self] result in
            guard let self else { return }
            pending = nil
            switch result {
            case .success: finish(review)
            case .failure(let error):
                operationProblem = store.recordProblem(error, source: "upsertAgentRuntime")
                rebuild()
            }
        }
    }

    private func typeHelp(_ kind: RuntimeEnvironmentKind) -> String {
        switch kind {
        case .ssh: L10n.text("通过 OpenSSH 连接已配置的主机。")
        case .claudeCage: L10n.text("自动连接 Cage 客机，或使用已有 SSH 连接。")
        case .cloudflareSandbox: L10n.text("用 Wrangler 部署沙箱，或连接已有 Worker。")
        case .cohubRuntime: L10n.text("登录后自动列出 Space 的运行环境和代理。")
        case .local: ""
        }
    }

    private func addTypes(to form: SettingsFormView) {
        let group = ToolUI.column([], spacing: 12)
        group.setAccessibilityElement(true)
        group.setAccessibilityRole(.init(rawValue: "AXRadioGroup"))
        group.setAccessibilityIdentifier("agent-runtime-kind")
        group.setAccessibilityLabel(L10n.text("环境类型"))
        for (index, kind) in Self.kinds.enumerated() {
            let button = NSButton(title: kind.runtimeTitle, target: self, action: #selector(selectType(_:)))
            button.setButtonType(.radio)
            button.tag = index
            button.state = kind == draft.kind ? .on : .off
            let help = typeHelp(kind)
            button.setAccessibilityHelp(help)
            group.addArrangedSubview(button)
            group.setCustomSpacing(3, after: button)
            let indent = NSView()
            indent.widthAnchor.constraint(equalToConstant: 20).isActive = true
            let description = SettingsControls.label(help, secondary: true)
            description.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            let row = ToolUI.row(indent, description, spacing: 0)
            group.addArrangedSubview(row)
            ToolUI.width(row, in: group)
        }
        form.add(group)
    }

    @objc private func selectType(_ sender: NSButton) {
        draft.kind = Self.kinds[sender.tag]
    }

    private func rebuild() {
        let form = SettingsFormView(grouped: true)
        var accessory: NSView?
        nextButton = nil
        deployReasonLabel = nil
        if let problem = cloudflare.operationProblem ?? operationProblem ?? probeProblem {
            form.problem(problem, store: store)
            form.group()
        } else if let error {
            form.warning(error, id: "agent-runtime-setup-error")
            form.group()
        }
        switch step {
        case .type:
            addTypes(to: form)
        case .connection:
            if draft.kind == .cloudflareSandbox {
                let mode = SettingsControls.popup(L10n.text("Cloudflare 设置方式"), options: [L10n.text("一键部署到 Cloudflare"), L10n.text("连接已有 Worker")],
                                                  selected: deployMode ? 0 : 1) { [weak self] index in
                    guard let self else { return }
                    deployMode = index == 0
                    operationProblem = nil
                    error = nil
                    connection.reset()
                    if deployMode { cloudflare.preflight(refresh: refreshAction) }
                    else { cloudflare.cancelPreflight(); rebuild() }
                }
                mode.setAccessibilityIdentifier("agent-runtime-cloudflare-mode")
                mode.isEnabled = !busy
                accessory = mode
            }
            if isDeployConnection {
                cloudflare.fields(in: form, refresh: refreshAction, updateButton: { [weak self] in self?.updateNext() })
                let reason = SettingsControls.label(cloudflare.disabledReason ?? "", secondary: true)
                deployReasonLabel = reason
                form.add(reason)
            } else {
                let advanced = connection.add(to: form, draft: draft, guided: true, token: draft.kind == .cloudflareSandbox ? bearer : nil,
                               enabled: !busy, refresh: refreshAction, change: { [weak self] path, value in
                    self?.draft[keyPath: path] = value
                    self?.updateNext()
                }, cageLocal: { [weak self] in self?.draft.cageLocal = $0 },
                   loopback: { [weak self] in self?.draft.allowHostLoopbackTunnel = $0 },
                   changeToken: { [weak self] in self?.bearer = $0 })
                advanced?.isExpanded = showsAdvanced
                advanced?.onChange = { [weak self] in self?.showsAdvanced = $0 }
            }
        case .check:
            if let review { form.value(review.name, review.spec.connectionSummary) }
            if case let .cloudflareSandbox(_, sandbox, _, _) = review?.spec {
                form.value("Sandbox ID", sandbox)
                form.value(L10n.text("检查凭据"), usedTemporaryBearer ? L10n.text("已使用临时 Bearer 凭据") : L10n.text("未提供临时凭据"))
            }
            if let report {
                form.section(L10n.text("检查结果"))
                EnvironmentHealth.checks(report.health, kind: draft.kind, in: form)
                if draft.kind == .claudeCage, report.health.connection != .available { form.note(cageConnectionHelp(report.health)) }
            }
        case .saved:
            if let review {
                form.add(settingsIdentityHeading(review.name, subtitle: draft.kind.runtimeTitle))
                if draft.kind != .cloudflareSandbox { form.value(L10n.text("连接"), review.spec.connectionSummary) }
            }
            if case let .cloudflareSandbox(endpoint, sandbox, _, _) = review?.spec {
                let deployment = cloudflare.deployment
                form.value(L10n.text("Worker 端点"), deployment?.endpointUrl ?? endpoint)
                form.value("Sandbox ID", deployment?.sandboxId ?? sandbox)
                if let deployment { form.value(L10n.text("实例规格"), deployment.instanceType) }
                form.value(L10n.text("凭据状态"), (deployment?.tokenSaved ?? savedExistingCredential) ? L10n.text("已保存") : L10n.text("未配置"))
            }
        case .cohub:
            let runtimes = store.executionEnvironments.filter { $0.kind == .cohubRuntime }
            let accounts = store.runtimeInstances.filter { $0.typeId == .cohub && !$0.isCohubRuntimeAgent }
            if runtimes.isEmpty {
                form.note(accounts.isEmpty
                          ? L10n.text("还没有 Cohub 账号。添加账号并登录后，Space 挂接的本地运行时会出现在运行环境中。")
                          : L10n.text("已添加的 Cohub 账号中，还没有挂接本地运行时的 Space。"))
            }
            for runtime in runtimes {
                let agents = store.agentSummaries.filter {
                    if case .bound(let id, _) = $0.runtimeBinding { return id == runtime.id }
                    return false
                }
                form.value(runtime.name, agents.isEmpty ? L10n.text("尚未导入代理") : agents.map(\.name).joined(separator: L10n.text("、")))
            }
            if !accounts.isEmpty { form.note(L10n.text("已添加的 Cohub 账号：{value}。", accounts.map(\.name).joined(separator: L10n.text("、")))) }
        }
        let controls = footer()
        render(title: step.title, form: form, accessory: accessory, leading: controls.leading, footer: controls.buttons)
        updateNext()
    }

    private func updateNext() {
        switch step {
        case .connection where isDeployConnection:
            nextButton?.isEnabled = !busy && cloudflare.disabledReason == nil
            nextButton?.toolTip = cloudflare.disabledReason
            deployReasonLabel?.stringValue = cloudflare.disabledReason ?? ""
            deployReasonLabel?.isHidden = cloudflare.disabledReason == nil
        case .connection:
            if let nextButton {
                let reason = busy ? L10n.text("正在处理…") : draft.hasRequiredFields ? nil : L10n.text("请填写名称和连接信息。")
                ToolUI.availability(nextButton, blocked: reason)
            }
        case .type, .check, .saved, .cohub: break
        }
    }

    private func footer() -> (leading: NSView?, buttons: [NSView]) {
        if busy {
            let message = cloudflare.deploying ? L10n.text("正在部署 Worker。首次构建容器镜像可能需要几分钟。")
                : pending == .probe ? L10n.text("正在检查…") : L10n.text("正在保存…")
            let label = SettingsControls.label(message, secondary: true)
            if cloudflare.deploying { label.setAccessibilityIdentifier("agent-runtime-deploy-progress") }
            return (label, [])
        }

        func button(_ title: String, _ id: String, enabled: Bool = true, primary: Bool = false,
                    _ action: @escaping (EnvironmentSetupController) -> Void) -> NSButton {
            environmentButton(title, id: id, enabled: enabled, key: primary ? "\r" : "") { [weak self] in
                if let self { action(self) }
            }
        }
        let last = button(L10n.text("上一步"), "agent-runtime-setup-back") { $0.back() }
        let cancel = cancel()
        switch step {
        case .type, .connection:
            let next: NSButton
            if isDeployConnection {
                next = button(L10n.text("部署并添加"), "agent-runtime-deploy", primary: true) { controller in
                    controller.cloudflare.deploy(runtimeID: controller.draft.id, refresh: controller.refreshAction) {
                        [weak controller] in controller?.finish($0)
                    }
                }
            } else {
                next = button(L10n.text("下一步"), "agent-runtime-setup-next", primary: true) { $0.advance() }
            }
            nextButton = next
            return (step == .type ? nil : last, [cancel, next])
        case .check:
            let probe = button(report == nil && probeProblem == nil ? L10n.text("检测环境") : L10n.text("重新检测"),
                               "agent-runtime-setup-probe", enabled: !store.isPerforming(.probeRuntime) && !store.isShuttingDown, primary: !canSave) { $0.probe() }
            let save = button(probeSucceeded ? L10n.text("保存") : L10n.text("仍然保存"), "agent-runtime-save",
                              enabled: !store.isUpdatingAgents, primary: probeSucceeded) { $0.save() }
            if probeFailed {
                let edit = button(L10n.text("修改连接"), "agent-runtime-setup-edit-connection", primary: true) { $0.back() }
                return (save, [cancel, probe, edit])
            }
            return (last, canSave ? [cancel, probe, save] : [cancel, probe])
        case .saved:
            return (button(L10n.text("添加代理…"), "agent-runtime-setup-add-harness", enabled: harnessReady) {
                if let id = $0.review?.id { $0.openHarness(environment: id) }
            }, [button(L10n.text("完成"), "agent-runtime-setup-finish", primary: true) { $0.dismissSheet() }])
        case .cohub:
            return (last, [cancel, button(L10n.text("添加 Cohub 账号…"), "agent-runtime-setup-add-cohub") {
                $0.openHarness(environment: "local", type: .cohub)
            }, button(L10n.text("完成"), "agent-runtime-setup-finish", primary: true) { $0.dismissSheet() }])
        }
    }

    private func openHarness(environment: String, type: RuntimeKind? = nil) {
        let controller = RuntimeEditorController(store: store, instance: nil, startingEnvironmentID: environment,
                                                 startingType: type, continuesWithAuthentication: type == .cohub)
        controller.onDismiss = { [weak self] in self?.dismissSheet() }
        showChild(controller)
    }
}
