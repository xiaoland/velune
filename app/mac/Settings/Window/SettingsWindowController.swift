import AppKit
import Combine

@MainActor final class SettingsWindowController: AuxiliaryWindowController, NSToolbarDelegate {
    private let store: DeviceStore
    private let hub: DeviceHub?
    private let navigator: SettingsNavigator
    private lazy var environments = NetworkEnvironments.shared(local: store, hub: hub)
    private let host = NSViewController()
    private let tabs = NSToolbar(identifier: "velune.settings.tabs")
    private var providerPeerID: String?
    private var pages: [SettingsTab: NSViewController] = [:]
    private var routeSubscription: AnyCancellable?
    private var sheetSubscription: AnyCancellable?
    private var pendingProvider: (device: DeviceStore, id: String, metric: QuotaMetric?)?
    private(set) var currentPage: NSViewController?
    var visibleTabs: [SettingsTab] {
        SettingsTab.allCases.filter { $0 == $0.topLevel && ($0 != .devices || hub != nil) }
    }

    convenience init(store: DeviceStore, navigator: SettingsNavigator, onClose: @escaping () -> Void = {}) {
        self.init(store: store, navigator: navigator, hub: DeviceHub.shared, onClose: onClose)
    }

    init(store: DeviceStore, navigator: SettingsNavigator, hub: DeviceHub?,
         onClose: @escaping () -> Void = {}) {
        self.store = store
        self.navigator = navigator
        self.hub = hub
        host.view = NSView()
        super.init(kind: .settings, content: host, onClose: onClose)
        tabs.delegate = self
        tabs.displayMode = .iconAndLabel
        tabs.allowsUserCustomization = false
        window?.toolbar = tabs
        window?.toolbarStyle = .preference
        routeSubscription = navigator.$route.sink { [weak self] route in self?.apply(route) }
        sheetSubscription = NotificationCenter.default.publisher(for: NSWindow.didEndSheetNotification, object: window)
            .sink { [weak self] _ in DispatchQueue.main.async { self?.deliverProviderRoute() } }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func windowWillClose(_ notification: Notification) {
        pendingProvider = nil
        (currentPage as? ShortcutRecorderController)?.stopRecording()
        super.windowWillClose(notification)
    }

    func revealProvider(device: DeviceStore, id: String, metric: QuotaMetric?) {
        pendingProvider = (device, id, metric)
        deliverProviderRoute()
    }

    private func deliverProviderRoute() {
        guard let window, window.attachedSheet == nil, let target = pendingProvider else { return }
        pendingProvider = nil
        navigator.open(.providers, peer: target.device.peerID)
        (currentPage as? ProviderSettingsController)?.reveal(device: target.device, id: target.id, metric: target.metric)
    }

    private func apply(_ route: SettingsRoute) {
        let tab = visibleTabs.contains(route.tab.topLevel) ? route.tab : .general
        tabs.selectedItemIdentifier = identifier(tab.topLevel)
        if tab == .providers, providerPeerID != route.providerPeerID {
            providerPeerID = route.providerPeerID
            pages[tab] = nil
        }
        let page = pages[tab] ?? makePage(tab)
        pages[tab] = page
        (page as? CatalogSettingsController)?.select(peer: route.catalogPeerID)
        (page as? AgentSettingsController)?.select(peer: route.catalogPeerID)
        guard page !== currentPage else { return }
        if let currentPage {
            currentPage.view.removeFromSuperview()
            currentPage.removeFromParent()
            if let telemetry = currentPage as? TelemetrySettingsController, !telemetry.hasPendingChanges {
                pages[.telemetry] = nil
            }
            (currentPage as? ShortcutRecorderController)?.stopRecording()
        }
        window?.title = tab.title
        currentPage = page
        host.addChild(page)
        ToolUI.pin(page.view, in: host.view)
        (page as? GeneralSettingsController)?.refreshDiagnostics()
        if NSApp.activationPolicy() != .prohibited { window?.makeFirstResponder(nil) }
    }

    private func agentPage() -> AgentSettingsController {
        let page = AgentSettingsController(directory: environments)
        page.didChoose = { [weak navigator] peer in navigator?.open(.runtimes, peer: peer) }
        page.revealEnvironment = { [weak self] path in
            guard let self else { return }
            environments.preferred = path
            navigator.open(.environments, peer: path.peer)
        }
        return page
    }

    private func environmentPage() -> CatalogSettingsController {
        let page = CatalogSettingsController(local: store, hub: hub, directory: environments) {
            [weak navigator] in navigator?.open(.environments, peer: $0)
        }
        page.showAgent = { [weak self] key in
            guard let self else { return }
            navigator.open(.runtimes, peer: key.peer)
            (currentPage as? AgentSettingsController)?.reveal(key)
        }
        page.addAgent = { [weak self] path in
            guard let self else { return }
            navigator.open(.runtimes, peer: path.key.peer)
            (currentPage as? AgentSettingsController)?.create(on: path)
        }
        return page
    }

    private func makePage(_ tab: SettingsTab) -> NSViewController {
        switch tab {
        case .general:
            GeneralSettingsController(store: store) { [weak navigator] in navigator?.select(.telemetry) }
        case .telemetry:
            TelemetrySettingsController(store: store, hub: hub) { [weak navigator] in navigator?.select(.general) }
        case .conversation: ConversationSettingsController(store: store)
        case .shortcuts: ShortcutRecorderController()
        case .providers: ProviderSettingsController(store: providerPeerID.flatMap { hub?.store(for: $0) } ?? store)
        case .routes: ModelRoutesController(store: store) { [weak navigator] in navigator?.select(.providers) }
        case .runtimes: agentPage()
        case .environments: environmentPage()
        case .devices: hub.map { RemoteDevicesController(hub: $0) } ?? NSViewController()
        }
    }

    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        visibleTabs.map(identifier)
    }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        toolbarDefaultItemIdentifiers(toolbar)
    }

    func toolbarSelectableItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        toolbarDefaultItemIdentifiers(toolbar)
    }

    func toolbar(_ toolbar: NSToolbar, itemForItemIdentifier id: NSToolbarItem.Identifier,
                 willBeInsertedIntoToolbar: Bool) -> NSToolbarItem? {
        guard let tab = visibleTabs.first(where: { identifier($0) == id }) else { return nil }
        let item = NSToolbarItem(itemIdentifier: id)
        item.label = tab.title
        item.paletteLabel = tab.title
        item.toolTip = tab.title
        item.image = tab.toolbarImage
        item.autovalidates = false
        item.isEnabled = true
        item.target = self
        item.action = #selector(selectTab(_:))
        return item
    }

    @objc private func selectTab(_ item: NSToolbarItem) {
        if let tab = visibleTabs.first(where: { identifier($0) == item.itemIdentifier }) { navigator.select(tab) }
    }

    private func identifier(_ tab: SettingsTab) -> NSToolbarItem.Identifier { .init(tab.rawValue) }
}
