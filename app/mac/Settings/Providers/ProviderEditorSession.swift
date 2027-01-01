import AppKit
import VeluneBindings

/// Holds the remote snapshot and its frozen revision for the life of the sheet.
@MainActor final class ProviderEditorSessionController: NSViewController {
    private let store: DeviceStore
    private let provider: ProviderSummary?
    private let template: ProviderTemplate?
    enum Destination { case connection, model(String), newModel }
    private let destination: Destination
    private let close: () -> Void
    private let creation: ProviderCreationFlow?

    init(store: DeviceStore, provider: ProviderSummary?, template: ProviderTemplate? = nil, destination: Destination = .connection,
         creation: ProviderCreationFlow? = nil, dismiss: @escaping () -> Void) {
        self.store = store
        self.provider = provider
        self.template = template
        self.destination = destination
        self.creation = creation
        close = dismiss
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = NSView()
        load()
    }

    private func load() {
        guard let transport = store.transport, transport.isRemote else {
            install(provider: provider, application: nil, gateway: nil)
            return
        }
        status(L10n.text("正在读取提供商配置…"))
        let gatewayID = store.gateway.id
        let providerID = provider?.id
        store.performOnQueue { [weak self] in
            let result = Result { try transport.configurationEditor() }
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                switch result {
                case .success(let editor):
                    let gateway = editor.configuration.gateways.first { $0.id == gatewayID }
                    let current = gateway?.providers.first { $0.id == providerID }
                    guard (providerID == nil && gatewayID == "default") || (gateway != nil && (providerID == nil || current != nil)) else {
                        status(L10n.text("提供商或其网关已删除，请刷新配置。"), retry: true)
                        return
                    }
                    // The removal review and its route editors must see the same revision as the provider.
                    if let gateway, store.gateway.id == gatewayID, store.gateway != gateway { store.acceptGateway(gateway) }
                    install(provider: current, application: editor.application, gateway: gatewayID)
                case .failure(let error):
                    status(L10n.diagnostic(error.localizedDescription), retry: true)
                }
            }
        }
    }

    private func status(_ message: String, retry: Bool = false) {
        let form = SettingsFormView()
        form.note(message)
        if retry { form.add(ToolButton(L10n.text("重试")) { [weak self] in self?.load() }) }
        if let creation { form.add(ToolButton(L10n.text("上一步"), key: "\u{1b}", perform: creation.back)) }
        form.add(ToolButton(L10n.text("取消"), key: creation == nil ? "\u{1b}" : "") { [weak self] in self?.close() })
        ProviderSettingsLayout.replace(view, with: form)
    }

    private func install(provider: ProviderSummary?, application: VeluneApplication?, gateway: String?) {
        let editor = ProviderEditorController(store: store, provider: provider, template: template,
            editApplication: application, editGateway: gateway, creation: creation, dismiss: close)
        switch destination {
        case .connection: break
        case .model(let key):
            if let model = editor.models.first(where: { $0.recordKey == key }) { editor.selection = .model(model.id) }
        case .newModel: editor.prepareModelAddition()
        }
        addChild(editor)
        view.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(editor.view, in: view)
    }
}
