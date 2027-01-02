import AppKit
import OSLog
import Combine
import VeluneBindings

@MainActor final class Pane: ObservableObject, Identifiable {
    let id: UUID
    @Published fileprivate(set) var tabs: [EditorTab]
    @Published fileprivate(set) var selectedID: UUID

    fileprivate init(id: UUID, tabs: [EditorTab], selected: UUID) {
        self.id = id
        self.tabs = tabs
        selectedID = selected
    }

    var selected: EditorTab { tabs.first { $0.id == selectedID } ?? tabs[0] }

    fileprivate func show(_ tabs: [EditorTab], selected: UUID) {
        if !self.tabs.elementsEqual(tabs, by: { $0 === $1 }) { self.tabs = tabs }
        if selectedID != selected { selectedID = selected }
    }
}

enum ConversationWindowKind: String, Codable {
    case workspace = "conversation"
    case single = "single-conversation"

}

enum ForkConversationOpening: String, CaseIterable, Identifiable {
    case newTab, rightSplit, newWindow

    static let preferenceKey = "forkConversationOpening"
    static var preferred: Self {
        UserDefaults.standard.string(forKey: preferenceKey).flatMap(Self.init(rawValue:)) ?? .newTab
    }

    var id: Self { self }
    var title: String {
        switch self {
        case .newTab: L10n.text("新标签页")
        case .rightSplit: L10n.text("右侧分栏")
        case .newWindow: L10n.text("新窗口")
        }
    }
}

@MainActor final class ConversationWindowModel: ObservableObject {
    struct ConversationActionTarget: Equatable, Identifiable {
        var conversation: Conversation
        var device: DeviceStore
        var id: String { conversation.id }
        static func == (lhs: Self, rhs: Self) -> Bool { lhs.conversation == rhs.conversation && lhs.device === rhs.device }
    }
    @Published var renameTarget: ConversationActionTarget?
    @Published var hapiShareTarget: LocalSessionShareTarget?
    @Published var mcpShareTarget: LocalSessionShareTarget?
    @Published var deleteTargets: [ConversationActionTarget] = []
    let agentURI = AgentURIResolution()

    let application: DeviceStore
    var device: String? { application.peerID }
    let hub: DeviceHub?
    private(set) lazy var aggregated = AggregatedListModel(local: application, hub: hub)
    let executionHistory = WindowExecutionHistory()
    let list: ConversationStore
    @Published private(set) var workspace: WorkspaceLayout
    private(set) var editors: [UUID: EditorTab]
    @Published private(set) var panes: [UUID: Pane]
    var layout: PaneLayout { workspace.grid }
    var focusedPaneID: UUID { workspace.focused }
    @Published private(set) var tabConversations: [UUID: String] = [:]
    @Published private(set) var tabDevices: [UUID: String] = [:]
    private func noteTabDevice(_ tab: ConversationTab) {
        if let peer = tab.store.device.peerID { tabDevices[tab.id] = peer }
        else { tabDevices[tab.id] = nil }
    }
    @Published var closedTabs = ClosedTabs()
    let sheets = WindowSheets()
    @Published private(set) var tabsRevision = 0
    private var subscriptions: [UUID: Set<AnyCancellable>] = [:]
    private var preservingComposerLayout = false
    private var started = false
    private(set) var closed = false
    private var workspaceRestored = false
    let restorationLifecycleID = UUID()
    var acceptsWorkspacePersistence: Bool { started && workspaceRestored && !closed }
    func noteWindowClosed() {
        closed = true
        closePalette(restoreFocus: false)
        pointerRouting.uninstall()
        for tab in conversationTabs { tab.finishMessageEditing() }
        refreshConversationObservations()
    }
    private(set) var persistenceID: String?
    private var workspacePersistence: AnyCancellable?
    private let workspaceTitleChanged = PassthroughSubject<Void, Never>()
    private var conversationObservation: AnyCancellable?
    private(set) lazy var pointerRouting = WorkspacePointerRouting(model: self)
    @Published private var activeConversationID: UUID?
    var commandTab: ConversationTab {
        if let paletteTarget { return paletteTarget.tab }
        if let composerSheetTab, composerSheetTab.id == activeConversationID { return composerSheetTab }
        if let sheetTab, sheetTab.id == activeConversationID { return sheetTab }
        return focused
    }
    func focusConversation(_ tab: ConversationTab) {
        if activeConversationID != tab.id { activeConversationID = tab.id }
        if tab === sheetTab, isSheetPreview {
            tab.store.noteVisible()
            return
        }
        if let pane = pane(holding: tab.id) { focus(pane.id) }
        noteSelected(tab)
    }
    func endPreviewFocus() { activeConversationID = nil }

    var conversationTabs: [ConversationTab] {
        allTabs.compactMap { $0 as? ConversationTab } + [sheetTab, composerSheetTab].compactMap { $0 }
    }
    func conversationTab(for store: ConversationStore?) -> ConversationTab {
        store.flatMap { store in conversationTabs.first { $0.store === store } } ?? commandTab
    }
    var draftHandlers: [AnyCancellable] = []
    private(set) lazy var composerDrafts = ComposerDrafts(device: application)
    var remoteDrafts: [String: ComposerDrafts] = [:]
    @Published var composerMinimumHeight = ComposerTextView.minimumHeight + 54
    var restoredComposerDraft: ComposerModel?
    private let toolLayout = CurrentValueSubject<ToolWindowLayout, Never>(ToolWindowLayout())
    @Published var namedWindow: NamedWorkspaceWindow?
    var workspaceFrame: ToolFrame?
    var toolLayouts: AnyPublisher<ToolWindowLayout, Never> { toolLayout.eraseToAnyPublisher() }
    var tools: ToolWindowLayout {
        get { toolLayout.value }
        set {
            let oldValue = tools
            guard newValue != oldValue else { return }
            toolLayout.send(newValue)
            if let previousOwner = composerOwner(for: focused, tools: oldValue), let owner = composerOwner(for: focused), previousOwner != owner {
                let previous = drafts(for: focused.store.device).model(for: previousOwner, tab: focused)
                drafts(for: focused.store.device).move(previous, to: owner, tab: focused)
            }
            detached.sync()
        }
    }
    var outlinePresentation: OutlinePresentation { tools.outlinePresentation ?? .popover }
    @Published var outlinePopover = false
    @Published var agentsPopover = false
    @Published var backgroundTasksPopover = false
    let backgroundConversations = WindowBackgroundConversations()
#if VELUNE_DEV_CHECKS
    var hasBackgroundResumeForCheck: Bool { backgroundConversations.hasResumeForCheck }
#endif
    @Published var listSearch = ""
    var openWorkspaceWindow: ((ConversationWindowKind, WindowSeed, NSRect?) -> Void)?
    @Published private(set) var palette: PaletteMode?
    private(set) var paletteTarget: (tab: ConversationTab, editor: UUID)?
    weak var palettePresenter: WorkspacePalettePresenter?

    func showPalette(_ mode: PaletteMode) {
        if palette == mode { return closePalette() }
        if palette == nil { paletteTarget = (commandTab, focusedEditor.id) }
        palette = mode
        palettePresenter?.show(mode, model: self)
    }

    func closePalette(restoreFocus: Bool = true) {
        guard palette != nil else { return }
        palette = nil
        palettePresenter?.close(restoreFocus: restoreFocus)
        paletteTarget = nil
    }

    @Published var showsShortcutHelp = false
    @Published var pinned = false
    let kind: ConversationWindowKind
    private(set) lazy var detached = DetachedTools(model: self)

    var onBringWindowToFront: (() -> Void)?
    init(application: DeviceStore, kind: ConversationWindowKind, hub: DeviceHub? = nil, registerInWorkspace: Bool = true) {
        self.application = application
        self.kind = kind
        self.hub = hub
        list = ConversationStore(device: application)
        let store = ConversationStore(device: application)
        let first = ConversationTab(store: store, start: kind == .workspace ? .firstOrDraft : .draft)
        workspace = WorkspaceLayout(tab: first.id)
        editors = [first.id: first]
        panes = [:]
        syncPanes()
        follow(first)
        if registerInWorkspace { Self.registry.register(self) }
        sheetObservation = sheets.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }
        conversationObservation = objectWillChange.sink { [weak self] in
            DispatchQueue.main.async { self?.refreshConversationObservations() }
        }
        attachDraftHandlers(composerDrafts)
        aggregated.onIntentChanged = { [weak self] in self?.persistWorkspace() }
        workspacePersistence = Publishers.MergeMany([
            $workspace.dropFirst().map { _ in () }.eraseToAnyPublisher(),
            $tabConversations.dropFirst().map { _ in () }.eraseToAnyPublisher(),
            workspaceTitleChanged.eraseToAnyPublisher(),
            $tabsRevision.dropFirst().map { _ in () }.eraseToAnyPublisher(),
            toolLayouts.dropFirst().map { _ in () }.eraseToAnyPublisher(),
            $pinned.dropFirst().map { _ in () }.eraseToAnyPublisher(),
        ]).debounce(for: .milliseconds(150), scheduler: RunLoop.main)
            .sink { [weak self] in self?.persistWorkspace() }
    }

    private func refreshConversationObservations() {
        var seen: Set<ObjectIdentifier> = []
        for device in [application] + conversationTabs.map({ $0.store.device }) {
            if seen.insert(ObjectIdentifier(device)).inserted { device.refreshConversationObservation() }
        }
    }

    var focusedPane: Pane { panes[focusedPaneID]! }
    var focusedEditor: EditorTab { focusedPane.selected }
    var hasConversationFocus: Bool { focusedEditor is ConversationTab }
    var visibleConversation: ConversationTab? { artifactSheet == nil ? (composerSheetTab ?? sheetTab ?? (focusedEditor as? ConversationTab)) : nil }
    var canTargetConversation: Bool { artifactSheet == nil && (sheetTab != nil || composerSheetTab != nil || hasConversationFocus) }
    private weak var lastConversation: ConversationTab?
    private lazy var emptyConversation = makeTab(opening: nil)
    var focused: ConversationTab { (focusedEditor as? ConversationTab) ?? lastConversation ?? allTabs.compactMap({ $0 as? ConversationTab }).first ?? emptyConversation }
    func noteSelected(_ editor: EditorTab) {
        guard let tab = editor as? ConversationTab else { return }
        lastConversation = tab
        if composerOwner(for: tab) != nil { drafts(for: tab.store.device).focus(tab) }
        tab.store.noteFocused()
        tab.store.noteVisible()
    }
    var isSplit: Bool { workspace.isSplit }
    var orderedPanes: [Pane] { workspace.groupIDs.compactMap { panes[$0] } }
    var allTabs: [EditorTab] { workspace.tabIDs.compactMap { editors[$0] } }
    var tabCount: Int { workspace.tabCount }

    private var sheetObservation: AnyCancellable?

    func start(_ launch: WindowLaunch, scene: SavedWindowLayout? = nil) {
        closed = false
        guard !started else { return }
        started = true
        defer {
            workspaceRestored = true
            persistWorkspace()
        }
        persistenceID = launch.id
        restore(launch, scene: scene)
    }

    func restoreTabIdentities(from saved: SavedWindowLayout) {
        tabConversations = saved.conversations
        tabDevices = saved.conversationDevices ?? [:]
    }

    func replaceEditor(_ tab: ConversationTab, with replacement: ConversationTab) {
        subscriptions[tab.id] = nil
        editors[tab.id] = replacement
        tab.close()
        follow(replacement)
        syncPanes()
        noteShown(replacement, replacing: tab)
    }

    func noteTabsChanged() { tabsRevision &+= 1 }

    func insert(_ tab: EditorTab, by change: (inout WorkspaceLayout) -> Void) {
        editors[tab.id] = tab
        show(tab.id, by: change)
    }

    func replaceEditors(_ replacement: [EditorTab], layout: WorkspaceLayout) {
        for tab in allTabs { tab.close() }
        subscriptions = [:]
        editors = Dictionary(uniqueKeysWithValues: replacement.map { ($0.id, $0) })
        workspace = layout
        editors = editors.filter { layout.contains(tab: $0.key) }
        syncPanes()
        replacement.forEach(follow)
        tabsRevision &+= 1
    }

    private func changeLayout(_ change: (inout WorkspaceLayout) -> Void) {
        var next = workspace
        change(&next)
        guard next != workspace else { return }
        let tabsChanged = next.groups != workspace.groups
        workspace = next
        let named = Set(next.tabIDs)
        editors = editors.filter { named.contains($0.key) }
        syncPanes()
        for id in next.tabIDs where subscriptions[id] == nil { editors[id].map(follow) }
        if tabsChanged { tabsRevision &+= 1 }
    }

    private func syncPanes() {
        var next: [UUID: Pane] = [:]
        for id in workspace.groupIDs {
            let group = workspace.groups[id]!
            let tabs = group.tabs.compactMap { editors[$0] }
            guard !tabs.isEmpty else { continue }
            let selected = editors[group.selected] == nil ? tabs[0].id : group.selected
            if let pane = panes[id] { pane.show(tabs, selected: selected); next[id] = pane }
            else { next[id] = Pane(id: id, tabs: tabs, selected: selected) }
        }
        if Set(next.keys) != Set(panes.keys) { panes = next }
    }

    private func noteShown(_ tab: EditorTab, replacing previous: EditorTab?) {
        if let previous = previous as? ConversationTab, previous !== tab, let next = tab as? ConversationTab, previous.composer.isFocused {
            next.composer.focusWhenShown()
        }
        tab.activate()
    }

    func show(_ tab: UUID, by change: (inout WorkspaceLayout) -> Void) {
        let before = workspace.groups.mapValues(\.selected)
        changeLayout(change)
        guard let group = workspace.group(holding: tab), let editor = editors[tab] else { return }
        noteShown(editor, replacing: before[group].flatMap { editors[$0] })
    }

    func show(_ tab: UUID) { show(tab) { $0.select(tab) } }

    func insertTab(_ tab: EditorTab, in group: UUID? = nil, at index: Int? = nil) {
        guard !workspace.contains(tab: tab.id) else { return }
        editors[tab.id] = tab
        show(tab.id) { $0.insert(tab.id, in: group, at: index) }
    }

    var afterShownTab: Int? {
        let group = workspace.focusedGroup
        return group.tabs.firstIndex(of: group.selected).map { $0 + 1 }
    }

    private func take(_ tab: UUID) {
        guard let group = workspace.group(holding: tab), workspace.groups[group]!.tabs.count > 1 else { return }
        let taken = editors[tab], shown = workspace.groups[group]!.selected
        changeLayout { $0.remove(tab) }
        guard let now = workspace.groups[group]?.selected, now != shown, let editor = editors[now] else { return }
        noteShown(editor, replacing: taken)
    }

    func noteFocus(from before: UUID) {
        if focusedPaneID != before { noteSelected(focusedEditor) }
    }

    func split(_ axis: PaneSplit.Axis, opening address: ConversationAddress? = nil) {
        if let address, select(showing: address) { return }
        addPane(with: makeTab(opening: address), beside: focusedPaneID, edge: axis == .horizontal ? .trailing : .bottom)
    }

    func selectTab(_ id: UUID) {
        guard let pane = pane(holding: id) else { return }
        if pane.selectedID != id, let tab = pane.tabs.first(where: { $0.id == id }) as? ConversationTab,
           !(pane.selected is ArtifactTab && tab === lastConversation) {
            navigateComposer(to: tab.store.selectedConversationID ?? tab.store.loadedConversationID ?? "tab:\(id)", tab: tab)
        }
        show(id)
        noteSelected(focusedEditor)
    }

    func selectTab(at position: Int) {
        guard position > 0, position <= focusedPane.tabs.count else { return }
        selectTab(focusedPane.tabs[position - 1].id)
    }

    func selectNeighbourTab(forward: Bool) {
        let pane = focusedPane
        guard pane.tabs.count > 1, let index = pane.tabs.firstIndex(where: { $0.id == pane.selectedID }) else { return }
        selectTab(pane.tabs[(index + (forward ? 1 : pane.tabs.count - 1)) % pane.tabs.count].id)
    }

    enum LastTabPolicy {
        case keep
        case close
        case leave
    }

    var hasToolWindows: Bool { ToolWindowKind.allCases.contains(where: tools.isOpen) }

    var canMoveTabToNewWindow: Bool { tabCount > 1 || hasToolWindows }

    func detach(_ id: UUID, emptying: LastTabPolicy) -> EditorTab? {
        if let sheet = artifactSheet, sheet.id == id { closeArtifactSheet(); return sheet }
        guard let group = workspace.group(holding: id), let tab = editors[id] else { return nil }
        if let tab = tab as? ConversationTab, !tab.store.isSideChat, let conversationID = tab.store.loadedConversationID {
            tab.composer = drafts(for: tab.store.device).model(for: .conversation(conversationID), tab: tab)
        }
        if workspace.groups[group]!.tabs.count > 1 {
            take(id)
            if group == focusedPaneID { noteSelected(focusedEditor) }
        } else if isSplit {
            removePane(group)
        } else {
            switch emptying {
            case .keep: return nil
            case .close where (tab as? ConversationTab)?.isBlank != true,
                 .leave where hasToolWindows:
                insertTab(makeTab(opening: nil), in: group)
                take(id)
                noteSelected(focusedEditor)
            case .close, .leave: window?.close()
            }
        }
        forgetTab(id)
        tabsRevision &+= 1
        return tab
    }

    func forgetTab(_ id: UUID) {
        subscriptions[id] = nil
        tabConversations[id] = nil
    }

    func removePane(_ id: UUID) {
        guard isSplit, workspace.groups[id] != nil else { return }
        let previous = composer(for: focused)
        let previousOwner = composerOwner(for: focused)
        let before = focusedPaneID
        changeLayout { $0.closeGroup(id) }
        if before == id { noteSelected(focusedEditor) }
        if !tools.panesHaveComposer, let previousOwner, let owner = composerOwner(for: focused), previousOwner != owner {
            drafts(for: focused.store.device).move(previous, to: owner, tab: focused)
        }
    }

    func addPane(with tab: EditorTab, beside target: UUID, edge: PaneEdge) {
        preservingComposerLayout = true
        defer { preservingComposerLayout = false }
        let previous = composer(for: focused)
        let previousOwner = composerOwner(for: focused)
        editors[tab.id] = tab
        changeLayout { $0.addGroup(with: tab.id, beside: target, edge: edge) }
        tab.activate()
        noteSelected(tab)
        let inputTarget = (tab as? ConversationTab) ?? focused
        if !tools.panesHaveComposer, let previousOwner, let owner = composerOwner(for: inputTarget), previousOwner != owner {
            drafts(for: inputTarget.store.device).move(previous, to: owner, tab: inputTarget)
        }
    }

    func adopt(_ tab: EditorTab) {
        if let tab = tab as? ConversationTab, !tab.store.isSideChat, let conversationID = tab.store.loadedConversationID { drafts(for: tab.store.device).adopt(tab.composer, conversationID: conversationID, tab: tab) }
        follow(tab)
        tabsRevision &+= 1
    }

    weak var paneGrid: PaneGridView?
    var window: NSWindow? { paneGrid?.window }

    func focus(_ id: UUID) {
        guard workspace.groups[id] != nil, focusedPaneID != id else { return }
        changeLayout { $0.focus(id) }
        noteSelected(focusedEditor)
    }

    func focusNeighbour(forward: Bool) {
        let order = layout.paneIDs
        guard order.count > 1, let index = order.firstIndex(of: focusedPaneID) else { return }
        focus(order[(index + (forward ? 1 : order.count - 1)) % order.count])
        window?.makeFirstResponder(nil)
        guard let tab = focusedEditor as? ConversationTab else { return }
        switch tools[.composer].place {
        case .builtIn:
            composer(for: tab).focusWhenShown()
        case .docked where tools.isOpen(.composer):
            composer(for: tab).focusWhenShown()
        default:
            tab.focusTranscript()
        }
    }

    func resize(at path: [Int], fractions: [Double]) {
        changeLayout { $0.resize(at: path, fractions: fractions) }
    }

    func view(of pane: UUID) -> NSView? { paneGrid?.paneView(pane) }

    private func follow(_ editor: EditorTab) {
        guard let tab = editor as? ConversationTab, !tab.store.isSideChat else { return }
        watchExecution(of: tab.store)
        noteTabDevice(tab)
        var watches = Set<AnyCancellable>()
        Publishers.Merge(tab.objectWillChange, tab.store.objectWillChange)
            .debounce(for: .milliseconds(150), scheduler: RunLoop.main)
            .map { [weak tab] in
                tab.flatMap { tab in tab.store.selectedConversationID.flatMap(tab.knownTitle(for:)) }
            }
            .removeDuplicates()
            .sink { [weak self] _ in self?.workspaceTitleChanged.send() }
            .store(in: &watches)
        tab.store.composerEvents.sink { [weak self, weak tab] navigation in
            guard let self, let tab else { return }
            if case let .created(previous, id, runtimeID, input) = navigation {
                self.drafts(for: tab.store.device).reassociate(input, from: previous, to: id, runtimeID: runtimeID, targetTab: tab, publish: false)
                return
            }
            if case .creationTargetChanged = navigation { self.persistWorkspace(); return }
            guard !self.preservingComposerLayout else { return }
            guard tab === self.focused else { return }
            let id: String
            switch navigation {
            case .conversation(let conversation): id = conversation
            case .newConversation: id = tab.store.loadedConversationID ?? ConversationStore.legacyNewConversationID
            case .created, .creationTargetChanged: return
            }
            self.navigateComposer(to: id, tab: tab)
            self.objectWillChange.send()
        }.store(in: &watches)
        tab.store.selectedConversationChanges.sink { [weak self] id in
            guard let self else { return }
            DispatchQueue.main.async { [weak self, weak tab] in
                guard let self, let tab else { return }
                self.drafts(for: tab.store.device).removeConversations(tab.store.device.directory.deletedIDs)
                if tab === self.focused, let id, tab.store.loadedConversationID == id, tab.store.selectedConversationID == id,
                   let restored = self.restoredComposerDraft {
                    self.restoredComposerDraft = nil
                    if let owner = self.composerOwner(for: tab) { self.drafts(for: tab.store.device).move(restored, to: owner, tab: tab) }
                }
            }
            if self.tabConversations[tab.id] != id {
                self.closeSideChats(from: tab.id)
                self.tabConversations[tab.id] = id
                self.noteTabDevice(tab)
            }
        }.store(in: &watches)
        subscriptions[tab.id] = watches
    }

    func find() {
        find(in: WorkspaceWindows.shared.commandKeyWindow, tab: commandTab)
    }

    func find(in host: NSWindow?, tab: ConversationTab) {
        if let list = host?.focusedControl?.enclosingController(SessionListViewController.self),
           list.model === self, list.visible {
            list.header.focusSearch()
        } else { tab.beginFind() }
    }

    var listBrowser: ConversationBrowser {
        get {
            var value = ConversationBrowser()
            if let preferences = aggregated.browserPreferences ?? aggregated.filteredDevice.store.directory.preferences {
                value.restore(preferences)
            }
            return value
        }
        set { aggregated.setBrowserPreferences(newValue.preferences) }
    }

    func handleMouseDown(_ event: NSEvent) -> NSEvent? { pointerRouting.handleMouseDown(event) }
}
