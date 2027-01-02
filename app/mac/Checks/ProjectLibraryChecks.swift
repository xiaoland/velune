#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func projectLibraryChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    precondition(NSApp.activationPolicy() == .prohibited && !NSApp.isActive)
    let root = MacExecutionContext.admitted.stateDirectory
    let checkRoot = root.deletingLastPathComponent()
    let output = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"]!, isDirectory: true)
    let folder = checkRoot.appendingPathComponent("Synthetic Workspace", isDirectory: true)
    let remoteFolder = checkRoot.appendingPathComponent("Remote Workspace", isDirectory: true)
    try! FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    try! FileManager.default.createDirectory(at: remoteFolder, withIntermediateDirectories: true)

    func writeCatalog(home: URL, host: String) {
        try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        let json = #"{"schemaVersion":1,"authorityHostId":""# + host + #"","deviceHostId":""# + host + #"","library":{"revision":0,"projects":[],"overrides":[]},"import":{"formerKeys":{},"unresolved":[]}}"#
        try! json.write(to: home.appendingPathComponent("project-library.json"), atomically: true, encoding: .utf8)
    }

    let peerHome = checkRoot.appendingPathComponent("peer-state", isDirectory: true)
    writeCatalog(home: root, host: "mac-a")
    writeCatalog(home: peerHome, host: "mac-b")
    let transport = Transport(stateDirectory: root, resourcesDirectory: Bundle.main.resourceURL!)
    let peerTransport = Transport(stateDirectory: peerHome, resourcesDirectory: Bundle.main.resourceURL!)
    let device = DeviceStore(transport: transport)
    let peer = DeviceStore(transport: peerTransport, peerID: "mac-b")
    let hub = DeviceHub(local: transport)
    hub.localStore = device

    func serviceSnapshot(phase: ControllerPhase, third: Bool = false) -> RemoteServiceSnapshot {
        let contact = DeviceContact(peerId: "mac-b", name: "合成执行设备",
            locator: DeviceLocator(relayUrls: [], directAddresses: [], lookupUrls: []),
            confirmation: .confirmed(attemptId: "project-library-check"), paused: false,
            locatorSource: .authenticatedPeer, hostsSessions: true)
        let controller = ControllerStatus(peerId: "mac-b", phase: phase, selected: false, foreground: false,
            paused: false, intentRevision: 0, connectionEpoch: 1, viaDeviceIds: [], errorCode: nil, errorDetail: nil)
        var contacts = [contact]
        var controllers = [controller]
        if third {
            var contact = contact
            contact.peerId = "mac-0"
            contact.name = "第三台合成设备"
            contacts.append(contact)
            var controller = controller
            controller.peerId = contact.peerId
            controllers.append(controller)
        }
        return RemoteServiceSnapshot(version: 1, deviceId: "mac-a", controlIngress: true, portForwardIngress: false, portForwards: [],
            descriptor: nil, contacts: contacts, members: contacts.map { DeviceMember(peerId: $0.peerId, name: $0.name, canExecute: true) },
            incomingPairings: [], outgoingPairings: [], pending: [], outbox: [], controllers: controllers,
            network: NetworkState(saved: nil, phase: .applied, appliedRevision: nil, generation: nil,
                                  errorCode: nil, facilities: [], relayCandidates: []),
            mcpGateway: McpGatewayState(config: nil, revision: 0, identityRevision: 0,
                                        authorization: McpGatewayAuthorization(sessionShare: false, sessionControl: false, deviceConfiguration: false)),
            resetNotice: nil)
    }
    hub.installForCheck(serviceSnapshot(phase: .connected), stores: ["mac-b": peer])

    let auxiliary = AuxiliaryWindows.shared
    auxiliary.start(store: device)
    let menus = ApplicationMenus(auxiliary: auxiliary)
    menus.install(on: NSApp)
    let file = NSApp.mainMenu!.items.compactMap(\.submenu).first { $0.title == L10n.text("文件") }!
    let newProject = file.items.first { $0.identifier?.rawValue == ShortcutCommand.newProject.rawValue }!
    precondition(newProject.keyEquivalent.isEmpty)
    file.performActionForItem(at: file.index(of: newProject))
    let controller = auxiliary.controllerForCheck(.projectLibrary)!
    let library = controller.window!.contentViewController as! ProjectLibraryController

    func wait(_ description: String, until condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(10)
        while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.025)) }
        if !condition() {
            let text = descendants(library.view).compactMap { ($0 as? NSTextField)?.stringValue }.filter { !$0.isEmpty }.joined(separator: " | ")
            FileHandle.standardError.write(Data("PROJECT_LIBRARY_WAIT_FAIL \(description): \(text)\n".utf8))
        }
        NativeCheck.require(condition(), description)
    }

    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }

    func field(_ id: String) -> NSView {
        guard let field = descendants(library.view).first(where: { $0.accessibilityIdentifier() == id }) else {
            preconditionFailure("missing project control \(id)")
        }
        return field
    }

    func visibleText(_ value: String) -> Bool {
        descendants(library.view).contains {
            guard let field = $0 as? NSTextField, !field.isHiddenOrHasHiddenAncestor else { return false }
            return field.stringValue == value || field.stringValue.contains(value)
        }
    }

    wait("menu opens project creation") {
        descendants(library.view).contains { $0.accessibilityIdentifier() == "project-name" }
    }
    let cancel = descendants(library.view).compactMap { $0 as? NSButton }.first { $0.title == L10n.text("取消") }!
    cancel.performClick(nil)
    auxiliary.manageProjects()
    precondition(auxiliary.controllerForCheck(.projectLibrary) === controller)
    wait("empty library") { visibleText(L10n.text("还没有项目。")) }
    wait("catalogs have local environments") {
        device.executionEnvironments.contains { $0.kind == .local } && peer.executionEnvironments.contains { $0.kind == .local }
    }
    var initiallySynced = false
    Task { initiallySynced = await hub.projectLibrarySync.synchronize(peerID: "mac-b") }
    wait("empty peer catalog synchronization task") { initiallySynced }
    let local = device.executionEnvironments.first { $0.kind == .local }!
    let seed = ProjectLocationSeed(store: device, environmentID: local.id, value: folder.path)
    var created: String?
    library.create(seed: seed) { store, id, name in
        precondition(store === device && name == folder.lastPathComponent)
        created = id
    }
    let name = field("project-name") as! NSTextField
    precondition(name.stringValue == folder.lastPathComponent)
    controller.window!.contentView!.layoutSubtreeIfNeeded()
    precondition(name.bounds.width > 350, "the project form fills the detail column")
    var save = field("project-save") as! NSButton
    precondition(save.isEnabled)
    save.performClick(nil)
    wait("create through project form") { created != nil }
    let id = created!
    var peerCatalog: ProjectLibrary?
    Task {
        _ = await hub.projectLibrarySync.synchronize(peerID: "mac-b")
        peerCatalog = try! await peer.readProjectLibrary()
    }
    wait("created project propagated to peer") {
        peerCatalog?.projects.contains { $0.id == id } == true
    }
    let editName = field("project-name") as! NSTextField
    let editSave = field("project-save") as! NSButton
    var read: ProjectLibrary?
    Task { read = try! await device.readProjectLibrary() }
    wait("saved project is in Rust library") { read != nil }
    let saved = read!.projects.first { $0.id == id }!
    precondition(saved.locations.count == 1)
    let alert = ProjectLibraryController.deletionAlert(saved)
    precondition(alert.informativeText == L10n.text("会话会保留，并移回「未归属」。") && alert.buttons.first?.hasDestructiveAction == true)

    editName.stringValue = "Unsaved Draft"
    editName.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: editName))
    var external: ProjectLibrary?
    Task {
        let location = try! await device.confirmProjectLocation(.environmentDirectory(environmentId: local.id, path: folder.path))
        external = try! await device.editProjectLibrary(.edit(projectId: id, name: "Saved Elsewhere", locations: [location], matchClues: false),
                                                        revision: read!.revision).0
    }
    wait("external write") { external != nil }
    wait("visible conflict") { visibleText(L10n.text("项目已在别处更新。载入最新版本后再编辑。")) }
    precondition(editName.stringValue == "Unsaved Draft" && !editSave.isEnabled)
    precondition(library.installLibraryForCheck(read!) >= external!.revision,
                 "a late catalog or write receipt must not replace the newer project snapshot")
    let reload = descendants(library.view).compactMap { $0 as? NSButton }.first { $0.title == L10n.text("载入最新版本") }!
    reload.performClick(nil)
    precondition(editName.stringValue == "Saved Elsewhere")

    var peerList = try! peerTransport.list()
    let peerEnvironment = peer.executionEnvironments.first { $0.kind == .local }!
    let exampleAgent = DeviceStore.preview().runtimeInstances[0]
    let peerAgent = AgentHarnessSummary(id: "synthetic-peer-runtime", name: exampleAgent.name, enabled: true,
        typeId: exampleAgent.typeId, gatewayId: exampleAgent.gatewayId,
        runtimeBinding: .bound(runtimeId: peerEnvironment.id, home: .inherit), settings: exampleAgent.settings)
    peer.applyCatalog(.init(environments: [peerEnvironment], agents: [peerAgent], isRemote: true))
    peerList.conversations = [ListedConversation(conversation: ConversationSummary(id: "peer-remote-session",
        title: .native("远端会话"), updatedAtUnixMs: 1, createdAtUnixMs: nil, runtimeId: peerAgent.id,
        cwd: checkRoot.path, canRename: true, canDelete: true, parentConversationId: nil,
        nativeReadState: nil, initiator: .human),
        nativeId: "peer-remote-session", agentsUri: nil, pinned: false, unread: false, archived: false,
        project: nil, status: .read, moved: false, failed: false, group: nil)]
    peer.applyList(peerList)
    let peerSession = peer.conversations.first { $0.id == "peer-remote-session" }!

    let add = descendants(library.view).compactMap { $0 as? NSButton }.first { $0.title == L10n.text("添加文件夹…") }!
    add.performClick(nil)
    guard let environments = descendants(library.view).compactMap({ $0 as? NSPopUpButton }).first(where: {
        $0.accessibilityLabel() == L10n.text("运行环境")
    }), let remoteIndex = environments.itemTitles.firstIndex(where: { $0.contains("合成执行设备") }) else {
        preconditionFailure("missing remote environment choice")
    }
    environments.selectItem(at: remoteIndex)
    _ = NSApp.sendAction(environments.action!, to: environments.target, from: environments)
    guard let path = descendants(library.view).compactMap({ $0 as? NSComboBox }).first(where: {
        $0.accessibilityLabel() == L10n.text("文件夹路径")
    }) else { preconditionFailure("missing remote folder field") }
    precondition(path.numberOfItems == 1 && !path.isEditable)
    let browse = descendants(library.view).compactMap { $0 as? NSButton }.first {
        $0.title == L10n.text("选择文件夹…") && !$0.isHiddenOrHasHiddenAncestor
    }!
    browse.performClick(nil)
    let children = field("project-folder-children") as! NSPopUpButton
    wait("remote browser offers folders without sessions") {
        children.itemTitles.contains(remoteFolder.lastPathComponent)
    }
    children.selectItem(withTitle: remoteFolder.lastPathComponent)
    func button(_ title: String) -> NSButton {
        descendants(library.view).compactMap { $0 as? NSButton }.first { $0.title == title }!
    }
    button(L10n.text("打开文件夹")).performClick(nil)
    let choose = button(L10n.text("选择当前文件夹"))
    wait("remote folder is selected in browser") { choose.isEnabled && visibleText(remoteFolder.path) }
    choose.performClick(nil)
    precondition(path.stringValue == remoteFolder.path)
    save = field("project-save") as! NSButton
    wait("remote folder makes save valid") { save.isEnabled }
    let beforeFolderSave = field("project-name")
    save.performClick(nil)
    wait("remote folder saved locally") {
        field("project-name") !== beforeFolderSave
            && visibleText(remoteFolder.path) && visibleText("合成执行设备")
    }
    peerCatalog = nil
    Task {
        let synced = await hub.projectLibrarySync.synchronize(peerID: "mac-b")
        peerCatalog = try! await peer.readProjectLibrary()
        let locationCount = peerCatalog?.projects.first { $0.id == id }?.locations.count
        if !synced || locationCount != 2 {
            let current = try! await device.readProjectLibrary()
            let localProject = current.projects.first { $0.id == id }
            FileHandle.standardError.write(Data("PROJECT_LIBRARY_SYNC local=\(String(describing: localProject)) peer=\(String(describing: peerCatalog)) synced=\(synced)\n".utf8))
        }
    }
    wait("remote folder saved on peer") {
        peerCatalog?.projects.first { $0.id == id }?.locations.count == 2
    }

    hub.installForCheck(serviceSnapshot(phase: .disconnected), stores: ["mac-b": peer])
    wait("offline remote folder remains visible") {
        visibleText(remoteFolder.path) && visibleText(L10n.text("暂时连不上"))
    }
    precondition(visibleText("本机") && visibleText("合成执行设备"))
    precondition(!visibleText("本机 (本机)") && !visibleText("本机 (合成执行设备)"))
    let offline = descendants(library.view).compactMap { $0 as? NSTextField }.first {
        $0.accessibilityIdentifier() == "project-folder-offline" && !$0.isHiddenOrHasHiddenAncestor
    }!
    precondition(offline.stringValue == L10n.text("暂时连不上") && offline.textColor == .secondaryLabelColor)

    let offlineName = field("project-name") as! NSTextField
    offlineName.stringValue = "Offline Rename"
    offlineName.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: offlineName))
    let offlineSave = field("project-save") as! NSButton
    precondition(offlineSave.isEnabled, "a disconnected folder must not block editing")
    offlineSave.performClick(nil)
    wait("offline rename finishes in the AppKit form") {
        let current = field("project-name") as! NSTextField
        return current !== offlineName && current.stringValue == "Offline Rename"
    }
    var offlineLocal: ProjectLibrary?
    Task {
        try! await peer.moveConversationsToProject([peerSession], selection: .assign(projectId: id))
        offlineLocal = try! await device.readProjectLibrary()
    }
    wait("rename and session move are durable locally while disconnected") {
        offlineLocal?.projects.first { $0.id == id }?.name == "Offline Rename"
            && offlineLocal?.overrides.contains {
                $0.session.hostId == "mac-b" && $0.session.conversationId == peerSession.id
                    && $0.selection == .assign(projectId: id)
            } == true
    }
    var peerOfflineID: String?
    Task {
        let library = try! await peer.readProjectLibrary()
        precondition(library.projects.first { $0.id == id }?.name != "Offline Rename")
        peerOfflineID = try! await peer.editProjectLibrary(
            .create(name: "Peer Offline Project", location: nil, matchClues: false), revision: library.revision).1
    }
    wait("peer can create independently while disconnected") { peerOfflineID != nil }

    let window = controller.window!
    window.orderOut(nil)
    precondition(!window.isVisible && !window.isKeyWindow && !NSApp.isActive
        && NSWorkspace.shared.frontmostApplication?.processIdentifier != ProcessInfo.processInfo.processIdentifier)
    for (suffix, appearance) in [("", NSAppearance.Name.aqua), ("-dark", .darkAqua)] {
        window.appearance = NSAppearance(named: appearance)
        let capture = output.appendingPathComponent("project-library-multi-mac-offline\(suffix).png")
        try! EnvironmentCheckUI.captureContent(library.view, to: capture)
    }
    window.appearance = nil

    hub.installForCheck(serviceSnapshot(phase: .connected), stores: ["mac-b": peer])
    var reconnected = false
    Task { reconnected = await hub.projectLibrarySync.synchronize(peerID: "mac-b") }
    wait("peer reconnect synchronization") { reconnected }
    wait("reconnected remote folder remains visible") { visibleText(remoteFolder.path) && !visibleText(L10n.text("暂时连不上")) }

    var mergedLocally: ProjectLibrary?
    var mergedOnPeer: ProjectLibrary?
    Task {
        mergedLocally = try! await device.readProjectLibrary()
        mergedOnPeer = try! await peer.readProjectLibrary()
    }
    wait("both peers keep the offline edits after reconnection") {
        [mergedLocally, mergedOnPeer].allSatisfy { catalog in
            catalog?.projects.first { $0.id == id }?.name == "Offline Rename"
                && catalog?.projects.contains { $0.id == peerOfflineID } == true
                && catalog?.overrides.contains { $0.session.conversationId == peerSession.id } == true
        }
    }

    let thirdHome = checkRoot.appendingPathComponent("third-state", isDirectory: true)
    writeCatalog(home: thirdHome, host: "mac-0")
    let thirdTransport = Transport(stateDirectory: thirdHome, resourcesDirectory: Bundle.main.resourceURL!)
    let third = DeviceStore(transport: thirdTransport, peerID: "mac-0")
    hub.installForCheck(serviceSnapshot(phase: .connected, third: true), stores: ["mac-b": peer, "mac-0": third])
    var thirdCatalog: ProjectLibrary?
    Task {
        _ = await hub.projectLibrarySync.synchronize(peerID: "mac-0")
        thirdCatalog = try! await third.readProjectLibrary()
    }
    wait("a third peer receives all projects regardless of device id") {
        thirdCatalog?.projects.contains { $0.id == peerOfflineID } == true
            && thirdCatalog?.projects.first { $0.id == id }?.locations.count == 2
    }

    // The mobile controller writes on mac-b, not on the Mac that coordinates
    // replication. No reconnect, local edit or explicit sync should be required.
    let remoteOrder: [ConversationOrderItem] = ["mac-0", "mac-b"].map { host in
        .init(session: .init(hostId: host, runtimeId: "sample-instance", conversationId: "pinned-\(host)"),
              previousPosition: nil)
    }
    func exported(_ transport: Transport) -> String {
        try! transport.withProjectEditor { editor in
            guard case .changes(let state, _) = try editor.manageProjectLibrary(operation: .readChanges) else {
                NativeCheck.fail("没有返回资料库同步文档")
            }
            return state
        }
    }
    let previous = try! peerTransport.waitForChanges(list: 0, topics: [.init(topic: .projectLibrary, cursor: 0)])
    let beforeOrder = exported(peerTransport)
    _ = try! peerTransport.withProjectEditor {
        try $0.manageProjectLibrary(operation: .setConversationOrder(group: .pinned, ordered: remoteOrder))
    }
    let cursor = previous.topics.first(where: { $0.topic == .projectLibrary })?.cursor ?? 0
    let notice = try! peerTransport.waitForChanges(list: previous.list, topics: [.init(topic: .projectLibrary, cursor: cursor)])
    let ordered = exported(peerTransport)
    NativeCheck.require(ordered != beforeOrder && notice.topics.contains { $0.topic == .projectLibrary }, "远端排序未发布资料库变更")
    peer.observeChanges(notice, previousComposer: previous.composer, previousList: previous.list)
    wait("a mobile edit on a remote session host must reach the other two hosts") {
        exported(transport) == ordered && exported(thirdTransport) == ordered
    }

    var fresh: ProjectLibrary?
    Task { fresh = try! await device.readProjectLibrary() }
    wait("fresh project revision") { fresh != nil }
    var deleted = false
    Task {
        let result = try! await device.editProjectLibrary(.delete(projectId: id), revision: fresh!.revision)
        deleted = !result.0.projects.contains { $0.id == id }
    }
    wait("project deletion") { deleted }
    precondition(!NSApp.isActive && NSApp.windows.allSatisfy { !$0.isVisible })
    withExtendedLifetime(menus) {}
    withExtendedLifetime(hub) {}
    withExtendedLifetime(peer) {}
    print("PROJECT_LIBRARY_CHECK_OK")
    exit(0)
}
#endif
