import SwiftUI
import Combine

struct WindowRoute: Hashable, Codable {
    struct TabMove: Hashable, Codable {
        let window: String
        let tab: UUID
    }

    var id = UUID().uuidString
    var peer: String?
    var target: ConversationTarget?
    var tabMove: TabMove?
    var inheritedList: Data?
    var namedWindow: String?
}

@MainActor
final class WindowStore: ObservableObject {
    private static let connectedWindows = NSMapTable<NSString, WindowStore>.strongToWeakObjects()
    private static var pendingNamedRoutes: [String: WindowRoute] = [:]

    private struct Activity: Equatable {
        let peers: Set<String>
        let foreground: Bool
    }

    let id: String
    let client: RemoteClient
    let directory: DeviceDirectory
    private let restoration: WindowRestoration
    private let defaults: UserDefaults
    @Published var filter: String? {
        didSet {
            guard oldValue != filter else { return }
            listIntent.filter = filter
            updateRecentList { $0.filter = filter }
            persist()
        }
    }
    @Published private(set) var listIntent: WindowListIntent
    @Published private(set) var namedWindow: NamedWorkspaceWindow?
    private(set) var interface: WindowInterface
    @Published private var workspace = WorkspaceLayout()
    private var models: [ConversationTarget: ConversationModel] = [:]
    private var inputs: WindowInputs
    private var observation: AnyCancellable?
    private var activity: Activity?
    private var activityTask: Task<Void, Never>?
    private(set) var executionChoice: WindowExecutionChoice?
    private var projectAgents: [String: [String: String]] = [:]
    private let executionOrder = ComposerExecutionOrder()
    private var discarded = false
    var filterTitle: String { filter.map(directory.deviceName) ?? L10n.text("全部设备") }

    var layout: WorkspaceLayout { workspace }
    var focusedGroup: PaneGroup { layout.focusedGroup }
    var focusedTab: WorkspaceTab? { layout.focusedTab }
    var selected: ConversationTarget? { focusedTab?.target }
    var currentModel: ConversationModel? { selected.map(model(for:)) }
    func openModels(on peer: String) -> [ConversationModel] {
        var seen = Set<ConversationTarget>()
        return layout.groups.flatMap(\.tabs).map(\.target)
            .filter { $0.peer == peer && seen.insert($0).inserted }
            .compactMap(existingModel)
    }
    private static let lastNewPeerKey = "lastNewConversationPeer"

    /// Candidates are in pairing order. A disconnected device may still have
    /// a cached list and Harnesses, but shouldn't mask another usable device.
    func preferredPeer(among candidates: [String]) -> String? {
        let available = candidates.filter { $0 == "preview" || directory.isConnected($0) }
        if let peer = selected?.peer, available.contains(peer) { return peer }
        if let filter { return available.contains(filter) ? filter : nil }
        return applicationPeer(among: available)
    }

    func applicationPeer(among candidates: [String]) -> String? {
        let available = candidates.filter { $0 == "preview" || directory.isConnected($0) }
        if let last = defaults.string(forKey: Self.lastNewPeerKey), available.contains(last) { return last }
        return available.first
    }

    init(route: WindowRoute, directory: DeviceDirectory, defaults: UserDefaults = .standard) {
        id = route.id; client = RemoteClient(); self.directory = directory; self.defaults = defaults
        let (saved, restoration) = WindowRestoration.restore(route: route, defaults: defaults) {
            guard let move = route.tabMove, let target = route.target,
                  let source = Self.connectedWindows.object(forKey: move.window as NSString) else { return nil }
            return source.handoff(tab: move.tab, target: target)
        }
        self.restoration = restoration
        namedWindow = saved.namedWindow
        interface = saved.interface ?? WindowInterface()
        executionChoice = saved.executionChoice
        projectAgents = saved.projectAgents ?? [:]
        let initialList = saved.listIntent ?? WindowListIntent.recent(in: defaults)
        _listIntent = Published(wrappedValue: initialList)
        _filter = Published(wrappedValue: initialList.filter)
        inputs = WindowInputs(saved)
        var restoredLayout = saved.restoredLayout()
        restoredLayout.normalize()
        _workspace = Published(wrappedValue: restoredLayout)
        observation = directory.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
        prepareShownModels()
        Self.connectedWindows.setObject(self, forKey: id as NSString)
    }

    func lastProjectAgent(_ project: String, peer: String) -> String? {
        let key = "lastProjectAgent." + peer
        return projectAgents[peer]?[project] ?? defaults.dictionary(forKey: key)?[project] as? String
    }

    func rememberProjectAgent(_ agent: String, project: String, peer: String) {
        guard peer != "preview" else { return }
        let key = "lastProjectAgent." + peer
        var previous = defaults.dictionary(forKey: key) ?? [:]
        previous[project] = agent
        defaults.set(previous, forKey: key)
    }

    func model(for target: ConversationTarget) -> ConversationModel {
        if let cached = models[target] { return cached }
        let model = ConversationModel(client: client, target: target)
        inputs.restore(model)
        model.problemContext = L10n.text("{0}（{1}）", target.title, directory.deviceName(target.peer))
        model.onComposerChange = { [weak self] model in self?.save(model) }
        model.onIdentityChange = { [weak self] model in self?.adopt(model) }
        model.composer.applicationChoice = { [defaults] runtime in
            Self.applicationChoice(for: runtime, peer: target.peer, defaults: defaults)
        }
        model.composer.executionConfirmations = directory.executionConfirmations
        model.composer.executionOrders = (executionOrder, directory.executionOrder)
        model.composer.recordExecution = { [weak self, defaults, order = directory.executionOrder] event, destination, choice in
            let peer = event.peerId ?? target.peer
            if peer != "preview", order.acceptApplication(event: event) {
                if order.acceptWindow(event: event) { defaults.set(peer, forKey: Self.lastNewPeerKey) }
                if let data = try? JSONEncoder().encode(choice) {
                    defaults.set(data, forKey: Self.executionKey(choice.runtimeId, peer: peer))
                }
                if let project = destination.project { self?.rememberProjectAgent(choice.runtimeId, project: project, peer: peer) }
            }
            self?.storeExecution(event, destination: destination, choice: choice, peer: peer)
        }
        models[target] = model
        return model
    }

    #if DEBUG
    func installPreview(_ model: ConversationModel, for target: ConversationTarget) { models[target] = model }
    #endif

    private func prepareShownModels() {
        for group in layout.groups { if let target = group.shown?.target { _ = model(for: target) } }
    }

    /// All layout changes pass here: normalized, saved, and shown models ready.
    func mutate(_ change: (inout WorkspaceLayout) -> Void) { mutate(removingStateFor: [], change) }

    private func mutate(removingStateFor detached: Set<ConversationTarget>, _ change: (inout WorkspaceLayout) -> Void) {
        var next = workspace
        change(&next)
        next.normalize()
        guard next != workspace else { return }
        if let model = currentModel { inputs.remember(model) }
        for target in detached {
            let model = models.removeValue(forKey: target)
            model?.onComposerChange = nil
            model?.onIdentityChange = nil
            inputs.remove(target)
        }
        workspace = next
        prepareShownModels()
        persist()
    }

    func open(_ target: ConversationTarget, _ placement: OpenPlacement = .current) {
        mutate { $0.open(target, placement) }
    }
    func retarget(tab id: UUID, to target: ConversationTarget) {
        mutate { $0.retarget(tab: id, to: target) }
    }
    func split(_ axis: SplitAxis) { mutate { $0.split(axis) } }
    func moveToSplit(_ tabID: UUID, axis: SplitAxis) { mutate { $0.moveToSplit(tabID, axis: axis) } }
    func canSplit(tab tabID: UUID?, beside group: UUID) -> Bool { layout.canSplit(tab: tabID, beside: group) }
    func drop(tab tabID: UUID, on group: UUID, zone: PaneDropZone, at index: Int? = nil) { mutate { $0.drop(tab: tabID, on: group, zone: zone, at: index) } }
    func drop(_ target: ConversationTarget, on group: UUID, zone: PaneDropZone) { mutate { $0.drop(target, on: group, zone: zone) } }
    func resize(at path: [Int], fractions: [Double]) { mutate { $0.resize(at: path, fractions: fractions) } }
    func select(tab id: UUID) { mutate { $0.select(tab: id) } }
    func focus(group id: UUID) { mutate { $0.focus(group: id) } }
    func close(tab id: UUID) { mutate { $0.close(tab: id) } }
    func closeOtherTabs(_ id: UUID) { mutate { $0.closeOtherTabs(id) } }
    func closeGroup(_ id: UUID) { mutate { $0.closeGroup(id) } }
    var canReopenClosedTab: Bool { layout.canReopenClosedTab }
    func reopenClosedTab() { mutate { $0.reopenClosedTab() } }
    func selectTab(at position: Int) { mutate { $0.selectTab(at: position) } }
    func selectNeighbourTab(forward: Bool) { mutate { $0.selectNeighbourTab(forward: forward) } }
    func focusNeighbourGroup(forward: Bool) { mutate { $0.focusNeighbourGroup(forward: forward) } }
    var canGoBack: Bool { layout.canGoBack }
    var canGoForward: Bool { layout.canGoForward }
    func back() { mutate { $0.back() } }
    func forward() { mutate { $0.forward() } }

    func title(of target: ConversationTarget) -> String {
        models[target]?.title ?? target.title
    }
    func tabTitle(_ tab: WorkspaceTab, in group: PaneGroup) -> String {
        let title = title(of: tab.target)
        guard group.tabs.contains(where: { $0.id != tab.id && self.title(of: $0.target) == title }) else { return title }
        let suffix = tab.target.conversation.map { String($0.suffix(8)) } ?? directory.deviceName(tab.target.peer)
        return L10n.text("{0}（{1}）", title, suffix)
    }

    func existingModel(_ target: ConversationTarget) -> ConversationModel? { models[target] }

    func routeForMovingTab(_ id: UUID) -> WindowRoute? {
        guard let tab = workspace.groups.lazy.flatMap(\.tabs).first(where: { $0.id == id }),
              tab.target.conversation != nil else { return nil }
        return WindowRoute(peer: filter, target: tab.target, tabMove: .init(window: self.id, tab: id), inheritedList: try? JSONEncoder().encode(listIntent))
    }

    func newWindowRoute(target: ConversationTarget? = nil) -> WindowRoute {
        WindowRoute(peer: filter, target: target, inheritedList: try? JSONEncoder().encode(listIntent))
    }

    private func updateRecentList(_ change: (inout WindowListIntent) -> Void) {
        var recent = WindowListIntent.recent(in: defaults)
        change(&recent)
        if let data = try? JSONEncoder().encode(recent) { defaults.set(data, forKey: WindowListIntent.recentKey) }
    }

    func setBrowserIntent(from before: BrowserIntent, to after: BrowserIntent, peer: String) {
        guard before != after else { return }
        listIntent.peers[peer] = (listIntent.peers[peer] ?? before).applyingEdit(from: before, to: after)
        updateRecentList { recent in
            recent.peers[peer] = (recent.peers[peer] ?? before).applyingEdit(from: before, to: after)
        }
        persist()
    }


    func setAllDevicePresentation(_ presentation: ListPresentation) {
        guard listIntent.allDevicePresentation != presentation else { return }
        listIntent.allDevicePresentation = presentation
        updateRecentList { $0.allDevicePresentation = presentation }
        persist()
    }

    func setForkCollapsed(_ key: String, _ collapsed: Bool) {
        if collapsed { listIntent.collapsedForks.insert(key) } else { listIntent.collapsedForks.remove(key) }
        updateRecentList {
            if collapsed { $0.collapsedForks.insert(key) } else { $0.collapsedForks.remove(key) }
        }
        persist()
    }

    /// Seed the destination before detaching anything from the source.
    private func handoff(tab id: UUID, target: ConversationTarget) -> TabHandoff? {
        let tabs = workspace.groups.flatMap(\.tabs)
        guard let tab = tabs.first(where: { $0.id == id && $0.target == target }) else { return nil }
        let moving = tab.targets
        let staying = Set(tabs.filter { $0.id != id }.flatMap(\.targets))
        let detached = moving.subtracting(staying)
        var record = inputs.recordForMove(tab, filter: filter, detached: detached, models: models)
        record.listIntent = listIntent
        return TabHandoff(record: record) {
            self.mutate(removingStateFor: detached) { $0.detach(tab: id) }
        }
    }

    // MARK: Persistence

    private func adopt(_ model: ConversationModel) {
        guard model.snapshot != nil else { return }
        let target = model.currentTarget
        models[target] = model
        if model.target != target {
            models[model.target] = nil
            inputs.remove(model.target)
        }
        workspace.replaceTargets(model.target, with: target)
        save(model)
    }
    private func save(_ model: ConversationModel) {
        inputs.remember(model)
        persist()
    }

    func persist() {
        guard !client.isClosed, !discarded else { return }
        func finish(_ error: Error? = nil) {
            guard filter != "preview" else { return }
            ProblemStore.shared.finishSynchronous(key: "window-save:" + id, source: "保存窗口", context: filterTitle, error: error)
        }
        do {
            var record = inputs.record(filter: filter, layout: workspace)
            record.listIntent = listIntent
            record.executionChoice = executionChoice
            record.projectAgents = projectAgents.isEmpty ? nil : projectAgents
            record.namedWindow = namedWindow
            record.interface = interface
            try restoration.save(record)
            finish()
        } catch { finish(error) }
    }

    private static func executionKey(_ runtime: String, peer: String) -> String {
        "composer.lastChoice.\(peer).\(runtime)"
    }

    private static func applicationChoice(for runtime: String, peer: String, defaults: UserDefaults) -> RuntimeComposerChoices? {
        defaults.data(forKey: executionKey(runtime, peer: peer)).flatMap { try? JSONDecoder().decode(RuntimeComposerChoices.self, from: $0) }
    }

    private func storeExecution(_ event: ComposerExecutionEvent, destination: DraftDestination,
                                choice: RuntimeComposerChoices, peer: String) {
        guard !discarded, executionOrder.acceptWindow(event: event) else { return }
        executionChoice = WindowExecutionChoice(peer: peer, destination: destination, choice: choice.lastChosen, kind: choice.runtimeType)
        if let project = destination.project { projectAgents[peer, default: [:]][project] = choice.runtimeId }
        persist()
    }

    func discardIntent() {
        discarded = true
        restoration.discardIntent()
    }

    func associateScene(_ session: String) {
        defaults.set(id, forKey: "workspace.scene." + session)
        if let namedWindow {
            persist()
            Self.pendingNamedRoutes[namedWindow.id] = nil
        }
    }

    func updateInterface(_ change: (inout WindowInterface) -> Void) {
        change(&interface)
        persist()
    }

    var namedWindows: [NamedWorkspaceWindow] { restoration.namedWindows() }

    func saveWindow(named name: String, asCopy: Bool) {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !discarded, !name.isEmpty else { return }
        namedWindow = NamedWorkspaceWindow(id: (asCopy ? nil : namedWindow?.id) ?? UUID().uuidString, name: name)
        persist()
    }

    func deleteNamed(_ id: String) {
        restoration.deleteNamed(id)
        for store in Self.connectedWindows.objectEnumerator()?.allObjects.compactMap({ $0 as? WindowStore }) ?? []
            where store.namedWindow?.id == id {
            store.namedWindow = nil
            store.persist()
        }
    }

    func openNamed(_ id: String, open: (WindowRoute) -> Void) {
        guard namedWindows.contains(where: { $0.id == id }) else { return }
        if let session = UIApplication.shared.openSessions.first(where: {
            WindowRestoration.namedWindow(inScene: $0.persistentIdentifier, defaults: defaults) == id
        }) {
            Task {
                let work = await ProblemStore.shared.begin()
                UIApplication.shared.requestSceneSessionActivation(session, userActivity: nil, options: nil) { error in
                    Task { @MainActor in ProblemStore.shared.record(error, source: "打开窗口", context: id, work: work, key: "open-window:" + id) }
                }
            }
        } else {
            let route = Self.pendingNamedRoutes[id] ?? WindowRoute(namedWindow: id)
            Self.pendingNamedRoutes[id] = route
            open(route)
        }
    }

    static func discardScene(_ session: String) {
        let defaults = UserDefaults.standard
        let key = "workspace.scene." + session
        guard let id = defaults.string(forKey: key) else { return }
        if let store = connectedWindows.object(forKey: id as NSString) { store.discardIntent() }
        else { WindowRestoration.discardIntent(id: id, defaults: defaults) }
        defaults.removeObject(forKey: key)
    }
    private func saveVisiblePanes() {
        for group in workspace.groups {
            if let target = group.shown?.target, let model = existingModel(target) { inputs.remember(model) }
        }
        persist()
    }

    func setActive(_ foreground: Bool) {
        guard !client.isClosed else { return }
        let next = Activity(peers: Set(directory.peers.map(\.peerId)), foreground: foreground)
        guard next != activity else { return }
        if !foreground, activity?.foreground == true { saveVisiblePanes() }
        activity = next
        directory.activity(window: client.viewID, active: foreground)
        activityTask?.cancel()
        let context = filterTitle
        let windowID = id
        activityTask = Task { [client] in
            let work = await ProblemStore.shared.begin()
            do {
                try await client.activity(peers: next.peers, foreground: foreground)
                ProblemStore.shared.recover(key: "window-activity:" + windowID, work: work)
            }
            catch is CancellationError {}
            catch { ProblemStore.shared.record(error, source: "设备活动", context: context, work: work, key: "window-activity:" + windowID) }
        }
    }

    func disconnect() {
        saveVisiblePanes()
        activityTask?.cancel()
        directory.activity(window: client.viewID, active: false)
        if Self.connectedWindows.object(forKey: id as NSString) === self {
            Self.connectedWindows.removeObject(forKey: id as NSString)
        }
        client.close()
    }
    func perform(_ action: @escaping (RemoteClient) async throws -> Void) {
        Task {
            let work = await ProblemStore.shared.begin()
            do { try await action(client); await directory.refresh() }
            catch { ProblemStore.shared.record(error, source: "设备操作", context: filterTitle, work: work) }
        }
    }
    deinit {
        activityTask?.cancel()
        let directory = directory, viewID = client.viewID
        Task { @MainActor in directory.activity(window: viewID, active: false) }
    }
}
