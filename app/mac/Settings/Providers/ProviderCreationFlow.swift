import AppKit
import VeluneBindings

@MainActor final class ProviderCreationFlow {
    typealias CheckConnection = @MainActor (URL) async -> String?
    private enum Stage { case connection, models, complete }

    let back: () -> Void
    let providerID = UUID().uuidString.lowercased()
    private let showProvider: (String) -> Void
    private let checkConnection: CheckConnection
    private var stage = Stage.connection
    private var subscription: SubscriptionModelsController?
    private let readSubscription: SubscriptionModelsController.Read?
    private weak var editor: ProviderEditorController?
    private weak var modelView: NSView?
    private weak var modelDetail: NSView?
    private var checking = false
    private(set) var isSaving = false
    private var checkedAddress: URL?
    private var failedAddress: URL?
    private var problem: String?
    private var saved: ProviderSummary?
    private let body = NSView()
    private let heading = ToolUI.heading("")
    private let status = ToolUI.label("", secondary: true, lines: 2)
    private lazy var previous = ToolButton(L10n.text("上一步"), key: "\u{1b}") { [weak self] in self?.goBack() }
    private lazy var skip = ToolButton(L10n.text("跳过连通性检查")) { [weak self] in self?.showModels() }
    private lazy var primary = ToolButton("", key: "\r") { [weak self] in self?.advance() }
    private lazy var cancel = ToolButton(L10n.text("取消")) { [weak self] in self?.editor?.close() }

    init(back: @escaping () -> Void, showProvider: @escaping (String) -> Void,
         checkConnection: CheckConnection? = nil, readSubscription: SubscriptionModelsController.Read? = nil) {
        self.readSubscription = readSubscription
        self.back = back
        self.showProvider = showProvider
        self.checkConnection = checkConnection ?? Self.checkHTTPConnection
    }

    var showsModels: Bool { stage == .models }

    func makeView(editor: ProviderEditorController, models: NSView, modelDetail: NSView) -> NSView {
        self.editor = editor
        modelView = models
        self.modelDetail = modelDetail
        let footer = ToolUI.column([status, ToolUI.row(previous, skip, NSView(), cancel, primary)])
        for row in footer.arrangedSubviews { ToolUI.width(row, in: footer) }
        let page = ProviderSettingsLayout.page(body, header: heading, footer: footer)
        installPage()
        return page
    }

    private func installPage() {
        guard let editor else { return }
        body.subviews.forEach { $0.removeFromSuperview() }
        editor.detail.removeFromSuperview()
        switch stage {
        case .connection:
            heading.stringValue = L10n.text("连接与认证")
            ToolUI.pin(editor.detail, in: body)
        case .models:
            if let subscription {
                heading.stringValue = L10n.text("选择订阅模型")
                ToolUI.pin(subscription.view, in: body)
            } else if let modelView, let modelDetail {
                heading.stringValue = L10n.text("配置模型")
                ToolUI.pin(editor.detail, in: modelDetail)
                ToolUI.pin(modelView, in: body)
            }
        case .complete:
            heading.stringValue = L10n.text("提供商已创建")
            if let saved { showReceipt(saved, in: body) }
        }
        update()
    }

    func update() {
        guard let editor else { return }
        let address = editor.connectionURL
        if failedAddress != address, stage == .connection { problem = nil; failedAddress = nil }
        let probe = editor.usesHTTP && editor.store.transport?.isRemote != true && address != checkedAddress
        let reason: String?
        switch stage {
        case .connection:
            primary.title = probe ? (failedAddress == nil ? L10n.text("检查并继续") : L10n.text("重试检查")) : L10n.text("继续")
            reason = checking ? L10n.text("正在检查服务连接…") : editor.connectionValidationMessage
            status.stringValue = reason ?? problem ?? (probe ? L10n.text("连接检查只确认服务是否可达，认证在登录或首次使用时验证。") : "")
        case .models:
            primary.title = L10n.text("创建提供商")
            if let subscription, !subscription.canAdd {
                reason = L10n.text("请选择模型。")
                status.stringValue = subscription.summary
            } else {
                reason = editor.saveUnavailableReason
                status.stringValue = reason ?? problem ?? subscription?.summary ?? ""
            }
        case .complete:
            primary.title = L10n.text("完成")
            reason = nil
            status.stringValue = ""
            if let saved, let current = editor.store.providers.first(where: { $0.id == saved.id }), current != saved {
                self.saved = current
                showReceipt(current, in: body)
            }
        }
        previous.isHidden = stage == .complete
        previous.isEnabled = !checking && !isSaving
        cancel.isHidden = stage == .complete
        cancel.isEnabled = !isSaving
        skip.isHidden = stage != .connection || failedAddress == nil || checking || reason != nil
        status.isHidden = status.stringValue.isEmpty
        status.toolTip = status.stringValue
        primary.showFeedback(isSaving ? .reading : .idle)
        ProviderSettingsLayout.disabled(primary, when: reason)
    }

    private func goBack() {
        guard !checking, !isSaving else { return }
        switch stage {
        case .connection: back()
        case .models:
            stage = .connection
            problem = nil
            installPage()
            editor?.selectCreationPage(models: false)
        case .complete: break
        }
    }

    private func advance() {
        guard let editor, primary.isEnabled else { return }
        switch stage {
        case .connection:
            guard editor.usesHTTP, editor.store.transport?.isRemote != true,
                  let address = editor.connectionURL, address != checkedAddress else { showModels(); return }
            checking = true
            update()
            Task { [weak self] in
                guard let self else { return }
                let issue = await checkConnection(address)
                checking = false
                guard let editor = self.editor, editor.connectionURL == address, editor.connectionValidationMessage == nil else {
                    update()
                    return
                }
                if let issue { failedAddress = address; problem = issue; update() }
                else { checkedAddress = address; showModels() }
            }
        case .models:
            if let subscription {
                guard subscription.canAdd, subscription.source == editor.catalogSource else { return }
                editor.models = subscription.drafts
            }
            editor.commit()
        case .complete: editor.close()
        }
    }

    private func showModels() {
        guard !checking, let editor, editor.connectionValidationMessage == nil else { return }
        if let source = editor.catalogSource, subscription?.source != source {
            subscription?.removeFromParent()
            let catalog = SubscriptionModelsController(store: editor.store, source: source, read: readSubscription)
            catalog.selectionChanged = { [weak self] in self?.update() }
            editor.addChild(catalog)
            subscription = catalog
            editor.models = []
        }
        stage = .models
        failedAddress = nil
        problem = nil
        installPage()
        if subscription == nil { editor.selectCreationPage(models: true) }
    }

    func beginSave() {
        isSaving = true
        if let subscription { subscription.isSaving = true }
        else { editor?.freezeCreationForm(true) }
        problem = nil
        update()
    }

    func saveFailed(_ error: Error) {
        isSaving = false
        if let subscription { subscription.isSaving = false }
        else { editor?.freezeCreationForm(false) }
        problem = L10n.diagnostic(error.localizedDescription)
        editor?.updateSave()
    }

    func didSave(_ provider: ProviderSummary) {
        isSaving = false
        if let subscription { subscription.isSaving = false }
        else { editor?.freezeCreationForm(false) }
        saved = provider
        stage = .complete
        installPage()
    }

    private func showReceipt(_ provider: ProviderSummary, in container: NSView) {
        let form = SettingsFormView(grouped: true)
        form.section(provider.name)
        form.readOnlyValue(L10n.text("模型"), L10n.text("{value} 个模型", provider.models.count))
        if provider.authentication.awaitsSignIn {
            form.note(L10n.text("登录订阅账户后即可选择这些模型。"))
            form.add(ToolButton(L10n.text("登录…")) { [weak self] in self?.editor?.beginLogin(provider.id) })
        } else {
            form.note(provider.models.isEmpty ? L10n.text("在提供商设置中添加模型后即可在会话中选择。") : L10n.text("可以在会话中选择这些模型，或在提供商设置中继续配置。"))
        }
        if provider.composition.subscriptionTemplate != nil && !provider.authentication.awaitsSignIn && subscription == nil {
            form.add(ToolButton(L10n.text("从订阅添加…")) { [weak self] in
                guard let editor = self?.editor else { return }
                SettingsControls.sheet(in: editor.view.window, size: NSSize(width: 530, height: 460)) { dismiss in
                    ProviderEditorSessionController(store: editor.store, provider: provider, destination: .newModel, dismiss: dismiss)
                }
            })
        }
        form.add(ToolButton(L10n.text("查看提供商")) { [weak self] in
            self?.editor?.close()
            self?.showProvider(provider.id)
        })
        ProviderSettingsLayout.replace(container, with: form)
    }

    private static func checkHTTPConnection(_ url: URL) async -> String? {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 4
        configuration.timeoutIntervalForResource = 5
        configuration.httpShouldSetCookies = false
        configuration.urlCredentialStorage = nil
        let session = URLSession(configuration: configuration)
        defer { session.finishTasksAndInvalidate() }
        // The reachability probe does not need query parameters or provider credentials.
        var parts = URLComponents(url: url, resolvingAgainstBaseURL: false)
        parts?.query = nil
        guard let endpoint = parts?.url else { return L10n.text("请填写有效的服务地址。") }
        var request = URLRequest(url: endpoint)
        request.httpMethod = "HEAD"
        do {
            let (_, response) = try await session.data(for: request)
            guard response is HTTPURLResponse else { return L10n.text("服务未返回 HTTP 响应。请检查服务地址后重试。") }
            return nil
        } catch {
            return L10n.text("无法连接。请检查域名、TLS 和网关，部署完成后可重新检查。")
        }
    }
}
