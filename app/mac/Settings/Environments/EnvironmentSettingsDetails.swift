import AppKit
import VeluneBindings

extension EnvironmentSettingsController {
    func addDetails(_ runtime: AgentRuntimeSummary, to form: SettingsFormView) {
        let view = configuration.flatMap { try? $0.get() }
        let descriptor = crossCatalog.value?.runtimeDescriptors.first { $0.runtimeId == runtime.id }
        let pending = pendingIDs.contains(runtime.id)
        var actions: [NSView] = []
        let state = runtime.health?.lifecycleState
        let power = SettingsControls.actionMenu(L10n.text("运行控制"), symbol: "power.circle")
        power.setAccessibilityIdentifier("agent-runtime-power")
        let blocked = pending ? L10n.text("正在处理此运行环境。") : state == .starting ? L10n.text("正在启动此运行环境。") : nil
        let disabled = !runtime.enabled ? L10n.text("此运行环境已停用。") : nil
        let lifecycleActions = EnvironmentHealth.lifecycleActions(for: runtime.capabilities)
        for action in lifecycleActions {
            let perform: () -> Void = { [weak self] in self?.control(runtime, action: action) }
            if (action == .start && (state == .stopped || state == .hibernated || state == nil))
                || (action == .stop && state == .running) {
                let button = environmentButton(action.runtimeTitle, id: "agent-runtime-primary-power", action: perform)
                ToolUI.availability(button, blocked: action == .stop ? blocked : disabled ?? blocked)
                actions.append(button)
            } else {
                power.menu?.command(action.runtimeTitle, perform)
            }
        }
        if power.numberOfItems > 1 {
            ToolUI.availability(power, blocked: disabled ?? blocked, help: L10n.text("运行控制"))
            actions.append(power)
        }
        if runtime.capabilities.processExecution && runtime.kind != .cohubRuntime {
            let command = environmentButton(L10n.text("运行命令…"), id: "agent-runtime-run-command") { [weak self] in
                guard let self, let descriptor, let catalog = crossCatalog.value else { return }
                let target = RuntimeCommandTarget(runtimeID: runtime.id, name: runtime.localizedName, lifecycle: descriptor.instanceLifecycle)
                openSheet(RuntimeCommandController(store: store, target: target, workspaces: catalog.workspaces), title: L10n.text("运行命令"))
            }
            let unavailable = crossCatalog.unavailableReason ?? L10n.text("此运行环境缺少实例信息。")
            ToolUI.availability(command, blocked: disabled ?? (descriptor == nil ? unavailable : nil))
            actions.append(command)
        }
        // With multiple routes the picker immediately below already names the active one.
        let group = catalog?.group
        let subtitle = (group?.paths.count ?? 0) > 1 ? nil : group?.subtitle ?? runtime.kind.runtimeTitle
        let identity = settingsIdentityHeading(group?.name ?? runtime.localizedName, subtitle: subtitle, style: form.style)
        identity.arrangedSubviews.first?.setAccessibilityIdentifier("agent-runtime-name")
        let enableToggle = SettingsSwitch(L10n.text("启用此运行环境"), value: runtime.enabled) { [weak self] enabled in
            self?.setEnabled(runtime, enabled)
        }
        enableToggle.setAccessibilityIdentifier("settings-environment-enabled")
        ToolUI.availability(enableToggle, blocked: runtime.builtIn ? L10n.text("内建运行环境无法停用。") : pending ? L10n.text("正在处理此运行环境。") : nil,
                            help: L10n.text("停用后不再连接、探测或用于新轮次。"))
        actions.insert(enableToggle, at: 0)
        if runtime.kind == .cohubRuntime { actions.append(harnessAction(runtime)) }
        if state != nil || pending {
            identity.addArrangedSubview(environmentStatus(state, pending: pending))
        }
        if actions.isEmpty {
            form.header(identity)
        } else {
            for action in actions.compactMap({ $0 as? NSButton }) { SettingsInspector.action(action) }
            form.header(environmentTitleRow(identity, actions: actions))
        }
        if let catalog { addRelatedAgents(catalog, runtime: runtime, to: form) }
        if runtime.kind == .cohubRuntime {
            form.note(L10n.text("代理由 Cohub 管理，导入后可在 Velune 中使用。"))
            return
        }

        addWorkspaces(runtime, spec: view?.runtime.spec, to: form)
        if EnvironmentHealth.supportsGovernance(runtime.capabilities) || descriptor != nil {
            form.section(L10n.text("运行设置"))
            if EnvironmentHealth.supportsGovernance(runtime.capabilities) {
                let waiting = view?.configurationReconciliation == .pending
                let choices = view?.runtime.environmentSettings.governanceOptions ?? []
                let summary: String
                if waiting { summary = L10n.text("待生效") }
                else if view == nil { summary = configurationPlaceholder }
                else if choices.isEmpty { summary = L10n.text("默认") }
                else { summary = choices.joined(separator: L10n.text("，")) }
                let compact: String?
                if !waiting && choices.count > 1 {
                    // Keep the configured size visible if the host has no live size to show below.
                    let size = runtime.health?.computeProfile?.runtimeSummary == nil
                        ? view?.runtime.environmentSettings.computeProfile?.runtimeSummary : nil
                    compact = size ?? L10n.text("{value} 项", choices.count)
                } else { compact = nil }
                let edit = environmentButton(L10n.text("编辑…"), id: "agent-runtime-governance") { [weak self] in
                    self?.openConfiguration(runtime, governance: true)
                }
                ToolUI.availability(edit, blocked: blocked)
                form.value(L10n.text("配置"), summary, displayValue: compact, actions: [edit])
            }
            addInstanceInfo(runtime, descriptor: descriptor, to: form)
        }
        let connection = catalog == nil ? form : SettingsFormView()
        if let catalog { addEnvironmentPaths(catalog, runtime: runtime, to: connection) }
        if !runtime.builtIn || runtime.capabilities.probeEnvironment || runtime.health != nil {
            if catalog == nil { connection.section(L10n.text("连接")) }
            addConnection(runtime, saved: view?.runtime, auth: view?.auth ?? runtime.auth, pending: pending, to: connection)
            addDiagnostics(runtime, to: connection)
        }
        if let catalog {
            let path = catalog.group?.paths.first { $0.key == catalog.key }
            let issue = path?.issue ?? errors[runtime.id] ?? runtime.health.flatMap {
                EnvironmentHealth.checks($0, kind: runtime.kind).firstIssue
            }
            let count = catalog.group?.paths.count ?? 0
            let summary = issue != nil ? L10n.text("需要处理") : (count > 1 ? L10n.text("{value} 条", count) : nil)
            addDisclosure(.connection, L10n.text("接入路径"), summary: summary, content: connection, to: form)
        }
    }

    private func probeButton(_ runtime: AgentRuntimeSummary, retry: Bool = false) -> NSButton? {
        guard runtime.capabilities.probeEnvironment else { return nil }
        let title = retry ? L10n.text("重新检测") : L10n.text("开始检测")
        let button = environmentButton(title, id: "agent-runtime-probe") { [weak self] in self?.probe(runtime) }
        button.controlSize = .small
        let feedback = probeFeedbackByRuntime[runtime.id] ?? ReloadFeedback()
        probeFeedbackByRuntime[runtime.id] = feedback
        button.observeFeedback(feedback)
        let blocked = !runtime.enabled ? L10n.text("此运行环境已停用。") : pendingIDs.contains(runtime.id) ? L10n.text("正在处理此运行环境。") : nil
        ToolUI.availability(button, blocked: blocked, help: L10n.text("检测运行环境"))
        return button
    }

    private func addInstanceInfo(_ runtime: AgentRuntimeSummary, descriptor: RuntimeLifecycleDescriptor?, to form: SettingsFormView) {
        if let descriptor {
            form.readOnlyValue(L10n.text("文件存储"), descriptor.storageCapability.storageSummary)
        }
        if let compute = runtime.health?.computeProfile?.runtimeSummary { form.value(L10n.text("当前规格"), compute) }
    }

    private func addDiagnostics(_ runtime: AgentRuntimeSummary, to form: SettingsFormView) {
        guard runtime.capabilities.probeEnvironment || runtime.health != nil || errors[runtime.id] != nil else { return }
        let issues = SettingsFormView()
        let summary = runtime.health.map { EnvironmentHealth.checks($0, kind: runtime.kind, in: issues, issuesOnly: true) }
        let error = errors[runtime.id]
        let issue = summary?.firstIssue ?? summary?.pendingConnection
        form.value(L10n.text("检测"), error == nil ? (summary?.title ?? L10n.text("尚未检测")) : L10n.text("读取失败"),
                   actions: [probeButton(runtime, retry: runtime.health != nil || error != nil)].compactMap { $0 })
        if let error { form.warning(error, id: "agent-runtime-error") }
        if let issue {
            issues.setAccessibilityIdentifier("agent-runtime-health-issue")
            issues.setAccessibilityLabel(issue)
            form.add(issues)
        }
    }

    @discardableResult
    func addDisclosure(_ key: DetailSection, _ title: String, summary: String? = nil, content: NSView,
                       trailing: NSView? = nil, to form: SettingsFormView) -> DisclosureSectionView {
        let row = form.disclosure(title, content: content, expanded: expanded.contains(key), summary: summary, trailing: trailing)
        switch key {
        case .connection: row.identify("environment-connection-details")
        case .workspace(let id):
            row.identify("agent-runtime-workspace-\(id)")
            row.summaryLineBreakMode = .byTruncatingMiddle
        }
        row.onChange = { [weak self] open in
            if open { self?.expanded.insert(key) }
            else { self?.expanded.remove(key) }
        }
        return row
    }

    private var configurationPlaceholder: String { configuration == nil ? L10n.text("正在读取…") : L10n.text("读取失败") }

    private func addConnection(_ runtime: AgentRuntimeSummary, saved: AgentRuntime?, auth: EnvironmentAuth, pending: Bool, to form: SettingsFormView) {
        if !runtime.builtIn {
            let open: () -> Void = { [weak self] in self?.openConfiguration(runtime, governance: false) }
            let blocked = pending ? L10n.text("正在处理此运行环境。") : nil
            if runtime.kind == .cloudflareSandbox {
                let link = sandboxConnection(saved, placeholder: configurationPlaceholder, blocked: blocked, edit: open)
                link.setAccessibilityIdentifier("agent-runtime-edit")
                form.add(link)
            } else {
                let edit = environmentButton(L10n.text("编辑…"), id: "agent-runtime-edit", action: open)
                edit.setAccessibilityLabel(L10n.text("编辑连接…"))
                ToolUI.availability(edit, blocked: blocked, help: L10n.text("编辑连接"))
                let title: String = if case .claudeCageLocal? = saved?.spec { L10n.text("程序路径") } else { L10n.text("地址") }
                form.value(title, saved?.spec.settingsConnectionValue ?? configurationPlaceholder, actions: [edit])
            }
        }
        // The full configuration can finish loading before the catalog refresh.
        var credentialRuntime = runtime
        credentialRuntime.auth = auth
        switch auth {
        case .missing:
            form.value(L10n.text("凭据"), L10n.text("未配置"), actions: [credentialButton(credentialRuntime, pending: pending)])
        case .unavailable(let cause):
            form.value(L10n.text("凭据"), L10n.text("不可用"), actions: [credentialButton(credentialRuntime, pending: pending)])
            let warning = form.warning(L10n.diagnostic(cause.message), id: "agent-runtime-auth-issue")
            warning.toolTip = "\(cause.phase) / \(cause.code)"
        case .configured:
            let link = SettingsLink(L10n.text("凭据"), value: L10n.text("已配置")) { [weak self, credentialRuntime] in
                self?.edit(.credential(credentialRuntime))
            }
            link.setAccessibilityIdentifier("agent-runtime-credential")
            ToolUI.availability(link, blocked: pending ? L10n.text("正在处理此运行环境。") : nil, help: L10n.text("管理凭据"))
            form.add(link)
        case .notApplicable: break
        }
        if case .failure(let error) = configuration {
            form.warning(AppProblem.failure(error).localizedDetail)
            form.add(environmentButton(L10n.text("重试"), enabled: !pending) { [weak self] in self?.readConfiguration() })
        }
    }

    private func credentialButton(_ runtime: AgentRuntimeSummary, pending: Bool) -> NSButton {
        let button = environmentButton(runtime.auth == .missing ? L10n.text("添加凭据…") : L10n.text("更换…"), id: "agent-runtime-credential") {
            [weak self] in self?.edit(.credential(runtime))
        }
        ToolUI.availability(button, blocked: pending ? L10n.text("正在处理此运行环境。") : nil)
        return button
    }

    private func harnessAction(_ runtime: AgentRuntimeSummary) -> NSButton {
        let action = environmentButton(L10n.text("导入代理…"), id: "agent-runtime-import-cohub-harness") { [weak self] in
            guard let self else { return }
            openSheet(HarnessImportController(store: store, startingEnvironmentID: runtime.id), title: L10n.text("导入代理"))
        }
        ToolUI.availability(action, blocked: !runtime.enabled ? L10n.text("此运行环境已停用。") : store.isUpdatingAgents ? L10n.text("正在更新代理配置。") : nil)
        return action
    }

    func openConfiguration(_ runtime: AgentRuntimeSummary, governance: Bool) {
        let id = runtime.id
        execute(.read, id: id, source: "读取运行环境配置", operation: {
            try $0.readAgentRuntime(runtimeId: id)
        }, completion: { [weak self] view in
            guard let self, selectedID == id else { return }
            edit(governance ? .governance(view.runtime, runtime.capabilities, view.configurationReconciliation) : .connection(view.runtime))
        })
    }

    private func edit(_ request: AgentRuntimeEditorRequest) {
        let editor = EnvironmentEditorController(store: store, request: request) { [weak self] _ in self?.readConfiguration() }
        openSheet(editor, title: request.title)
    }

    func probe(_ runtime: AgentRuntimeSummary, polling: Bool = false) {
        let id = runtime.id
        let key = "poll:runtime-health:" + id
        let feedback = polling ? nil : probeFeedbackByRuntime[id]
        guard !pendingIDs.contains(id), feedback?.phase != .reading else { return }
        feedback?.begin()
        execute(.read, id: id, source: "probeAgentRuntime", activityKey: polling ? key : nil, feedback: feedback,
                operation: { try $0.probeAgentRuntime(runtimeId: id) }, completion: { [weak self] report in
            guard let self else { return }
            store.clearActivityProblem(key)
            store.applyProbeReport(report)
            if runtime.health?.lifecycleState == .starting && report.health.connection == .available {
                store.refreshConversations()
            }
        })
    }

    func setEnabled(_ runtime: AgentRuntimeSummary, _ enabled: Bool) {
        let id = runtime.id
        execute(.write, id: id, source: enabled ? "启用运行环境" : "停用运行环境", operation: {
            var updated = try $0.readAgentRuntime(runtimeId: id).runtime
            updated.enabled = enabled
            return try $0.upsertAgentRuntime(runtime: updated)
        }, completion: { [weak self] update in
            guard let self else { return }
            store.applyRuntimeUpdate(update)
            store.refreshExecutionCatalog()
        })
    }

    private func control(_ runtime: AgentRuntimeSummary, action: RuntimeLifecycleAction) {
        let id = runtime.id
        let perform = { [weak self] in
            guard let self else { return }
            self.execute(.write, id: id, source: "控制运行环境", operation: {
                try $0.controlAgentRuntime(runtimeId: id, action: action)
            }, completion: self.store.applyProbeReport)
        }
        if runtime.kind == .claudeCage {
            ToolUI.confirm(in: view.window, title: action.runtimeTitle,
                           detail: L10n.text("这一操作可能会中断正在运行的 Cage 会话。"),
                           action: action.runtimeTitle,
                           destructive: true, perform: perform)
        } else {
            perform()
        }
    }

    func deletionAlert(_ runtime: AgentRuntimeSummary) -> (alert: NSAlert, canDelete: Bool) {
        let agents = references(to: runtime)
        if !agents.isEmpty {
            let alert = NSAlert()
            alert.alertStyle = .warning
            alert.messageText = L10n.text("运行环境仍有关联代理")
            alert.informativeText = L10n.text("请先在代理设置中改绑以下实例：{value}。",
                                            agents.map(\.name).joined(separator: L10n.text("、")))
            alert.addButton(withTitle: L10n.text("知道了"))
            return (alert, false)
        }
        if let catalog, let key = catalog.key, let group = catalog.group, group.paths.count > 1,
           let path = group.paths.first(where: { $0.key == key }) {
            return (ToolUI.confirmationAlert(title: L10n.text("移除接入路径？"),
                detail: L10n.text("移除「{value}」的连接配置和凭据。其他路径和目标中的环境 ID 将保留。", group.pathTitle(path)),
                action: L10n.text("移除"), destructive: true), true)
        }
        return (ToolUI.confirmationAlert(title: L10n.text("删除运行环境？"),
            detail: L10n.text("将从目录移除「{value}」及在 Velune 保存的环境凭据。", runtime.localizedName),
            action: L10n.text("删除"), destructive: true), true)
    }

    func confirmDeletion(_ runtime: AgentRuntimeSummary) {
        guard !runtime.builtIn, let window = view.window, window.isVisible,
              NSApp.activationPolicy() != .prohibited else { return }
        let (alert, canDelete) = deletionAlert(runtime)
        let id = runtime.id
        alert.beginSheetModal(for: window) { [weak self] result in
            guard canDelete, result == .alertSecondButtonReturn else { return }
            self?.execute(.write, id: id, source: "删除运行环境") { try $0.deleteAgentRuntime(runtimeId: id) }
        }
    }

    private func execute<T: Sendable>(_ access: CatalogAccess, id: String, source: String, activityKey: String? = nil,
                                      feedback: ReloadFeedback? = nil, operation: @escaping @Sendable (VeluneApplication) throws -> T,
                                      completion: @escaping (T) -> Void = { _ in }) {
        guard !pendingIDs.contains(id) else { return }
        pendingIDs.insert(id)
        errors[id] = nil
        updateSelection()
        renderDetail()
        store.catalogOperation(access, source: source, operation: operation) { [weak self] result in
            guard let self else { return }
            pendingIDs.remove(id)
            feedback?.finish(succeeded: (try? result.get()) != nil)
            switch result {
            case .success(let value): completion(value)
            case .failure(let error):
                errors[id] = store.recordProblem(error, source: source, activityKey: activityKey, presentWindow: false)?.localizedDetail
            }
            updateSelection()
            renderDetail()
        }
    }
}
