import AppKit
import VeluneBindings

@MainActor final class ResourceDetailController: NSViewController {
    private let network: NetworkResources
    private let store: DeviceStore
    private let library: ResourceLibraryModel
    private let navigator: ResourceLibraryNavigator
    private var pendingAgent: NetworkAgentID?
    private let selection: LibrarySelection
    private let pane = NSView()
    private let status = ToolUI.label(secondary: true, lines: 3)
    private var observation: ToolObservation?
    private var form: ResourceFormController?
    private var targets: ResourceTargetsController?
    private var rendered: TemplateDraft?
    private var renderedFailure: String?
    private let saveFeedback = ReloadFeedback()
    private lazy var save = ToolButton(isNew ? L10n.text("创建") : L10n.text("保存"), key: "s") { [weak self] in self?.saveDraft() }
    private lazy var revert = ToolButton(L10n.text("还原")) { [weak self] in
        guard let self else { return }
        library.revert(selection)
        rendered = nil
        render()
    }
    private let remove = WorkspaceActionButton(symbol: "trash", label: L10n.text("删除资源…"))

    private var isNew: Bool { if case .newResource = selection { true } else { false } }
    private var resourceID: String? { if case .resource(let id) = selection { id } else { nil } }

    init(network: NetworkResources, store: DeviceStore, library: ResourceLibraryModel,
         navigator: ResourceLibraryNavigator, selection: LibrarySelection) {
        self.network = network
        self.store = store
        self.library = library
        self.navigator = navigator
        self.selection = selection
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        status.isSelectable = true
        if let id = resourceID {
            let controller = ResourceTargetsController(network: network, resource: .init(peer: store.peerID, id: id))
            addChild(controller)
            targets = controller
        }
        remove.perform = { [weak self] in
            guard let self, let id = resourceID,
                  let resource = network.resources.first(where: { $0.key == LibraryResourceKey(peer: self.store.peerID, id: id) }) else { return }
            network.confirmDeletion(resource, in: view.window, navigator: navigator)
        }
        let footer = ToolUI.row(remove, status, NSView(), revert, save)
        if let targets, targets.usesScopeSheet { footer.insertArrangedSubview(targets.view, at: 1) }
        footer.edgeInsets = NSEdgeInsets(top: 8, left: 10, bottom: 8, right: 10)
        let separator = NSBox()
        separator.boxType = .separator
        let stack = ToolUI.column([pane, separator, footer], spacing: 0)
        ToolUI.pin(stack, in: view)
        for row in [pane, separator, footer] { ToolUI.width(row, in: stack) }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(library)
        changes.watch(store)
        observation = changes
        save.observeFeedback(saveFeedback)
        if isNew { library.open(selection) }
        render()
    }

    func reveal(_ agent: NetworkAgentID) {
        guard navigator.owner == store.peerID, navigator.selection == selection else { return }
        if let targets, form != nil { targets.reveal(agent) }
        else { pendingAgent = agent }
    }

    private func render() {
        guard navigator.owner == store.peerID, navigator.selection == selection else { return }
        library.refreshOpenResource(selection)
        let draft = library.drafts[selection]
        let dirty = library.isDirty(selection)
        let invalid = library.invalidJSON[selection] != nil
        let blocked = library.isWorking ? L10n.text("正在处理资源。") : draft == nil ? L10n.text("请先读取资源。") : nil
        let missingName = draft?.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == true
        let nameHint = draft?.kind == .userInstructions ? L10n.text("请填写标题。") : L10n.text("请填写名称。")
        let saveReason = invalid ? L10n.text("请修正 JSON 后再保存。") : missingName ? nameHint : !isNew && !dirty ? L10n.text("尚未修改资源。") : nil
        let consequence = isNew ? L10n.text("保存后可选择代理。") : L10n.text("保存后同步到已启用的代理")
        ToolUI.availability(save, blocked: blocked ?? saveReason, help: consequence)
        ToolUI.availability(revert, blocked: blocked ?? (dirty ? nil : L10n.text("没有需要还原的修改。")))
        let builtIn = resourceID == veluneMCPResourceID || isCopy
        save.isHidden = builtIn
        revert.isHidden = builtIn
        remove.isHidden = isNew || builtIn
        ToolUI.availability(remove, blocked: blocked, help: L10n.text("删除资源…"))
        status.stringValue = library.failure ?? (invalid ? L10n.text("请修正 JSON 后再保存。") : isNew && dirty ? consequence : "")
        if let targets, targets.usesScopeSheet { targets.view.isHidden = draft == nil }
        guard let draft else {
            let detailFailure = library.detailFailure(selection)
            if rendered != nil || pane.subviews.isEmpty || renderedFailure != detailFailure {
                renderedFailure = detailFailure
                rendered = nil
                form?.removeFromParent()
                form = nil
                if let targets, !targets.usesScopeSheet, targets.isViewLoaded { targets.view.removeFromSuperview() }
                let empty: NSView
                if let failure = detailFailure {
                    empty = ReadFailureView(title: L10n.text("无法读取资源"), detail: failure, retryDisabled: library.isReadingDetail(selection)) { [weak self] in
                        guard let self else { return }
                        library.open(selection, retry: true)
                    }
                } else {
                    empty = ToolUI.label(L10n.text("正在读取资源…"), secondary: true)
                }
                ToolUI.replace(pane, with: empty)
            }
            return
        }
        if draft != rendered || form == nil { mount(draft) }
        targets?.apply(dirty: dirty)
        if let pendingAgent, let targets {
            self.pendingAgent = nil
            targets.reveal(pendingAgent)
        }
    }

    private var isCopy: Bool { library.catalog.summaries.first { $0.id == resourceID }?.origin != nil }

    private func mount(_ draft: TemplateDraft) {
        rendered = draft
        form?.removeFromParent()
        let form = ResourceFormController(draft: draft, editable: !isCopy, skillNames: library.catalog.resources(.skills).map(\.name),
                                          models: store.veluneModelNames, invalidJSON: library.invalidJSON[selection],
                                          jsonChanged: { [weak self] text in
            guard let self else { return }
            library.invalidJSON[selection] = text
        }) { [weak self] modified in
            guard let self else { return }
            rendered = modified
            library.drafts[selection] = modified
            library.failure = nil
        }
        self.form = form
        addChild(form)
        var parts: [NSView] = [form.view]
        if let id = resourceID {
            if isCopy {
                parts.insert(ToolUI.label(L10n.text("请先连接资源的来源节点。"), secondary: true), at: 0)
            } else if store.peerID == nil, let transport = store.transport, let link = try? GitLibraryIndex.read(transport).links[id] {
                let origin = L10n.text("Git 仓库「{0}」的提交 {1}", URL(fileURLWithPath: link.directory).lastPathComponent, String(link.commit.prefix(9)))
                parts.append(ToolUI.label(origin, secondary: true))
            }
        }
        if let targets, !targets.usesScopeSheet {
            targets.view.removeFromSuperview()
            parts.append(targets.view)
        }
        ToolUI.replace(pane, with: Self.detailScroll(parts))
    }

    static func detailScroll(_ parts: [NSView]) -> NSScrollView {
        let stack = ToolUI.column(parts, spacing: 8)
        for part in parts { ToolUI.width(part, in: stack) }
        let inset: CGFloat = 12
        let scroll = ToolUI.scroll(stack, inset: inset)
        scroll.autohidesScrollers = true
        // Only the primary editor stretches. Let the form scroll when its fields
        // and expanded options no longer fit above the footer.
        let fit = stack.heightAnchor.constraint(equalTo: scroll.contentView.heightAnchor, constant: -2 * inset)
        fit.priority = .init(249)
        fit.isActive = true
        return scroll
    }

    private func saveDraft() {
        let names = Dictionary(store.runtimeInstances.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
        let peer = store.peerID
        library.save(selection, runtimeName: { names[$0] ?? $0 }, feedback: saveFeedback) { [weak self, network] id in
            network.publish(.init(peer: peer, id: id))
            guard let self, isNew, navigator.owner == peer, navigator.selection == selection else { return }
            navigator.select(.resource(id), on: peer)
        }
    }
}

#if VELUNE_DEV_CHECKS
extension ResourceDetailController {
    func showsResourceForCheck(_ key: LibraryResourceKey, body: String) -> Bool {
        store.peerID == key.peer && selection == .resource(key.id) && form != nil && rendered?.body == body
    }

    var detailStateForCheck: String {
        let phase: String
        if form != nil { phase = "mounted" }
        else if library.isReadingDetail(selection) { phase = "reading" }
        else if let failure = library.detailFailure(selection) { phase = "failed(\(failure))" }
        else { phase = "waiting" }
        return "peer=\(String(describing: store.peerID)) selection=\(selection) phase=\(phase)"
    }
}
#endif
