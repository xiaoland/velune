import AppKit
import VeluneBindings

extension ProviderEditorController {
    var configurationBusyReason: String? {
        if store.isUpdatingProviders || store.isSubmittingProviderLogin || store.authenticationRunning || creation?.isSaving == true {
            return L10n.text("正在处理配置。")
        }
        return nil
    }
    var saveUnavailableReason: String? { configurationBusyReason ?? validationMessage }

    var providerID: String? { provider?.id ?? savedID }
    var authentication: ProviderAuthenticationDescription {
        if editApplication != nil, savedID == nil {
            return provider?.authentication ?? .unconfigured
        }
        return store.providers.first { $0.id == providerID }?.authentication ?? provider?.authentication ?? .unconfigured
    }
    /// A subscription composition fixes the protocol and how the provider is reached.
    var usesSubscription: Bool { composition.subscriptionName != nil }
    /// OAuth subscriptions sign in once saved, unless they use an existing login.
    var awaitsFirstSave: Bool { providerID == nil && composition.signInHint != nil && linkedLogin == nil }
    var usesAPIKey: Bool { composition.authenticationSource == .apiKey }
    var usesClaudeCLI: Bool { if case .claudeCli = composition.executionBackend { return true }; return false }
    var usesDevinCLI: Bool { if case .devinCli = composition.executionBackend { return true }; return false }
    /// The account source differs from the saved one; the saved status no longer applies.
    var linkedLoginChanged: Bool { usesClaudeCLI && linkedLogin != authentication.linkedLogin }
    /// Local Claude Code runtimes whose own login a provider can use.
    var claudeLoginRuntimes: [RuntimeInstance] {
        store.runtimeInstances.filter { instance in
            instance.typeId == .claudeCode && store.location(ofAgent: instance.id) == .local && (instance.settings["agentDir"].map { ($0 as NSString).isAbsolutePath } ?? false)
                || linkedLogin == .runtime(instanceId: instance.id)
        }
    }
    /// The command a CLI backend runs, from the template the composition comes from.
    var executableCommand: String? { template?.executableCommand ?? composition.subscriptionTemplate?.executableCommand }
    var cliName: String {
        switch composition.executionBackend {
        case .devinCli: "Devin CLI"
        case .antigravityCli: "Antigravity CLI"
        case .claudeCli: "Claude Code"
        case .http: ""
        }
    }
    var sshDestination: String? {
        guard let value = composition.cliSSHDestination?.trimmingCharacters(in: .whitespacesAndNewlines), !value.isEmpty else { return nil }
        return value
    }
    var canDiscoverExecutables: Bool {
        executableCommand != nil && sshDestination == nil && store.transport?.isRemote != true
    }
    var usesHTTP: Bool { if case .http = composition.executionBackend { return true }; return false }
    var codexVersionPrompt: String {
        store.transport?.isRemote == true ? L10n.text("自动（留空）") : L10n.text("自动（{value}）", defaultCodexClientVersion())
    }
    var showsQuota: Bool { usesSubscription || composition.quotaSource != .none || !quotaLimits.isEmpty || (providerID.flatMap { store.providerQuotas[$0] }.map { $0.freshness != .unsupported } ?? false) }
    var modelIndex: Int? { guard case .model(let id) = selection else { return nil }; return models.firstIndex { $0.id == id } }
    func modelAutoCompactionTarget(_ draft: ProviderModelDraft) -> ModelAutoCompactionTarget? {
        guard let providerID,
              let model = store.providers.first(where: { $0.id == providerID })?.models.first(where: { $0.recordKey == draft.recordKey }) else { return nil }
        return ModelAutoCompactionTarget.managed(model.recordKey, title: model.displayName, in: store)
    }
    var cliBinary: String? { composition.cliBinary?.trimmingCharacters(in: .whitespacesAndNewlines) }
    var subscriptionTarget: ExecutionBackend? {
        guard composition.usesACPSubscription else { return nil }
        return normalizedBackend
    }
    var normalizedBackend: ExecutionBackend {
        var saving = composition
        saving.cliBinary = cliBinary
        saving.cliSSHDestination = sshDestination
        return saving.executionBackend
    }
    var validCLI: Bool {
        guard let cliBinary else { return true }
        guard composition.usesACPSubscription else { return (cliBinary as NSString).isAbsolutePath }
        guard !cliBinary.isEmpty, cliBinary.rangeOfCharacter(from: .controlCharacters) == nil else { return false }
        guard let sshDestination else {
            // The selected device validates its own local path syntax.
            return store.transport?.isRemote == true || cliBinary.hasPrefix("/")
        }
        let parts = sshDestination.split(separator: "@", omittingEmptySubsequences: false)
        return cliBinary.hasPrefix("/") && parts.count <= 2
            && parts.allSatisfy { !$0.isEmpty && !$0.hasPrefix("-") }
            && sshDestination.rangeOfCharacter(from: CharacterSet.whitespacesAndNewlines.union(.controlCharacters).union(CharacterSet(charactersIn: "/\\"))) == nil
    }
    var connectionURL: URL? {
        let address = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let parts = URLComponents(string: address), let scheme = parts.scheme?.lowercased(),
              ["http", "https"].contains(scheme), let host = parts.host, !host.isEmpty,
              parts.user == nil, parts.password == nil, parts.fragment == nil else { return nil }
        return parts.url
    }
    var connectionValidationMessage: String? {
        if name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return L10n.text("请填写提供商名称。") }
        if usesHTTP, creation == nil ? URL(string: endpoint)?.host == nil : connectionURL == nil { return L10n.text("请填写有效的服务地址。") }
        if !validCLI { return L10n.text("请检查执行目标和 {value} 路径。", cliName) }
        if !quotaCredentialsValid { return L10n.text("请在额度查询中同时填写 AccessKey ID 和 SecretAccessKey。") }
        if editingAPIKey {
            if apiKey.isEmpty { return selection == .connection ? L10n.text("请填写 API key。") : L10n.text("请在「连接与认证」中填写 API key。") }
            if originalAPIKey == nil, authentication.method == .apiKey, !clearAuthentication { return L10n.text("请先读取已有的 API key。") }
        }
        return nil
    }
    var validationMessage: String? {
        if let connectionValidationMessage { return connectionValidationMessage }
        if addition?.canAdd == false { return L10n.text("请选择模型。") }
        if let model = models.first(where: { !$0.valid }) {
            if model.providerModelID.isEmpty { return L10n.text("请填写「{value}」的模型 ID。", model.displayName) }
            return model.validTokens ? L10n.text("请检查「{value}」的请求参数。", model.displayName) : L10n.text("请检查「{value}」的 Token 上限。", model.displayName)
        }
        return budget.resolve(models).error
    }
    var quotaCredentialsValid: Bool { (quotaAccessKeyID.isEmpty && quotaSecret.isEmpty) || (!quotaAccessKeyID.isEmpty && !quotaSecret.isEmpty) }
    var quotaAuthentication: ProviderSummary? { store.providers.first { $0.id == providerID } ?? provider }

    func readAPIKeyIfNeeded(manual: Bool = false) {
        guard let providerID, authentication.method == .apiKey, manual || !attemptedKeyRead,
              !clearAuthentication, !store.isPerforming(.readAPIKey), apiKeyReadFeedback.phase != .reading else { return }
        attemptedKeyRead = true
        apiKeyReadFailure = nil
        apiKeyReadFeedback.begin()
        store.readProviderAPIKey(providerID) { [weak self] result in
            guard let self else { return }
            if clearAuthentication {
                apiKeyReadFeedback.reset()
                return
            }
            switch result {
            case .success(let value):
                originalAPIKey = value
                apiKey = value
                editingAPIKey = true
                apiKeyReadFeedback.finish(succeeded: true)
            case .failure(let error):
                apiKeyReadFailure = AppProblem.failure(error, source: L10n.text("读取 API key")).localizedDetail
                apiKeyReadFeedback.finish(succeeded: false)
            }
            if selection == .connection { renderDetail() }
        }
    }

    /// Saves; `signingIn` keeps the editor open on the saved provider and starts its login.
    /// API-key subscriptions save the entered key without changing their protocol composition.
    func commit(signingIn: Bool = false) {
        guard creation?.isSaving != true, saveFeedback.phase != .reading, configurationBusyReason == nil,
              view.window?.makeFirstResponder(nil) != false,
              saveUnavailableReason == nil, !reviewChangesBeforeSave(signingIn: signingIn) else { return }
        let edit: AuthenticationEdit
        if composition.usesACPSubscription { edit = .keep }
        else if editingAPIKey && apiKey != originalAPIKey { edit = .setApiKey(value: apiKey) }
        else if clearAuthentication { edit = .clear }
        else if linkedLoginChanged { edit = linkedLogin.map(AuthenticationEdit.useClaudeCodeLogin) ?? .clear }
        else { edit = .keep }
        let quotaEdit: QuotaAuthenticationEdit? = clearingQuotaAuthentication ? .clear : !quotaAccessKeyID.isEmpty && !quotaSecret.isEmpty ? .setAccessKey(accessKeyId: quotaAccessKeyID, secretAccessKey: quotaSecret, confirmed: quotaConfirmed) : quotaConfirmed ? .confirmBinding : nil
        let existing = Set(store.providers.map(\.id))
        let version = codexClientVersion.trimmingCharacters(in: .whitespacesAndNewlines)
        let enabled = providerID.flatMap { id in store.providers.first(where: { $0.id == id })?.enabled } ?? provider?.enabled ?? true
        let draft = ProviderDraft(
            id: providerID ?? creation?.providerID ?? "", name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            protocol: protocolID, endpoint: usesHTTP ? endpoint.trimmingCharacters(in: .whitespacesAndNewlines) : "",
            executionBackend: normalizedBackend, requestProfile: composition.requestProfile,
            authenticationSource: composition.authenticationSource, quotaSource: composition.quotaSource,
            models: models.map(\.definition), budget: budget.resolve(models).value, quotaLimits: quotaLimits,
            codexClientVersion: composition.requestProfile == .codexResponses && !version.isEmpty ? version : nil,
            enabled: enabled
        )
        saveFailure = nil
        if let creation {
            creation.beginSave()
        } else {
            savesBeforeLogin = signingIn
            saveFeedback.begin()
            updateSave()
        }
        store.saveProvider(draft, authenticationEdit: edit, quotaAuthenticationEdit: quotaEdit,
                           editor: editApplication, gatewayID: editGateway, onFailure: { [weak self] error in
            guard let self else { return }
            if let creation {
                creation.saveFailed(error)
                return
            }
            saveFailure = AppProblem.failure(error, source: L10n.text("保存")).localizedDetail
            saveFeedback.finish(succeeded: false)
            updateSave()
        }) { [weak self] in
            guard let self else { return }
            saveFeedback.reset()
            reviewedRemovals.removeAll()
            apiKey = ""; originalAPIKey = nil; quotaAccessKeyID = ""; quotaSecret = ""
            if let creation, let saved = store.providers.first(where: { $0.id == draft.id }) {
                savedID = saved.id
                creation.didSave(saved)
                return
            }
            guard signingIn, let saved = store.providers.first(where: { $0.id == self.providerID }) ?? store.providers.first(where: { !existing.contains($0.id) }) else { close(); return }
            // Later saves keep the new authentication and the models' assigned keys.
            savedID = saved.id; clearAuthentication = false; editingAPIKey = false; composition = saved.composition; linkedLogin = saved.authentication.linkedLogin
            codexClientVersion = saved.codexClientVersion ?? ""
            models = saved.models.map(ProviderModelDraft.init); selection = .connection
            rebuildList()
            renderDetail()
            beginLogin(saved.id)
        }
    }
}
