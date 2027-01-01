#if VELUNE_DEV_CHECKS
import AppKit
import Foundation
import VeluneBindings

@MainActor func aggregatedListChecks() -> Never {
    let captureWindow = ProcessInfo.processInfo.environment["VELUNE_LIST_EVAL_WINDOW"] == "1"
    NSApplication.shared.setActivationPolicy(captureWindow ? .accessory : .prohibited)
    MacNativePersistenceGate.close()
    guard let path = ProcessInfo.processInfo.environment["VELUNE_EXPERIENCE_CHECK_HOME"] else {
        NativeCheck.fail("需要 VELUNE_EXPERIENCE_CHECK_HOME 合成检查目录")
    }
    let root = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL.resolvingSymlinksInPath()
    let temporary = URL(fileURLWithPath: "/tmp", isDirectory: true).resolvingSymlinksInPath()
    NativeCheck.require(path.hasPrefix("/") && root.path.hasPrefix(temporary.path + "/"),
                 "聚合检查目录必须位于 /tmp 下")
    // The check runner removes its private temporary directory after the process exits.
    let home = root.deletingLastPathComponent().appendingPathComponent("tmp", isDirectory: true)
        .appendingPathComponent("aggregated-list-\(UUID().uuidString)", isDirectory: true)
    try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    if ProcessInfo.processInfo.environment["VELUNE_LIST_EVAL"] == "1" {
        runListIntentEval()
    } else {
        runAggregatedListChecks(home: home)
    }
    exit(0)
}

@MainActor private func runAggregatedListChecks(home: URL) {
    func note(_ value: String) { FileHandle.standardError.write(Data((value + "\n").utf8)) }
    func wait(_ description: String = "聚合列表投影／设置落盘", _ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(3)
        while !condition() {
            guard Date() < deadline else { NativeCheck.fail("等待超时：\(description)") }
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
    }
    func group(_ key: ConversationGroupKey) -> ConversationGroup {
        ConversationGroup(key: key, name: nil, total: 0, loaded: 0, latestActivityUnixMs: nil, collapsed: false)
    }
    func snapshot(_ keys: [ConversationGroupKey]) -> ConfigurationSnapshot {
        var browser = ConversationBrowser()
        browser.grouping = .project
        browser.groupSort = .manual
        browser.groupOrder = keys
        return ConfigurationSnapshot(conversations: [], conversationGroups: keys.map(group), conversationProjects: [],
            workingDirectoryProjects: [:], showsArchived: false, historyFailures: [], gateways: [],
            runtimeInstances: [], runtimeTypes: [], modelTemplates: [],
            conversationBrowserLimits: ConversationBrowserLimits(page: 20, total: 200),
            outlinePresentation: .popover, linkedConversationOpening: .currentTab,
            usageDisplay: .used, contextUsageDisplay: .used, conversationBrowserPreferences: browser.preferences,
            statusLine: [], providerImportTypes: [], protocols: [], selectedRuntimeInstanceId: nil, runtimeAvailability: [:])
    }
    let a = ConversationGroupKey.project(path: "/synthetic-a")
    let b = ConversationGroupKey.project(path: "/synthetic-b")
    let c = ConversationGroupKey.project(path: "/synthetic-c")
    let localStore = DeviceStore.preview()
    let peerStore = DeviceStore.preview(peerID: "synthetic-peer")
    localStore.applyList(snapshot([.pinned, a, b, c]))
    peerStore.applyList(snapshot([.pinned, a, b]))
    let local = AggregatedListModel.Device(peerID: nil, store: localStore, name: "合成本机")
    let peer = AggregatedListModel.Device(peerID: peerStore.peerID, store: peerStore, name: "合成远端")
    let persistence = AggregatedListPersistence(home: home) { NativeCheck.fail($0.localizedDescription) }
    let model = AggregatedListModel(local: localStore, hub: nil, persistence: persistence)
    model.updateDevices([local, peer])
    func section(_ device: AggregatedListModel.Device, _ key: ConversationGroupKey) -> AggregatedListModel.Section {
        NativeCheck.unwrap(model.sections.first { $0.device.id == device.id && $0.key == key },
                           "设备 \(device.id) 未显示分组 \(key)")
    }
    func orderedIDs(_ value: AggregatedListModel) -> [String] {
        value.sections.filter { ConversationBrowser.orderable($0.key) }.map(\.id)
    }
    let localA = section(local, a), localB = section(local, b), localC = section(local, c)
    let peerA = section(peer, a), peerB = section(peer, b)
    NativeCheck.require(localA.id != peerA.id, "不同设备的同名组必须有独立身份")
    NativeCheck.require(localA.displayTitle(multipleDevices: true) == localA.title)
    NativeCheck.require(peerA.displayTitle(multipleDevices: false) == peerA.title)
    let pinnedSlots = model.sections.indices.filter { model.sections[$0].key == .pinned }
    model.move(peerB, before: localA)
    NativeCheck.require(orderedIDs(model) == [peerB.id, localA.id, localB.id, localC.id, peerA.id],
                 "首次手动排序应立即采用移动后的顺序")
    NativeCheck.require(model.groupOrder == orderedIDs(model))
    NativeCheck.require(pinnedSlots.allSatisfy { model.sections[$0].key == .pinned }, "固定组不能参与手动移动")
    let firstOrder = model.groupOrder
    model.move(localA, before: localA)
    NativeCheck.require(model.groupOrder == firstOrder, "拖到自身不能把组移到最后")
    note("PASS aggregated first move: moved order takes effect immediately; same-key device groups stay distinct; fixed groups and self drops are stable")

    localStore.applyList(snapshot([.pinned, a, c]))
    wait { !model.sections.contains { $0.id == localB.id } }
    model.move(localC, before: localA)
    let expected = [peerB.id, localC.id, localB.id, localA.id, peerA.id]
    NativeCheck.require(model.groupOrder == expected, "移动可见组必须保留未显示组的原槽位")
    localStore.applyList(snapshot([.pinned, a, b, c]))
    wait { orderedIDs(model) == expected }
    model.setCollapsed(localA, true)
    NativeCheck.require(model.isCollapsed(localA) && !model.isCollapsed(peerA))
    model.setFilter(.local)
    NativeCheck.require(model.sections.map(\.key) == [.pinned, a, b, c], "本机筛选不能套用跨设备顺序")
    model.move(localC, before: localA)
    NativeCheck.require(model.groupOrder == expected, "单设备移动由原浏览器负责")
    model.setFilter(.peer(peerStore.peerID!))
    NativeCheck.require(model.sections.map(\.key) == [.pinned, a, b], "远端筛选须保留执行端返回顺序")
    let file = home.appendingPathComponent("mac-aggregated-list.json")
    wait {
        guard let data = try? Data(contentsOf: file),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return false }
        return json["filter"] as? String == "peer:synthetic-peer"
            && json["groupOrder"] as? [String] == expected && json["collapsed"] as? [String] == [localA.id]
    }
    let reloaded = AggregatedListPersistence(home: home) { NativeCheck.fail($0.localizedDescription) }
    let saved = reloaded.intent
    NativeCheck.require(saved.filter == "peer:synthetic-peer" && saved.collapsed == [localA.id] && saved.groupOrder == expected)
    let restored = AggregatedListModel(local: localStore, hub: nil, persistence: reloaded)
    NativeCheck.require(restored.filter == .peer("synthetic-peer"), "先恢复筛选，等设备目录到达后再显示结果")
    restored.updateDevices([local, peer])
    NativeCheck.require(restored.isCollapsed(localA) && restored.sections.map(\.key) == [.pinned, a, b])
    NativeCheck.require(restored.groupOrder == expected)
    model.setFilter(.all)
    NativeCheck.require(orderedIDs(model) == expected)
    note("PASS aggregated filtering/persistence: hidden slots survive moves; each single-device view keeps its own order; saved choices decode and apply once the fixture supplies the device")

    let search = AggregatedListModel(local: localStore, hub: nil)
    search.updateDevices([local, peer])
    let peerList = search.search(for: peer)
    search.setSearchText("  synthetic needle  ")
    NativeCheck.require(peerList.searchText == "synthetic needle" && peerList.searchRead.results == nil)
    NativeCheck.require(search.sections.isEmpty, "等待搜索结果时不能把普通列表冒充搜索结果")
    let extraStore = DeviceStore.preview(peerID: "synthetic-new-peer")
    let extra = AggregatedListModel.Device(peerID: extraStore.peerID, store: extraStore, name: "新上线合成设备")
    search.updateDevices([local, peer, extra])
    NativeCheck.require(search.search(for: extra).searchText == "synthetic needle", "搜索期间新增设备也必须查询")
    search.setFilter(.peer("synthetic-peer"))
    NativeCheck.require(search.search(for: local).searchText == "synthetic needle" && peerList.searchText == "synthetic needle",
                 "设备筛选后仍须在其他设备上搜索置顶会话")
    search.setSearchText("")
    NativeCheck.require(peerList.searchText.isEmpty && peerList.searchRead.results == nil)
    NativeCheck.require(search.sections.map(\.key) == [.pinned, a, b])
    note("PASS aggregated search scope: new devices join active query; filter changes and clearing invalidate previous queries")

    let searchHome = home.appendingPathComponent("isolated-search-core", isDirectory: true)
    let transport = Transport(stateDirectory: searchHome, resourcesDirectory: Bundle.main.resourceURL!)
    try! transport.showAllOriginsForCheck()
    let runtimeID = "synthetic-sidebar-search"
    let agent = searchHome.appendingPathComponent("agent", isDirectory: true)
    let projects = agent.appendingPathComponent("projects/synthetic", isDirectory: true)
    try! FileManager.default.createDirectory(at: projects, withIntermediateDirectories: true)
    let nativeID = "00000000-0000-4000-8000-000000000001"
    let record: [String: Any] = ["type": "user", "uuid": "search-input", "parentUuid": NSNull(),
        "sessionId": nativeID, "cwd": "/synthetic", "timestamp": "2026-01-01T00:00:00Z",
        "message": ["role": "user", "content": "Synthetic sidebar search anchor"]]
    var bytes = try! JSONSerialization.data(withJSONObject: record)
    bytes.append(10)
    try! bytes.write(to: projects.appendingPathComponent(nativeID + ".jsonl"))
    let configuration = try! transport.list()
    for var runtime in configuration.runtimeInstances where runtime.enabled {
        runtime.enabled = false
        _ = try! transport.upsertRuntime(runtime)
    }
    _ = try! transport.upsertRuntime(RuntimeInstance(enabled: true, id: runtimeID, name: "搜索合成源",
        typeId: .claudeCode, gatewayId: configuration.gateways.first?.id ?? "default",
        settings: ["binary": "/synthetic/unused-agent", "nodeBinary": "/usr/bin/python3", "agentDir": agent.path]),
        execution: RuntimeExecution(transport: .local, home: .existing(path: searchHome.path), remoteResourcesDirectory: nil))
    let localSearchStore = DeviceStore(transport: transport)
    localSearchStore.applyList(try! transport.list())
    let peerScopeHome = home.appendingPathComponent("isolated-scope-peer", isDirectory: true)
    let peerTransport = Transport(stateDirectory: peerScopeHome, resourcesDirectory: Bundle.main.resourceURL!)
    try! peerTransport.showAllOriginsForCheck()
    let peerAgent = peerScopeHome.appendingPathComponent("agent", isDirectory: true)
    let peerProjects = peerAgent.appendingPathComponent("projects/synthetic", isDirectory: true)
    try! FileManager.default.createDirectory(at: peerProjects, withIntermediateDirectories: true)
    try! bytes.write(to: peerProjects.appendingPathComponent(nativeID + ".jsonl"))
    let peerConfiguration = try! peerTransport.list()
    for var runtime in peerConfiguration.runtimeInstances where runtime.enabled {
        runtime.enabled = false
        _ = try! peerTransport.upsertRuntime(runtime)
    }
    let peerRuntimeID = "synthetic-sidebar-scope-peer"
    _ = try! peerTransport.upsertRuntime(RuntimeInstance(enabled: true, id: peerRuntimeID, name: "范围合成来源",
        typeId: .claudeCode, gatewayId: peerConfiguration.gateways.first?.id ?? "default",
        settings: ["binary": "/synthetic/unused-agent", "nodeBinary": "/usr/bin/python3", "agentDir": peerAgent.path]),
        execution: RuntimeExecution(transport: .local, home: .existing(path: peerScopeHome.path), remoteResourcesDirectory: nil))
    let peerScopeStore = DeviceStore(transport: peerTransport, peerID: "synthetic-scope-peer")
    peerScopeStore.applyList(try! peerTransport.list())

    // 操作反馈：设备状态读取的收尾必须等真实回执，没有读取时才立即收尾。
    wait("设备配置读取空闲") { !localSearchStore.configurationReadPending }
    var immediateFired = false
    localSearchStore.afterConfigurationRead { _ in immediateFired = true }
    NativeCheck.require(immediateFired, "没有进行中的读取时必须立即收尾")
    localSearchStore.refreshConversations()
    NativeCheck.require(localSearchStore.configurationReadPending, "手动刷新须立即开始真实读取")
    var deferredFired = false
    localSearchStore.afterConfigurationRead { _ in deferredFired = true }
    NativeCheck.require(!deferredFired, "读取未完成时不能提前收尾")
    wait("设备配置读取收尾") { deferredFired }
    NativeCheck.require(!localSearchStore.configurationReadPending, "收尾后不得仍有未完成的读取")
    note("PASS configuration read feedback: completion follows the real device read receipt")
    let scopeWindow = ConversationWindowModel(application: localSearchStore, kind: .workspace)
    let scope = scopeWindow.aggregated
    let sourcesForScope = [scope.devices[0],
        AggregatedListModel.Device(peerID: peerScopeStore.peerID, store: peerScopeStore, name: "范围合成设备")]
    scope.updateDevices(sourcesForScope)
    let sidebar = SessionListViewController(window: scopeWindow)
    _ = sidebar.view
    sidebar.refresh()
    let discovered = Set(["\(runtimeID):\(nativeID)", "\(peerRuntimeID):\(nativeID)"])
    func visibleScopeRows() -> Set<String> {
        Set(scope.sections.flatMap(\.conversations).map(\.id))
    }
    wait("两台设备发现的会话进入聚合列表 rows=\(visibleScopeRows())") { discovered.isSubset(of: visibleScopeRows()) }
    sidebar.refresh()
    let selectedID = "\(peerRuntimeID):\(nativeID)"
    sidebar.setSelection([scope.rowID(device: sourcesForScope[1], conversationID: selectedID)!])
    let replyHeld = DispatchSemaphore(value: 0)
    let releaseReply = DispatchSemaphore(value: 0)
    scope.search(for: sourcesForScope[1]).holdListReply = { preferences in
        guard preferences.grouping == .project else { return }
        replyHeld.signal()
        _ = releaseReply.wait(timeout: .now() + .seconds(5))
    }
    func setGrouping(_ grouping: ConversationBrowser.Grouping) {
        let menu = NSMenu()
        sidebar.menus.populateFilter(menu)
        let choices = NativeCheck.unwrap(menu.item(withTitle: L10n.text("分组"))?.submenu, "缺少分组菜单")
        let item = NativeCheck.unwrap(choices.item(withTitle: grouping.title), "缺少分组选项 \(grouping.title)")
        choices.performActionForItem(at: choices.index(of: item))
        sidebar.refresh()
    }
    func runtimeSections() -> Bool {
        !sidebar.snapshot.sections.isEmpty && sidebar.snapshot.sections.allSatisfy {
            if case .runtime = $0.key { return true }
            return $0.key == .pinned || $0.key == .status(status: .attention)
        }
    }
    setGrouping(.runtime)
    setGrouping(.project)
    wait("远端项目组回执已扣留") { replyHeld.wait(timeout: .now()) == .success }
    NativeCheck.require(discovered.isSubset(of: visibleScopeRows()), "扣留回执时应继续显示已加载行")
    setGrouping(.status)
    setGrouping(.runtime)
    NativeCheck.require(runtimeSections() && discovered.isSubset(of: visibleScopeRows()), "在放行前完成同窗新分组")
    NativeCheck.require(sidebar.selection.map(\.conversation) == [selectedID], "切换分组应保留会话选择")
    releaseReply.signal()
    wait("新分组补页完成") { scope.search(for: sourcesForScope[1]).currentList }
    sidebar.refresh()
    NativeCheck.require(runtimeSections() && discovered.isSubset(of: visibleScopeRows()), "迟到回执不得恢复项目分组")
    NativeCheck.require(sidebar.selection.map(\.conversation) == [selectedID], "迟到回执不得改变会话选择")
    note("PASS window list intent: held old peer preference receipt, applied two menu edits, and retained loaded rows before and after release")
    let scopedReader = scope.search(for: sourcesForScope[1])
    let scopedRow = NativeCheck.unwrap(scopedReader.windowRows.first { $0.id == selectedID }, "分组更新后选中行丢失")
    let liveDirectory = peerTransport.clientView("red-live-directory")
    let liveSnapshot = try! liveDirectory.setConversationBrowserPreferences(scope.scopedPreferences(for: sourcesForScope[1])!)
    peerScopeStore.directory.accept(liveSnapshot)
    try! liveDirectory.close()
    NativeCheck.require(peerScopeStore.conversations.first { $0.id == selectedID }?.title == scopedRow.title,
                 "实时目录和范围补充均应提供同一行")
    let originalTitle = scopedRow.title
    var renamed = scopedRow
    renamed.title = "实时更新的会话标题"
    NativeCheck.require(renamed.title != originalTitle)
    peerScopeStore.rememberConversationTitle(renamed)
    scope.rebuildSections()
    sidebar.refresh()
    NativeCheck.require(scopedReader.windowRows.first { $0.id == selectedID }?.title == originalTitle,
                 "夹具应保留早于实时改名的范围补充行")
    NativeCheck.require(sidebar.snapshot.sections.flatMap(\.conversations).first { $0.id == selectedID }?.title == renamed.title,
                 "实时改名必须立即出现在列表，旧范围补充行不得覆盖它")
    note("PASS live row supersedes older scoped row")
    peerScopeStore.applyList(liveSnapshot)
    scope.rebuildSections()
    wait("目录更新后的补页完成") { !scopedReader.scopedList.isLoading && scopedReader.currentList }
    let loadedRows = scopedReader.windowRows.map(\.id)
    peerScopeStore.applyList(liveSnapshot)
    scope.rebuildSections()
    NativeCheck.require(scopedReader.currentList && !loadedRows.isEmpty && scopedReader.windowRows.map(\.id) == loadedRows,
                 "标已读等目录更新后，重读返回前必须保留已加载的行和分页，否则列表会缩短再恢复")
    var withoutSelected = liveSnapshot
    withoutSelected.conversations.removeAll { $0.conversation.id == selectedID }
    peerScopeStore.applyList(withoutSelected)
    scope.rebuildSections()
    NativeCheck.require(!scopedReader.windowRows.contains { $0.id == selectedID }, "归档或删除的会话须立即离开列表")
    peerScopeStore.applyList(liveSnapshot)
    scope.rebuildSections()
    note("PASS directory updates keep loaded rows until the new read, and removed rows leave at once")
    scope.setFilter(.local)
    NativeCheck.require(scope.scopedPreferences(for: sourcesForScope[1]) == nil && !scopedReader.currentList,
                 "只显示本机时应关闭对端的范围补页")
    scope.setSearchText("sidebar search anchor")
    NativeCheck.require(scope.scopedPreferences(for: sourcesForScope[1]) != nil && scopedReader.searchRead.isLoading,
                 "输入关键词后仍应向范围外设备确认全量搜索结果")
    wait("范围外设备的全量搜索结束") { !scopedReader.searchRead.isLoading }
    scope.setSearchText("")
    NativeCheck.require(scope.scopedPreferences(for: sourcesForScope[1]) == nil && !scopedReader.currentList)
    note("PASS excluded peer skips scoped directory reads and rejoins full search")
    try! peerTransport.close()
    note("PASS aggregate list: the sidebar lists both devices' discovered sessions without a project-membership toggle")
    let secondHome = home.appendingPathComponent("recovering-search-core", isDirectory: true)
    let resources = Bundle.main.resourceURL!.path
    var firstOpen = true
    let disconnected = Transport(stateDirectory: secondHome, telemetry: transport.telemetryResult, remote: {
        if firstOpen {
            firstOpen = false
            throw TransportError.rejected("合成设备暂时不可达")
        }
        return try VeluneApplication.open(options: BindingOptions(homeDirectory: secondHome.path, resourcesDirectory: resources))
    })
    NativeCheck.require((try? disconnected.prepareForLaunch()) == nil, "预置缓存连接错误")
    let disconnectedStore = DeviceStore(transport: disconnected, peerID: "synthetic-disconnected")
    // The search must find a session this store has not paged in, so the store keeps the list read before discovery.
    let unpagedStore = DeviceStore(transport: transport)
    unpagedStore.applyList(configuration)
    let sources = AggregatedListModel(local: unpagedStore, hub: nil)
    sources.setFilter(.all)
    let localSearch = sources.devices[0]
    let failedSearch = AggregatedListModel.Device(peerID: disconnectedStore.peerID, store: disconnectedStore, name: "合成离线设备")
    sources.updateDevices([localSearch, failedSearch])
    sources.setSearchText("sidebar search anchor")
    NativeCheck.require(sources.searchLoading)
    wait("已纳入项目的真实历史搜索") {
        !sources.searchLoading && sources.sections.flatMap(\.conversations).contains { $0.id == "\(runtimeID):\(nativeID)" }
    }
    let foundID = "\(runtimeID):\(nativeID)"
    let rowActions = sources.listStore(for: localSearch)
    NativeCheck.require(!unpagedStore.conversations.contains { $0.id == foundID } && rowActions.conversation(id: foundID)?.id == foundID,
                 "搜索命中但未分页加载的会话仍可以通过行菜单操作")
    NativeCheck.require(sources.searchFailures.map(\.id) == [failedSearch.id])
    sources.retrySearch(on: failedSearch)
    NativeCheck.require(sources.searchFailures.first?.retrying == true)
    wait { !sources.searchLoading && sources.searchFailures.isEmpty }
    NativeCheck.require(sources.sections.flatMap(\.conversations).contains { $0.id == "\(runtimeID):\(nativeID)" }, "部分失败与重试不能遮住其他设备的结果")
    let offline = RuntimeInstance(enabled: true, id: "synthetic-history-offline", name: "合成历史故障",
        typeId: .cohub, gatewayId: configuration.gateways.first?.id ?? "default",
        settings: ["binary": "/synthetic/unused-agent", "nodeBinary": "/usr/bin/false"])
    _ = try! transport.upsertRuntime(offline,
        execution: RuntimeExecution(transport: .local, home: .existing(path: searchHome.path), remoteResourcesDirectory: nil))
    sources.retrySearch(on: localSearch)
    wait { !sources.searchLoading && sources.searchFailures.contains { $0.id == localSearch.id && $0.partial } }
    NativeCheck.require(rowActions.conversation(id: foundID)?.id == foundID, "同设备部分历史失败时，已确认的搜索命中仍可操作")
    sources.setSearchText("another synthetic needle")
    wait { !sources.searchLoading && sources.searchFailures.contains { $0.id == localSearch.id && $0.partial } }
    NativeCheck.require(sources.sections.isEmpty, "无命中时仍需显示未覆盖的搜索状态")
    var disabled = offline
    disabled.enabled = false
    _ = try! transport.upsertRuntime(disabled)
    sources.setSearchText("sidebar search anchor")
    wait { !sources.searchLoading && sources.searchFailures.isEmpty && rowActions.conversation(id: foundID)?.id == foundID }
    note("PASS aggregated search coverage: healthy hit and incomplete search coexist; zero returned rows with uncovered history retain the notice")
    try! transport.close()
    sources.retrySearch(on: localSearch)
    wait { !sources.searchLoading && sources.searchFailures.map(\.id) == [localSearch.id] }
    NativeCheck.require(sources.sections.flatMap(\.conversations).contains { $0.id == "\(runtimeID):\(nativeID)" }, "同一搜索重试失败应保留已有结果")
    sources.setSearchText("other query")
    NativeCheck.require(sources.sections.isEmpty && rowActions.conversation(id: foundID) == nil,
                 "换词后旧结果及其行操作地址同时失效")
    wait { !sources.searchLoading }
    try! disconnected.close()
    note("PASS aggregated search recovery: real sidebar query, explicit retry bypasses cached open failure, successful-source result retention, same-query failure and new-query isolation")

    let unloadedStore = DeviceStore.preview(peerID: "synthetic-unloaded")
    unloadedStore.deleteInPreview(Set(unloadedStore.conversations.map(\.id)))
    let unloaded = AggregatedListModel.Device(peerID: unloadedStore.peerID, store: unloadedStore, name: "未加载设备")
    NativeCheck.require(unloadedStore.listRevision == 0 && unloadedStore.conversations.isEmpty)
    let phases: [ControllerPhase] = [.disconnected, .suspended, .discovering, .connecting, .connected, .recovering, .blocked]
    for phase in phases {
        let status = ControllerStatus(peerId: "synthetic-peer", phase: phase, selected: false, foreground: false,
            paused: false, intentRevision: 0, connectionEpoch: 1, viaDeviceIds: [], errorCode: nil, errorDetail: nil)
        NativeCheck.require(unloaded.needsConnectionStatus(status), "未取得列表时所有连接阶段均须显示状态行")
        NativeCheck.require(peer.needsConnectionStatus(status) == (phase != .connected), "已有列表掉线时也必须显示状态")
        NativeCheck.require(!local.needsConnectionStatus(status))
    }
    NativeCheck.require(unloaded.needsConnectionStatus(nil) && peer.needsConnectionStatus(nil))
    search.setFilter(.all)
    search.updateDevices([local, peer, unloaded])
    NativeCheck.require(search.pendingDevices().map(\.id) == [peer.id, unloaded.id])
    search.setFilter(.peer("synthetic-unloaded"))
    NativeCheck.require(search.pendingDevices().map(\.id) == [unloaded.id])
    note("PASS aggregated device status: no-list devices remain visible in every phase; retained lists show offline state; local and filtered devices are handled independently")

    // Projects belong to the project library: two projects that happen to share a path stay two projects, and a
    // session is never re-filed by its working directory.
    let projectHome = home.appendingPathComponent("library-projects", isDirectory: true)
    try! FileManager.default.createDirectory(at: projectHome, withIntermediateDirectories: true)
    let projectLocal = DeviceStore.preview()
    let windows = DeviceStore.preview(peerID: "synthetic-windows")
    let localSource = ConversationGroupKey.project(path: "library-project-a")
    let windowsSource = ConversationGroupKey.project(path: "library-project-b")
    func projectSnapshot(_ store: DeviceStore, key: ConversationGroupKey, name: String,
                         rows: [(String, String)]) -> ConfigurationSnapshot {
        guard case .project(let id?) = key else { NativeCheck.fail("预期为项目组") }
        var value = snapshot([key])
        value.runtimeInstances = store.runtimeInstances
        value.runtimeTypes = store.runtimeTypes
        value.conversationProjects = [ConversationProject(path: id, primaryFolder: "/work/shared", nativeRuntimeId: nil, name: name,
                                                          folders: [], worktrees: [], latestActivityUnixMs: nil)]
        value.conversationGroups = [ConversationGroup(key: key, name: nil, total: 8,
            loaded: UInt32(rows.count), latestActivityUnixMs: nil, collapsed: false)]
        value.conversations = rows.enumerated().map { index, entry in
            let (conversationID, cwd) = entry
            var summary = ConversationSummary(id: conversationID, title: .native(conversationID),
                updatedAtUnixMs: Int64(rows.count - index), createdAtUnixMs: nil, runtimeId: "sample-instance", cwd: cwd,
                canRename: true, canDelete: true, parentConversationId: nil, nativeReadState: nil, initiator: .human)
            summary.createdAtUnixMs = Int64(rows.count - index)
            return ListedConversation(conversation: summary,
                nativeId: conversationID, agentsUri: nil, pinned: false, unread: false, archived: false,
                project: id, status: .read, moved: false, failed: false, group: key)
        }
        return value
    }
    projectLocal.applyList(projectSnapshot(projectLocal, key: localSource, name: "项目甲",
        rows: [("local-a1", "/work/shared/src"), ("local-a2", "/different"), ("local-a3", "/work/shared/other")]))
    windows.applyList(projectSnapshot(windows, key: windowsSource, name: "项目乙",
        rows: [("windows-b1", "c:/WORK/shared/src")]))
    let projectDevices = [AggregatedListModel.Device(peerID: nil, store: projectLocal, name: "Mac"),
        AggregatedListModel.Device(peerID: windows.peerID, store: windows, name: "Windows")]
    let projectPreferences = AggregatedListPersistence(home: projectHome) { NativeCheck.fail($0.localizedDescription) }
    let unified = AggregatedListModel(local: projectLocal, hub: nil, persistence: projectPreferences)
    unified.updateDevices(projectDevices)
    let localSection = unified.sections.first { $0.device.peerID == nil && $0.key == localSource }
    let windowsSection = unified.sections.first { $0.device.peerID == windows.peerID && $0.key == windowsSource }
    NativeCheck.require(unified.sections.count == 2 && localSection?.title == "项目甲" && windowsSection?.title == "项目乙",
                 "共用路径的两个项目必须保持为两个以项目名命名的组，不能按路径合并")
    NativeCheck.require(localSection?.conversations.map(\.id) == ["local-a1", "local-a2", "local-a3"],
                 "会话必须留在核心给出的项目组里，客户端不能按工作目录重新归组")
    NativeCheck.require(windowsSection?.conversations.map(\.id) == ["windows-b1"])
    NativeCheck.require(unified.sections.allSatisfy { unified.showsHeader($0) }, "每个项目组都有自己的 header")
    for device in projectDevices {
        NativeCheck.require(unified.sections.filter { $0.device.id == device.id && $0.hasMore }.count == 1,
                     "每个来源组只显示一个加载更多入口")
    }
    unified.setCollapsed(localSection!, true)
    NativeCheck.require(unified.isCollapsed(localSection!) && !unified.isCollapsed(windowsSection!), "折叠只作用于被折叠的项目组")
    let projectPreferencesFile = projectHome.appendingPathComponent("mac-aggregated-list.json")
    wait { FileManager.default.fileExists(atPath: projectPreferencesFile.path) }
    let reopened = AggregatedListModel(local: projectLocal, hub: nil,
        persistence: AggregatedListPersistence(home: projectHome) { NativeCheck.fail($0.localizedDescription) })
    reopened.updateDevices(projectDevices)
    let reopenedLocal = reopened.sections.first { $0.device.peerID == nil && $0.key == localSource }!
    let reopenedWindows = reopened.sections.first { $0.device.peerID == windows.peerID && $0.key == windowsSource }!
    NativeCheck.require(reopened.isCollapsed(reopenedLocal) && !reopened.isCollapsed(reopenedWindows))
    note("PASS library project projection: projects stay as the core groups them (no path merging or cwd re-filing); one pagination per source; collapse is per group and survives reopening")

    // A synchronized project library deliberately uses the same project id on both Macs.
    // That id is one logical project, so the aggregate list and composer expose one target
    // while each row keeps its source device.
    let sharedKey = ConversationGroupKey.project(path: "library-project-shared")
    let sharedLocal = DeviceStore.preview()
    let sharedPeer = DeviceStore.preview(peerID: "synthetic-shared-mac")
    sharedLocal.applyList(projectSnapshot(sharedLocal, key: sharedKey, name: "共享项目",
        rows: [("shared-local", "/work/shared/local")]))
    sharedPeer.applyList(projectSnapshot(sharedPeer, key: sharedKey, name: "共享项目",
        rows: [("shared-peer", "/work/shared/peer")]))
    let sharedModel = AggregatedListModel(local: sharedLocal, hub: nil,
        persistence: AggregatedListPersistence(home: projectHome) { NativeCheck.fail($0.localizedDescription) })
    sharedModel.updateDevices([
        AggregatedListModel.Device(peerID: nil, store: sharedLocal, name: "本机 Mac"),
        AggregatedListModel.Device(peerID: sharedPeer.peerID, store: sharedPeer, name: "另一台 Mac"),
    ])
    NativeCheck.require(sharedModel.sections.count == 1, "同步后的同一项目 id 必须合成一个跨设备项目组")
    let sharedSection = sharedModel.sections[0]
    NativeCheck.require(sharedSection.projectRows?.map(\.conversation.id) == ["shared-local", "shared-peer"],
                 "合并项目组按活动时间排序并保留两台设备的会话")
    NativeCheck.require(sharedSection.projectRows?.map(\.subtitle) == ["本机 Mac", "另一台 Mac"],
                 "跨设备项目行必须保留来源设备")
    NativeCheck.require(sharedModel.composerProjectCatalog.ordered.count == 1)
    let sharedComposer = sharedModel.composerProjectCatalog.ordered[0]
    NativeCheck.require(sharedComposer.aliases.contains(.device(peerID: sharedPeer.peerID, key: "library-project-shared")),
                 "合并项目仍须接受来源设备持久化过的项目选择")
    note("PASS shared library project projection: one cross-device project group with device-attributed rows and one composer target")

    wait {
        guard let data = try? Data(contentsOf: file),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return false }
        return json["filter"] as? String == "all"
    }
    NativeCheck.require(!NSApp.isActive && NSApp.activationPolicy() == .prohibited && !MacNativePersistenceGate.isEnabled)
    note("PASS aggregated list checks: isolated fixture; no windows, endpoints or model calls")
}
#endif
