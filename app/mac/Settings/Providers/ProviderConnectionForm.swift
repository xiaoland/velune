import AppKit
import VeluneBindings

extension ProviderEditorController {
    func connectionForm() -> SettingsFormView {
        let form = SettingsFormView(grouped: true)
        form.section(L10n.text("连接"))
        let name = textField(L10n.text("名称"), \.name, prompt: L10n.text("提供商名称"))
        firstField = name
        form.row(L10n.text("名称"), name)
        if usesSubscription {
            if !composition.usesACPSubscription {
                form.readOnlyValue(L10n.text("协议"), store.protocols.first { $0.id == protocolID }?.name ?? "")
            }
            if usesHTTP {
                form.readOnlyValue(L10n.text("服务地址"), endpoint)
            }
        } else {
            let protocols = store.protocols.filter { $0.supported || $0.id == protocolID }
            let initial = provider?.protocol ?? template?.protocol ?? protocolID
            weak var protocolNotice: NSTextField?
            let address = textField(L10n.text("服务地址"), \.endpoint)
            func describeEndpoint(_ id: ApiProtocol) {
                address.placeholderString = id == .messages ? "https://…" : "https://…/v1"
                address.toolTip = id == .messages ? L10n.text("Anthropic Messages 基础 URL，请求路径为 /v1/messages。") : L10n.text("提供商的协议服务基础 URL")
            }
            describeEndpoint(protocolID)
            form.row(L10n.text("协议"), SettingsControls.popup(L10n.text("协议"), options: protocols.map(\.name), selected: protocols.firstIndex { $0.id == protocolID } ?? -1) { [weak self] index in
                self?.protocolID = protocols[index].id
                describeEndpoint(protocols[index].id)
                protocolNotice?.isHidden = protocols[index].id == initial
            })
            if usesHTTP {
                form.row(L10n.text("服务地址"), address)
                protocolNotice = form.note(L10n.text("模型设置已保留，请核对新协议的服务地址。"))
                protocolNotice?.isHidden = protocolID == initial
            }
        }
        if !usesHTTP { appendExecutable(to: form) }
        if usesSubscription && !composition.usesACPSubscription {
            form.note(usesAPIKey ? L10n.text("请填写订阅的 API key。") : L10n.text("如需使用 API key，请另加 API 提供商。"))
        }
        appendAuthentication(to: form)

        if !composition.usesACPSubscription {
            let advanced = SettingsFormView()
            let codex = composition.requestProfile == .codexResponses
            if codex {
                advanced.row(L10n.text("Codex 客户端版本"), textField(L10n.text("Codex 客户端版本"), \.codexClientVersion, prompt: codexVersionPrompt))
                advanced.note(L10n.text("留空使用执行设备适配器支持的默认版本。"))
            }
            appendQuotaAuthentication(to: advanced)
            form.group()
            let section = form.disclosure(codex ? L10n.text("高级连接与额度查询") : L10n.text("额度查询"), content: advanced,
                                          expanded: connectionExpanded, summary: quotaSourceTitle(composition.quotaSource))
            section.onChange = { [weak self] in self?.connectionExpanded = $0 }
        }

        if usesHTTP && !usesSubscription && usesAPIKey && composition.requestProfile == .native {
            let billing = ToolButton(L10n.text("用量与账单…")) { [weak self] in
                guard let self, let saved = quotaAuthentication, let service = providerBillingService(endpoint: saved.endpoint) else { return }
                SettingsControls.sheet(in: view.window, size: NSSize(width: 620, height: 620)) { dismiss in
                    ProviderBillingController(store: self.store, providerID: saved.id, service: service, dismiss: dismiss)
                }
            }
            billingButton = billing
            form.add(billing)
        }
        if usesHTTP && !usesSubscription { appendCredits(to: form) }
        return form
    }

    private func clearButton() -> NSButton? {
        guard !composition.usesACPSubscription, providerID != nil, authentication.linkedLogin == nil, !linkedLoginChanged,
              !clearAuthentication, authentication.configured || editingAPIKey else { return nil }
        return ToolButton(authentication.configured ? L10n.text("清除认证") : L10n.text("暂不配置")) { [weak self] in
            guard let self else { return }
            clearAuthentication = true
            editingAPIKey = false
            showKey = false
            apiKey = ""
            originalAPIKey = nil
            renderDetail()
        }
    }

    private func appendAuthentication(to form: SettingsFormView) {
        form.section(composition.quotaSource == .arkCodingUsage ? L10n.text("模型认证") : L10n.text("认证"), trailing: clearButton())
        let method = clearAuthentication ? L10n.text("尚未配置") : usesAPIKey ? "API key" : composition.subscriptionName ?? authentication.method.label
        if !editingAPIKey && !composition.usesACPSubscription { form.readOnlyValue(L10n.text("方式"), method) }
        if usesClaudeCLI && !clearAuthentication {
            let instances = claudeLoginRuntimes
            let values: [LinkedClaudeLogin?] = [nil, .userDefault] + instances.map { .runtime(instanceId: $0.id) }
            let names = [L10n.text("在 Velune 中登录新账户"), L10n.text("本机 Claude Code 登录")] + instances.map { L10n.text("代理「{value}」的登录", $0.name) }
            form.row(L10n.text("账户来源"), SettingsControls.popup(L10n.text("账户来源"), options: names, selected: values.firstIndex(of: linkedLogin) ?? 0) { [weak self] index in
                self?.linkedLogin = values[index]
                self?.renderDetail()
            })
        }
        if usesDevinCLI {
            form.note(L10n.text("沿用 Devin CLI 登录。首次使用请在执行环境中运行 devin auth login。"))
        } else if composition.usesACPSubscription {
            form.note(L10n.text("使用所选执行环境中已有的 agy 登录。请先在该环境中登录 agy。"))
        } else if editingAPIKey {
            let key = NSView()
            installKeyField(in: key)
            form.row("API key", key)
            if authentication.method == .apiKey && (originalAPIKey == nil || apiKeyReadFeedback.phase != .idle) && !clearAuthentication {
                let read = ToolButton(L10n.text("读取 API key")) { [weak self] in self?.readAPIKeyIfNeeded(manual: true) }
                read.observeFeedback(apiKeyReadFeedback)
                form.add(read)
                if let apiKeyReadFailure { form.warning(apiKeyReadFailure) }
            }
        } else if awaitsFirstSave {
            if let hint = composition.signInHint { form.note(hint) }
            if creation == nil {
                let login = ToolButton(L10n.text("保存并登录…")) { [weak self] in self?.commit(signingIn: true) }
                loginButton = login
                form.add(login)
            }
        } else if linkedLoginChanged {
            if linkedLogin == nil {
                form.note(L10n.text("保存后在 Velune 中登录新的 Claude 账户。"))
            } else {
                form.note(L10n.text("保存后沿用此账户，由 Claude Code 保存和续期凭据。请先在 Claude Code 中登录。"))
                if authentication.linkedLogin == nil && authentication.configured { form.note(L10n.text("保存时退出此提供商在 Velune 中的独立登录。")) }
            }
        } else if !clearAuthentication {
            if authentication.method == .oAuth {
                form.readOnlyValue(L10n.text("状态"), authentication.configured ? L10n.text("已登录") : L10n.text("需要登录"))
                if let label = authentication.accountLabel { form.readOnlyValue(L10n.text("账户"), "…\(label)") }
            }
            if let providerID, let action = authentication.loginAction {
                let login = ToolButton(L10n.text(action.label)) { [weak self] in self?.beginLogin(providerID) }
                loginButton = login
                form.add(login)
            }
            if let providerID, let action = authentication.actions.first(where: { $0.id == "inspect" }) {
                form.add(ToolButton(L10n.text(action.label)) { [weak self] in
                    guard let self, !(store.isUpdatingProviders || store.isSubmittingProviderLogin || store.authenticationRunning) else { return }
                    store.inspectAuthentication(providerID)
                })
            }
            if let providerID, authentication.configured, authentication.actions.contains(where: { $0.id == "logout" }) {
                form.add(ToolButton(L10n.text("退出登录…")) { [weak self] in self?.confirmLogout(providerID) })
            }
        }
        if !editingAPIKey && (!usesSubscription || usesAPIKey) {
            form.add(ToolButton(L10n.text("使用 API key…")) { [weak self] in
                guard let self else { return }
                editingAPIKey = true
                clearAuthentication = true
                if !usesAPIKey { composition = ProviderComposition() }
                apiKey = ""
                renderDetail()
            })
        }
        if usesSubscription, let disclosure = authentication.disclosure ?? template?.disclosure {
            if usesDevinCLI { form.note(L10n.text(disclosure.detail)) }
            else { ProviderSettingsLayout.disclosure(disclosure, in: form) }
        }
        if let provenance = authentication.provenance, providerID != nil, !usesDevinCLI {
            let details = SettingsFormView()
            details.note(L10n.diagnostic(provenance.displayName))
            form.disclosure(L10n.text("来源详情"), content: details)
        }
    }

    private func installKeyField(in container: NSView) {
        let field = SettingsControls.field("API key", value: apiKey, prompt: L10n.text("输入 API key"), secure: !showKey) { [weak self] text in
            self?.apiKey = text
            self?.updateSave()
        }
        let toggle = ToolButton("") { [weak self, weak container] in
            guard let self, let container else { return }
            showKey.toggle()
            installKeyField(in: container)
        }
        toggle.isBordered = false
        toggle.image = NSImage(systemSymbolName: showKey ? "eye.slash" : "eye", accessibilityDescription: nil)
        toggle.toolTip = showKey ? L10n.text("隐藏 API key") : L10n.text("显示 API key")
        toggle.setAccessibilityLabel(toggle.toolTip)
        container.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(ToolUI.row(field, toggle), in: container)
    }

    private func appendQuotaAuthentication(to form: SettingsFormView) {
        let sources = providerQuotaSources(executionBackend: composition.executionBackend, authenticationSource: composition.authenticationSource)
        form.row(L10n.text("额度查询来源"), SettingsControls.popup(L10n.text("额度查询来源"), options: sources.map(quotaSourceTitle), selected: sources.firstIndex(of: composition.quotaSource) ?? -1) { [weak self] index in
            guard let self else { return }
            composition.quotaSource = sources[index]
            rebuildList()
            renderDetail()
        })
        if composition.quotaSource == .arkCodingUsage {
            form.section(L10n.text("额度查询认证"))
            let saved = quotaAuthentication?.quotaAuthentication
            let status = clearingQuotaAuthentication ? L10n.text("保存后清除") : saved?.configured == true ?
                (saved?.bindingConfirmed == true ? L10n.text("已由用户确认关联") : L10n.text("需要重新确认关联")) : L10n.text("尚未配置")
            form.readOnlyValue(L10n.text("状态"), status)
            form.row("AccessKey ID", textField("AccessKey ID", \.quotaAccessKeyID))
            form.row("SecretAccessKey", SettingsControls.field("SecretAccessKey", value: quotaSecret, secure: true) { [weak self] value in
                self?.quotaSecret = value
                self?.updateSave()
            })
            form.add(ToolToggle(L10n.text("确认是当前模型 Key 的个人 Coding Plan"), checked: quotaConfirmed) { [weak self] in self?.quotaConfirmed = $0 })
            if saved?.configured == true, !clearingQuotaAuthentication {
                form.add(ToolButton(L10n.text("清除额度查询认证")) { [weak self] in
                    guard let self else { return }
                    clearingQuotaAuthentication = true
                    quotaAccessKeyID = ""
                    quotaSecret = ""
                    quotaConfirmed = false
                    renderDetail()
                })
            }
            form.note(L10n.text("AK/SK 仅用于额度查询，留空保留。更改模型 Key 后需重新确认关联，有上限且未确认时会暂停派发。"))
        } else {
            form.note(L10n.text("查询来源独立于模型协议，需使用对应的服务地址和认证。保存后生效。"))
        }
    }

    private func appendExecutable(to form: SettingsFormView) {
        let field = ProviderSettingsLayout.field(cliName, composition.cliBinary ?? "", prompt: L10n.text("可执行文件的绝对路径")) { [weak self] value in
            self?.composition.cliBinary = value
            self?.updateSave()
        }
        executableField = field
        let choices = ToolPicker([], selected: -1) { [weak self] index in
            guard let self, index > 0 else { return }
            composition.cliBinary = executableCandidates[index - 1]
            field.stringValue = executableCandidates[index - 1]
            executablePicker?.selectItem(at: 0)
            updateSave()
        }
        choices.setAccessibilityLabel(L10n.text("选择已发现的程序"))
        choices.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        choices.widthAnchor.constraint(lessThanOrEqualToConstant: 80).isActive = true
        executablePicker = choices
        let browse = ToolButton(L10n.text("选择…")) { [weak self] in
            guard let self, let window = view.window, window.isVisible, NSApp.activationPolicy() != .prohibited else { return }
            let panel = NSOpenPanel()
            panel.canChooseFiles = true
            panel.canChooseDirectories = false
            panel.beginSheetModal(for: window) { [weak self] response in
                guard let self, response == .OK, let url = panel.url else { return }
                composition.cliBinary = url.path
                field.stringValue = url.path
                updateSave()
            }
        }
        browse.isHidden = !canDiscoverExecutables
        updateExecutableChoices()
        if composition.usesACPSubscription {
            form.row(L10n.text("SSH 目标"), ProviderSettingsLayout.field(L10n.text("SSH 目标"), composition.cliSSHDestination ?? "", prompt: L10n.text("user@host 或 SSH 别名")) { [weak self] value in
                guard let self else { return }
                let wasLocal = canDiscoverExecutables
                composition.cliSSHDestination = value
                browse.isHidden = !canDiscoverExecutables
                updateExecutableChoices()
                if !wasLocal && canDiscoverExecutables { discoverExecutables() }
                updateSave()
            })
            form.note(L10n.text("留空时在提供商所在设备执行。程序路径填写所选设备上的绝对路径。"))
        }
        form.row(cliName, ToolUI.row(field, choices, browse, spacing: 4))
    }

    private func updateExecutableChoices() {
        executablePicker?.replace([L10n.text("已发现")] + executableCandidates, selected: 0)
        executablePicker?.isHidden = !canDiscoverExecutables || executableCandidates.isEmpty
    }

    func discoverExecutables() {
        guard canDiscoverExecutables, let executableCommand else { return }
        MacExecutableDiscovery.candidates(command: executableCommand) { [weak self] paths in
            guard let self, canDiscoverExecutables else { return }
            executableCandidates = paths
            if cliBinary?.isEmpty == true, let first = paths.first {
                composition.cliBinary = first
                executableField?.stringValue = first
            }
            updateExecutableChoices()
            updateSave()
        }
    }

    private func confirmLogout(_ id: String) {
        guard !(store.isUpdatingProviders || store.isSubmittingProviderLogin || store.authenticationRunning) else { return }
        ToolUI.confirm(in: view.window, title: L10n.text("退出「{value}」的登录？", name),
            detail: L10n.text("重新登录前路由会跳过此提供商。终端中的 Claude Code 登录和其他提供商仍可使用。"),
            action: L10n.text("退出登录"), destructive: true) { [weak self] in self?.store.logoutAuthentication(id) }
    }

    private func textField(_ title: String, _ key: ReferenceWritableKeyPath<ProviderEditorController, String>, prompt: String = "") -> ToolField {
        ProviderSettingsLayout.field(title, self[keyPath: key], prompt: prompt) { [weak self] value in
            self?[keyPath: key] = value
            self?.updateSave()
        }
    }

    private func quotaSourceTitle(_ source: ProviderQuotaSource) -> String {
        switch source {
        case .none: L10n.text("不查询")
        case .kimiUsage: L10n.text("Kimi Coding 额度")
        case .arkCodingUsage: L10n.text("ARK Coding 额度")
        case .apiAccount: L10n.text("官方 API 账户额度")
        case .codexUsage: L10n.text("Codex 订阅额度")
        case .claudeCliUsage: L10n.text("Claude Code 订阅额度")
        case .devinCliUsage: L10n.text("Devin 订阅额度")
        case .antigravityCliUsage: L10n.text("Antigravity 订阅额度")
        }
    }
}
