import AppKit
import Combine

@MainActor
final class AgentURIResolution: ObservableObject {
    @Published var showsAgentURI = false
    @Published private(set) var agentURIMatches: [Conversation] = []
    @Published private(set) var agentURIFailure: String?
    private var agentURIRequest = UUID()

    #if VELUNE_DEV_CHECKS
    convenience init(matches: [Conversation]) {
        self.init()
        agentURIMatches = matches
    }
    #endif

    func resolve(_ uri: String, on device: DeviceStore, open: @escaping (String) -> Void) {
        let request = UUID()
        agentURIRequest = request
        showsAgentURI = false
        device.resolveAgentURI(uri) { [weak self] result in
            guard let self, agentURIRequest == request else { return }
            agentURIMatches = []
            agentURIFailure = nil
            switch result {
            case .success(let value):
                agentURIMatches = value.conversations.map(BindingMapping.listed)
                if agentURIMatches.count == 1 && value.failures.isEmpty, let match = agentURIMatches.first {
                    open(match.id)
                    return
                }
                for failure in value.failures { device.recordProblem(TransportError.observation(failure.failure), source: L10n.text("打开会话：{value}", failure.runtimeId), activityKey: "uri-resolution:\(uri.utf8.count):\(uri):\(failure.runtimeId)", presentWindow: true) }
                if !value.failures.isEmpty { agentURIFailure = L10n.text("部分代理无法读取，详见问题。") }
                else if agentURIMatches.isEmpty { agentURIFailure = L10n.text("当前设备的已配置实例中找不到该会话。") }
            case .failure(let error):
                device.recordProblem(error, source: L10n.text("打开会话"))
                agentURIFailure = error.localizedDescription
            }
            showsAgentURI = true
        }
    }
}

@MainActor final class AgentURIViewController: NSViewController, NSTableViewDataSource, NSTableViewDelegate {
    private let resolution: AgentURIResolution
    private let device: DeviceStore
    private let openConversation: (String) -> Void
    private let table = NSTableView()
    private let scroll = NSScrollView()
    private let failure = NSTextField(wrappingLabelWithString: "")
    private var matches: [Conversation] = []
    private var watching = Set<AnyCancellable>()
    private var updateScheduled = false
    private var listHeight: NSLayoutConstraint?
    private lazy var open = ConversationActionButton(L10n.text("打开")) { [weak self] in self?.openSelected() }

    init(resolution: AgentURIResolution, device: DeviceStore, openConversation: @escaping (String) -> Void) {
        self.resolution = resolution
        self.device = device
        self.openConversation = openConversation
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let title = NSTextField(labelWithString: L10n.text("打开会话"))
        let appearance = AppearancePreferences.shared.values
        title.font = appearance.uiFont(size: 15, weight: .semibold)
        failure.font = appearance.uiFont(size: 12)
        failure.textColor = .secondaryLabelColor
        failure.isSelectable = true

        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("match"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        table.headerView = nil
        table.style = .plain
        table.intercellSpacing = .zero
        table.rowSizeStyle = .custom
        table.delegate = self
        table.dataSource = self
        table.target = self
        table.doubleAction = #selector(openClickedRow)
        table.setAccessibilityLabel(L10n.text("匹配的会话"))
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        listHeight = scroll.heightAnchor.constraint(equalToConstant: 0)
        listHeight?.isActive = true

        let close = ConversationActionButton(L10n.text("关闭")) { [weak resolution] in resolution?.showsAgentURI = false }
        close.keyEquivalent = "\u{1b}"
        open.keyEquivalent = "\r"
        let buttons = NSStackView(views: [NSView(), close, open])
        buttons.spacing = 8
        let stack = NSStackView(views: [title, failure, scroll, buttons])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 14
        stack.edgeInsets = NSEdgeInsets(top: 20, left: 20, bottom: 20, right: 20)
        stack.widthAnchor.constraint(equalToConstant: 520).isActive = true
        for item in [failure, scroll, buttons] {
            item.widthAnchor.constraint(equalToConstant: 480).isActive = true
        }
        view = stack
        update()
        resolution.objectWillChange.sink { [weak self] in self?.scheduleUpdate() }.store(in: &watching)
        device.$runtimeInstances.dropFirst().sink { [weak self] _ in self?.scheduleUpdate() }.store(in: &watching)
    }

    private func scheduleUpdate() {
        guard !updateScheduled else { return }
        updateScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            updateScheduled = false
            update()
        }
    }

    private func update() {
        let selected = matches.indices.contains(table.selectedRow) ? matches[table.selectedRow].id : nil
        failure.stringValue = resolution.agentURIFailure ?? ""
        failure.isHidden = failure.stringValue.isEmpty
        let next = resolution.agentURIMatches
        matches = next
        table.reloadData()
        let index = selected.flatMap { id in next.firstIndex { $0.id == id } }
        table.selectRowIndexes(index.map { IndexSet(integer: $0) } ?? IndexSet(), byExtendingSelection: false)
        scroll.isHidden = matches.isEmpty
        open.isHidden = matches.isEmpty
        open.isEnabled = index != nil
        let height = matches.indices.last.map { table.rect(ofRow: $0).maxY } ?? 0
        listHeight?.constant = min(280, height + 2)
    }

    func numberOfRows(in tableView: NSTableView) -> Int { matches.count }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        let scale = AppearancePreferences.shared.values.uiScale
        return ceil((matches[row].cwd == nil ? 31 : 45) * scale) + 8
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let match = matches[row]
        let appearance = AppearancePreferences.shared.values
        let title = NSTextField(labelWithString: match.title)
        title.font = appearance.uiFont(size: 13)
        title.lineBreakMode = .byTruncatingTail
        let instance = device.runtimeInstances.first { $0.id == match.runtimeID }
        let runtime = NSTextField(labelWithString: instance?.name ?? match.runtimeID)
        runtime.font = appearance.uiFont(size: 11)
        runtime.textColor = .secondaryLabelColor
        let labels = NSStackView(views: [title, runtime])
        labels.orientation = .vertical
        labels.alignment = .leading
        labels.edgeInsets = NSEdgeInsets(top: 4, left: 8, bottom: 4, right: 8)
        labels.spacing = 1
        if let cwd = match.cwd {
            let directory = NSTextField(labelWithString: cwd)
            directory.font = appearance.uiFont(size: 11)
            directory.textColor = .secondaryLabelColor
            directory.lineBreakMode = .byTruncatingHead
            labels.addArrangedSubview(directory)
        }
        return labels
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        open.isEnabled = matches.indices.contains(table.selectedRow)
    }

    @objc private func openClickedRow() { open(at: table.clickedRow) }

    private func openSelected() { open(at: table.selectedRow) }

    private func open(at index: Int) {
        guard resolution.showsAgentURI, matches.indices.contains(index) else { return }
        let id = matches[index].id
        resolution.showsAgentURI = false
        openConversation(id)
    }
}
