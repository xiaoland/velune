import AppKit
import Combine
import VeluneBindings

/// Environment and agent settings share the selected path. An explicit peer
/// route still opens the corresponding node without switching any chat window.
@MainActor final class CatalogSettingsController: NSViewController {
    private let local: DeviceStore
    private let hub: DeviceHub?
    var showAgent: ((NetworkAgentID) -> Void)?
    var addAgent: ((EnvironmentPath) -> Void)?
    private let selectPeer: (String?) -> Void
    let directory: NetworkEnvironments
    private var active: DeviceStore?
    private var directorySubscription: ToolObservation?
    private var catalogSubscription: AnyCancellable?
    private(set) var contentController: EnvironmentSettingsController?
    private(set) var key: EnvironmentPath.Key?
    private let header = NSView()
    private lazy var environments = ToolPicker([], selected: -1) { [weak self] index in
        guard let self, directory.groups.indices.contains(index) else { return }
        choose(directory.groups[index])
    }
    var group: NetworkEnvironment? { key.flatMap { directory.group(for: $0) } }

    init(local: DeviceStore, hub: DeviceHub?, directory: NetworkEnvironments,
         selectPeer: @escaping (String?) -> Void) {
        self.local = local
        self.hub = hub
        self.directory = directory
        self.selectPeer = selectPeer
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        environments.setAccessibilityLabel(L10n.text("运行环境"))
        environments.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        ToolUI.pin(environments, in: header, inset: 8)
        directorySubscription = ToolObservation { [weak self] in self?.updateContent() }
        directorySubscription?.watch(directory)
        updateContent()
    }

    func select(peer: String?) {
        let store = peer.flatMap { hub?.store(for: $0) } ?? local
        if store !== active {
            contentController?.view.removeFromSuperview()
            contentController?.removeFromParent()
            contentController = nil
            active = store
            key = nil
            catalogSubscription = store.$executionCatalog.combineLatest(store.$runtimeCatalogError)
                .receive(on: DispatchQueue.main).sink { [weak self] _ in self?.updateContent() }
            store.start()
        }
        if let preferred = directory.preferred, preferred.peer == store.peerID {
            key = preferred
        }
        updateContent()
    }

    func choose(_ group: NetworkEnvironment) {
        if let key, group.contains(key) { return }
        let path = group.paths.first { $0.issue == nil && $0.key.peer == active?.peerID }
            ?? group.paths.first { $0.issue == nil } ?? group.primary
        choose(path.key)
    }

    func choose(_ target: EnvironmentPath.Key) {
        directory.preferred = target
        if target.peer != active?.peerID { selectPeer(target.peer) }
        else {
            key = target
            updateContent()
        }
    }

    private func updateContent() {
        guard isViewLoaded, let store = active else { return }
        let waiting = contentController?.expectingSelection == true
        if !waiting && !store.executionEnvironments.contains(where: { $0.id == key?.runtime }) {
            key = .init(peer: store.peerID, runtime: store.executionEnvironments.first?.id)
        }
        if store.isPreview || store.hasExecutionCatalog {
            if contentController == nil {
                let content = EnvironmentSettingsController(store: store, initialSelection: key?.runtime)
                content.catalog = self
                contentController = content
                addChild(content)
                show(content.view)
            }
            if let contentController, contentController.view.superview !== view { show(contentController.view) }
            if let environment = contentController {
                if let id = key?.runtime, environment.selectedID != id { environment.select(id) }
                environment.updateSelection()
                environment.renderDetail()
            }
        } else {
            let sidebar = SettingsCatalogSidebar(contents: [NSView()])
            let detail = NSView()
            if store.runtimeCatalogError == nil {
                ToolUI.center(SettingsControls.label(L10n.text("正在读取设备配置…"), secondary: true), in: detail)
            }
            show(SettingsCatalogLayout(sidebar: sidebar, detail: detail))
        }
        let message = store.runtimeCatalogError.map { error in
            ReadFailureView(title: L10n.text("无法读取设备配置"), detail: error) { [weak store] in
                store?.refreshExecutionCatalog(retryOpen: true)
            }
        }
        guard let layout = view.subviews.first as? SettingsCatalogLayout else { return }
        layout.setNotice(message)
        if contentController?.view !== layout {
            if !header.isDescendant(of: layout) { layout.sidebar.addCatalogSelector(header) }
            let groups = directory.groups
            environments.replace(groups.map(directory.title), selected: groups.firstIndex { $0.id == group?.id } ?? -1)
            header.isHidden = groups.isEmpty
        }
    }

    private func show(_ content: NSView) {
        view.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(content, in: view)
    }
}
