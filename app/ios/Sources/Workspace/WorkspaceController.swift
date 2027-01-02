import SwiftUI
import Combine

@MainActor
final class WorkspaceController: ObservableObject {
    static weak var current: WorkspaceController?
    let windowStore: WindowStore
    let lists: DeviceLists
    private let changes: WorkspaceChangeFeed
    @Published var inspectorVisible: Bool {
        didSet { if oldValue != inspectorVisible { windowStore.updateInterface { $0.inspectorVisible = inspectorVisible } } }
    }
    @Published var inspectorPanel: ConversationPanel {
        didSet { if oldValue != inspectorPanel { windowStore.updateInterface { $0.inspectorPanel = inspectorPanel } } }
    }
    /// Compact navigation and legacy windows leave the saved arrangement alone.
    @Published var usesDocks = false
    @Published var palette: PaletteMode?
    @Published var shortcutHelp = false
    @Published var problems = false
    @Published var sidebarVisible: Bool {
        didSet { if oldValue != sidebarVisible { windowStore.updateInterface { $0.sidebarVisible = sidebarVisible } } }
    }
    @Published private(set) var sidebarCommandRequest: WorkspaceCommand?
    @Published var sidebarHasActions = false
    @Published private(set) var composerFocusRequest = 0
    @Published var interactionFocus: ConversationTarget?
    @Published private(set) var searchFocusRequest = 0
    @Published var linkMatches: [DeviceRow]?
    @Published var managingDevices = false
    @Published var settingsDestination: WorkspaceCommand?
    var openWindow: ((WindowRoute) -> Void)?
    var dismissWindow: (() -> Void)?
    var supportsMultipleWindows = false
    var draggingTab: UUID?
    private var subscriptions = Set<AnyCancellable>()
    private var modelSubscription: AnyCancellable?
    private weak var observedModel: ConversationModel?
    /// The window's workspace; command-driven confirmations present from here.
    weak var presenter: UIViewController?

    init(windowStore: WindowStore, preview: ConversationBrowserModel? = nil) {
        self.windowStore = windowStore
        _inspectorVisible = Published(wrappedValue: windowStore.interface.inspectorVisible)
        _inspectorPanel = Published(wrappedValue: windowStore.interface.inspectorPanel)
        _sidebarVisible = Published(wrappedValue: windowStore.interface.sidebarVisible)
        lists = DeviceLists(windowStore: windowStore, preview: preview)
        changes = WorkspaceChangeFeed(openModels: windowStore.openModels(on:))
        changes.onChange = { [weak self] in self?.objectWillChange.send() }
        windowStore.objectWillChange.sink { [weak self] _ in
            self?.objectWillChange.send()
            DispatchQueue.main.async { self?.observeFocusedModel() }
        }.store(in: &subscriptions)
        lists.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }.store(in: &subscriptions)
        observeFocusedModel()
    }

    private func observeFocusedModel() {
        if let interactionFocus, interactionFocus != windowStore.selected { self.interactionFocus = nil }
        let model = windowStore.currentModel
        guard model !== observedModel else { return }
        observedModel = model
        if let model { connectProjectCatalog(to: model) }
        modelSubscription = model?.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
    }

    var model: ConversationModel? { windowStore.currentModel }
    var isPreview: Bool { lists.isPreview }
    var panesHaveComposer: Bool { !usesDocks || windowStore.layout.tools[.composer].place == .builtIn }
    /// The list of the device a conversation lives on.
    func connectProjectCatalog(to model: ConversationModel) {
        model.composer.projects = ComposerProjects(lists: lists, peer: model.peer)
    }
    func browser(for model: ConversationModel?) -> ConversationBrowserModel? { model.flatMap { lists.browser($0.peer) } }

    func chooseProject(_ project: WorkingDirectoryProject?, for model: ConversationModel) {
        let lastUsed = project.flatMap { windowStore.lastProjectAgent($0.project, peer: model.peer) }
        browser(for: model)?.chooseProject(project, for: model, lastUsedAgent: lastUsed)
    }

    func pushActive(_ peer: String) -> Bool { changes.pushActive(peer) }
    func usesLegacyReads(_ peer: String) -> Bool { changes.usesLegacyReads(peer) }
    func followChanges() async { await changes.follow(lists.browsers) }

    func revealComposer() {
        if usesDocks, windowStore.layout.tools[.composer].place != .builtIn, !windowStore.layout.tools.isOpen(.composer) {
            windowStore.mutate { $0.tools.show(.composer) }
        }
    }

    func focusComposer() {
        if interactionFocus != nil { interactionFocus = nil }
        revealComposer()
        composerFocusRequest &+= 1
    }

    /// Focus that follows navigation. Without a keyboard attached it would cover half the window.
    private func focusComposerForTyping() {
        if HardwareKeyboard.isConnected { focusComposer() } else { revealComposer() }
    }

    func focusSearch() {
        if usesDocks {
            if !windowStore.layout.tools.isOpen(.list) { windowStore.mutate { $0.tools.show(.list) } }
        } else { sidebarVisible = true }
        searchFocusRequest &+= 1
    }


    func openComposerDraft(_ entry: ComposerDraftEntry, peer: String) {
        guard case .openConversation(let runtime, let id) = entry.action else { return }
        var target = ConversationTarget(peer: peer, runtime: runtime, cwd: nil)
        target.conversation = id
        target.title = entry.conversationTitle ?? ""
        windowStore.open(target, .current)
        revealConversation()
    }

    func open(_ row: DeviceRow, _ placement: OpenPlacement = .current) {
        windowStore.open(row.target, placement)
        if row.browser.isWaiting(row.listed.conversation.id) || model?.requests.isEmpty == false {
            interactionFocus = row.target
        }
        revealConversation()
    }

    // Back can uncover the list without changing the selected tab. Opening
    // that tab again is still a navigation request in a single column.
    private func revealConversation() {
        guard let split = presenter as? UISplitViewController, split.isCollapsed else { return }
        split.show(.secondary)
    }
    func drop(_ row: DeviceRow, on group: UUID, zone: PaneDropZone) {
        windowStore.drop(row.target, on: group, zone: zone)
    }
    var sidebarActions: SidebarActions {
        SidebarActions(open: { [weak self] row, placement in self?.open(row, placement) },
                       openInNewWindow: supportsMultipleWindows ? { [weak self] row in self?.openInNewWindow(row.target) } : nil,
                       newConversation: { [weak self] group, peer in self?.newConversation(in: group, on: peer) },
                       deleted: { [weak self] rows, peer in self?.closeTabs(showing: rows, on: peer) },
                       dragPayload: { [weak self] row in self?.dragPayload(row: row) ?? "" })
    }
    func openInNewWindow(_ target: ConversationTarget) {
        openWindow?(windowStore.newWindowRoute(target: target))
    }

    func moveTabToNewWindow(_ id: UUID) {
        guard supportsMultipleWindows, let openWindow, let route = windowStore.routeForMovingTab(id) else { return }
        openWindow(route)
    }

    /// A new conversation is its unsent tab; one already open on the same
    /// device is reused, as all new tabs share the device's new-conversation
    /// input. An explicit group device takes precedence over the window default.
    func newConversation(in group: ConversationGroupKey? = nil, on peer: String? = nil, placement: OpenPlacement = .newTab) {
        guard let peer = peer ?? newConversationPeer, let browser = lists.browser(peer) else { return }
        let harnesses = browser.enabledHarnesses
        let candidate = windowStore.executionChoice.flatMap { choice in
            choice.peer == peer && harnesses.contains(where: { $0.id == choice.destination.runtime }) ? choice : nil
        }
        var runtime = candidate?.destination.runtime ?? harnesses.first?.id ?? ""
        var selectedProject: WorkingDirectoryProject?
        switch group {
        case .runtime(let id)?: runtime = id
        case .project(let path)?:
            selectedProject = browser.selectableProjects.first { $0.project == path }
            if selectedProject == nil, let path {
                let project = browser.projects.first { $0.path == path }
                selectedProject = .init(project: path, name: project?.name ?? browser.projectName(path), canSelectProject: false, directories: [])
            }
            if let selectedProject, browser.project(selectedProject.project, for: runtime) == nil,
               let defaultAgent = browser.projectAgent(for: selectedProject.project, preferred: windowStore.lastProjectAgent(selectedProject.project, peer: peer)) {
                runtime = defaultAgent.id
            }
        default: break
        }
        let target = ConversationTarget(peer: peer, runtime: runtime, cwd: nil)
        let reuse = windowStore.focusedTab == nil || windowStore.selected?.conversation == nil && windowStore.selected?.peer == peer
        windowStore.open(target, reuse ? .current : placement)
        if let shown = windowStore.currentModel, shown.isNew {
            connectProjectCatalog(to: shown)
            if let candidate, candidate.destination.runtime == runtime {
                shown.composer.seedExecution(candidate, inheritsDestination: group == nil)
            }
            if !reuse || group != nil {
                if selectedProject != nil { chooseProject(selectedProject, for: shown) }
                else if group != nil { browser.choose(runtime, for: shown); shown.composer.chooseProject(nil) }
            }
        }
        revealConversation()
        focusComposerForTyping()
    }

    var newConversationDevices: [ConversationBrowserModel] {
        lists.browsers.filter { $0.isPreview || $0.canCreate && !$0.enabledHarnesses.isEmpty }
    }

    var newConversationPeer: String? {
        let candidates = newConversationDevices.map(\.peer)
        if let peer = windowStore.executionChoice?.peer, candidates.contains(peer), windowStore.directory.isConnected(peer) { return peer }
        return windowStore.preferredPeer(among: candidates)
    }

    /// Moves the focused unsent conversation to another device, taking its
    /// text along; attachments stay where they were uploaded, and the first
    /// device keeps its own input.
    func moveNewConversation(_ model: ConversationModel, to peer: String, selecting selectedProject: WorkingDirectoryProject? = nil,
                             agent requestedAgent: String? = nil) {
        guard model.isNew, !model.busy, model.peer != peer, let tab = windowStore.focusedTab, tab.target == model.target,
              let browser = newConversationDevices.first(where: { $0.peer == peer }),
              browser.isPreview || windowStore.directory.isConnected(peer) else { return }
        // Both project keys and paths belong to a single device. Only a
        // selection from the destination's catalog can supply a location.
        let agents = browser.enabledHarnesses.filter { agent in
            selectedProject.map { browser.project($0.project, for: agent.id) != nil } ?? true
        }
        let agent = if let requestedAgent { agents.first { $0.id == requestedAgent } }
                    else { agents.first { $0.id == model.runtimeID } ?? agents.first }
        guard let agent else { return }
        let target = ConversationTarget(peer: peer, runtime: agent.id, cwd: nil)
        let text = model.composer.draft
        let destination = windowStore.model(for: target)
        guard destination.isNew, !destination.busy, !destination.composer.discardingDraft else { return }
        windowStore.retarget(tab: tab.id, to: target)
        connectProjectCatalog(to: destination)
        if let selectedProject, requestedAgent != nil {
            destination.composer.chooseProject(key: selectedProject.project, name: selectedProject.name, awaitingAgent: false,
                                               resolvedAgent: agent.id)
        } else if let selectedProject {
            chooseProject(selectedProject, for: destination)
        } else {
            destination.composer.noteExplicitExecution()
        }
        destination.composer.carry(text)
        focusComposerForTyping()
    }

    func openLinked(_ id: String, newWindow: Bool, from source: ConversationModel? = nil) {
        guard let model = source ?? model, let origin = linkedOrigin(model) else { return }
        let opensSubAgent = origin.model.snapshot?.subAgents.contains { $0.conversationId == id } == true
        let opening: LinkedOpening = newWindow ? .window : opensSubAgent && ConversationPreferences.openLinkedInNewTab ? .tab : .current
        openLinked(id, opening: opening, from: origin, focusInteraction: source != nil)
    }

    func resolve(_ url: URL) {
        let browsers = lists.browsers.filter { !$0.isPreview }
        guard !browsers.isEmpty else { return }
        Task {
            var matches: [DeviceRow] = []
            for browser in browsers {
                let work = await ProblemStore.shared.begin()
                do {
                    let result = try await windowStore.client.application(browser.peer, operation: .conversationRead) { try $0.resolveAgentUri(uri: url.absoluteString, runtimeId: nil) }
                    matches += result.conversations.map { DeviceRow(browser: browser, listed: $0) }
                    for (index, failure) in result.failures.enumerated() {
                        ProblemStore.shared.record(failure.failure, source: "解析会话链接", context: windowStore.directory.deviceName(browser.peer),
                                                   origin: .device(browser.peer), work: work, key: work.map { "attempt:\($0.attempt):item:\(index)" })
                    }
                } catch { browser.report(error, "打开会话链接", work: work) }
            }
            if matches.count == 1 { open(matches[0]) } else { linkMatches = matches }
        }
    }

    func closeTabs(showing rows: [ListedConversation], on peer: String) {
        let ids = Set(rows.map(\.conversation.id))
        for group in windowStore.layout.groups {
            for tab in group.tabs where tab.target.peer == peer && tab.target.conversation.map(ids.contains) == true { windowStore.close(tab: tab.id) }
        }
    }

    func goToNextAttention() {
        let current = windowStore.selected
        if let current, let id = current.conversation,
           model?.requests.isEmpty == false || lists.browser(current.peer)?.isWaiting(id) == true {
            interactionFocus = current
            revealConversation()
            return
        }
        let rows = lists.allRows
        let waiting = { (row: DeviceRow) in row.browser.isWaiting(row.listed.conversation.id) }
        let ordered = rows.filter(waiting)
            + rows.filter { $0.listed.unread && !$0.listed.failed && !waiting($0) }
            + rows.filter { $0.listed.unread && $0.listed.failed && !waiting($0) }
        guard let next = ordered.first(where: { $0.target != current }) else { return }
        open(next)
        if interactionFocus != next.target { focusComposerForTyping() }
    }

    func togglePanel(_ panel: ConversationPanel) {
        if usesDocks, windowStore.layout.tools[panel.tool].place != .builtIn {
            windowStore.mutate { $0.tools.toggle(panel.tool) }
            return
        }
        if inspectorVisible && inspectorPanel == panel { inspectorVisible = false }
        else { inspectorPanel = panel; inspectorVisible = true }
    }

    func requestSidebarCommand(_ command: WorkspaceCommand) {
        if usesDocks, !windowStore.layout.tools.isOpen(.list) { windowStore.mutate { $0.tools.show(.list) } }
        sidebarVisible = true
        sidebarCommandRequest = command
    }
}
