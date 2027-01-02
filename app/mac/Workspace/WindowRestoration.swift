import AppKit
import OSLog
import Combine
import VeluneBindings

extension ConversationWindowModel {
    func persistWorkspace(closing: Bool = false) {
        guard acceptsWorkspacePersistence, let persistenceID else { return }
        let journal = application.windowWorkspaceJournal
        if closing && namedWindow == nil {
            journal.discardWindow(persistenceID)
            return
        }
        let layout = savedLayout
        if let namedWindow {
            journal.save(layout, id: namedWindow.id, named: true)
        }
        if closing { journal.discardWindow(persistenceID) }
        else { journal.save(layout, id: persistenceID) }
    }
    var savedLayout: SavedWindowLayout {
        _ = tabsRevision
        var keptLayout = layout
        var kept: [UUID: SavedWindowLayout.SavedPane] = [:]
        for pane in orderedPanes {
            let tabs = pane.tabs.filter { ($0 as? ConversationTab)?.store.isSideChat != true }.map(\.id)
            if let first = tabs.first {
                kept[pane.id] = .init(tabs: tabs, selected: tabs.contains(pane.selectedID) ? pane.selectedID : first)
            } else if let remaining = keptLayout.removing(pane.id) { keptLayout = remaining }
        }
        if kept.isEmpty {
            let pane = focusedPane
            keptLayout = .pane(pane.id)
            kept[pane.id] = .init(tabs: [pane.selectedID], selected: pane.selectedID)
        }
        let ids = Set(kept.values.flatMap(\.tabs))
        let remoteComposers = Dictionary(uniqueKeysWithValues: remoteDrafts
            .filter { !$0.value.saved.drafts.isEmpty || !$0.value.saved.retained.isEmpty || $0.value.shared.hasUnfinishedInput }
            .map { ($0.key, $0.value) })
        let conversations = tabConversations.filter { ids.contains($0.key) }
        var knownTitles: [UUID: String] = [:]
        for (tabID, conversationID) in conversations {
            knownTitles[tabID] = (editors[tabID] as? ConversationTab)?.knownTitle(for: conversationID)
        }
        var result = SavedWindowLayout(layout: keptLayout, panes: kept,
                                 conversations: conversations,
                                 focused: kept[focusedPaneID] == nil ? keptLayout.paneIDs[0] : focusedPaneID,
                                 tools: tools, pinned: pinned, composer: sharedComposer.savedDraft,
                                 composerWorkspace: composerDrafts.saved,
                                 artifacts: Dictionary(uniqueKeysWithValues: allTabs.compactMap { editor in (editor as? ArtifactTab).map { ($0.id, $0.document) } }),
                                 conversationDevices: tabDevices.filter { ids.contains($0.key) },
                                 conversationTitles: knownTitles.isEmpty ? nil : knownTitles,
                                 composerByDevice: remoteComposers.isEmpty ? nil : remoteComposers.mapValues { $0.shared.savedDraft },
                                 composerWorkspaceByDevice: remoteComposers.isEmpty ? nil : remoteComposers.mapValues { $0.saved },
                                 windowKind: kind, windowDevice: SavedWindowLayout.ExecutionDevice(device),
                                 listIntent: aggregated.listIntent)
        result.executionChoice = executionHistory.choice
        let projectTargets = executionHistory.projects.map { SavedProjectExecutionTarget(project: $0.key, target: $0.value) }
        result.projectTargets = projectTargets.isEmpty ? nil : projectTargets
        let drafts = conversationTabs.compactMap { tab -> (UUID, SavedWindowDraft)? in
            guard ids.contains(tab.id), let draft = tab.store.savedWindowDraft else { return nil }
            return (tab.id, draft)
        }
        result.drafts = drafts.isEmpty ? nil : Dictionary(uniqueKeysWithValues: drafts)
        result.namedWindow = namedWindow
        result.windowFrame = workspaceFrame
        return result
    }

    func restore(_ launch: WindowLaunch, scene: SavedWindowLayout?) {
        let seed = launch.seed
        let aggregatingDevices = kind == .workspace && device == nil && hub != nil
        let given: SavedWindowLayout? = scene.flatMap {
            let candidate = aggregatingDevices ? $0.migratingToAggregatedWorkspace() : $0
            if let tab = seed?.tab, !Self.registry.hasTransfer(tab),
               !candidate.panes.values.contains(where: { $0.tabs.contains(tab) }) { return nil }
            return candidate.isWhole && (candidate.windowKind == nil || candidate.windowKind == kind)
                && (candidate.windowDevice == nil || candidate.windowDevice == SavedWindowLayout.ExecutionDevice(device)) ? candidate : nil
        }
        let recovered = application.windowWorkspaceJournal.lookup(
            launch.lookup(for: kind, hasScene: given != nil), kind: kind,
            device: device, aggregatingDevices: aggregatingDevices)
        let journalSaved = recovered?.layout
        let saved = journalSaved ?? given
        let intent = recovered?.layoutOnly == true ? nil : saved
        workspaceFrame = saved?.windowFrame
        if let named = saved?.namedWindow {
            namedWindow = application.windowWorkspaceJournal.namedLayout(named.id)?.namedWindow
        }
        executionHistory.choice = intent?.executionChoice
        executionHistory.projects = Dictionary((intent?.projectTargets ?? []).map { ($0.project, $0.target) }, uniquingKeysWith: { _, latest in latest })
        if let intent = intent?.listIntent ?? seed?.inheritedList {
            aggregated.restoreIntent(intent)
        }
        let route = openingRoute(seed: seed, saved: saved)
        let recoveryBranch = route.logValue
        let recoveryKind = kind.rawValue
        let modelID = restorationLifecycleID.uuidString
        let journalTabs = journalSaved?.panes.values.flatMap(\.tabs).map(\.uuidString).sorted().joined(separator: ",") ?? "none"
        windowRecoveryLogger.debug("phase=modelStart model=\(modelID, privacy: .public) kind=\(recoveryKind, privacy: .public) recovery=\(launch.id, privacy: .public) branch=\(recoveryBranch, privacy: .public) journal=\(journalSaved != nil) journalTabs=\(journalTabs, privacy: .public) given=\(given != nil)")
        list.start(.observeOnly)
        switch kind {
        case .workspace: tools = application.rememberedToolLayout.layout
        case .single:
            tools = ToolWindowLayout.forSingleConversation()
            tools.toggleEditorOnly()
        }
        tools.outlinePresentation = application.outlinePresentation
        switch route {
        case .handoff(let tab):
            if let tab = tab as? ConversationTab, !tab.store.isSideChat, let conversationID = tab.store.loadedConversationID { drafts(for: tab.store.device).adopt(tab.composer, conversationID: conversationID, tab: tab) }
            replaceEditors([tab], layout: WorkspaceLayout(tab: tab.id))
            tab.activate()
            noteSelected(tab)
        case .snapshot(let saved):
            restoreEditors(from: saved)
        case .conversation(let address):
            let tab = makeTab(opening: address)
            replaceEditors([tab], layout: WorkspaceLayout(tab: tab.id))
            focused.activate()
        case .missingHandoff:
            let tab = makeTab(opening: nil)
            replaceEditors([tab], layout: WorkspaceLayout(tab: tab.id))
            focused.activate()
            application.presentOperationNotice(L10n.text("此窗口的内容未能恢复，已打开空白标签页。"), source: L10n.text("窗口恢复"), presentWindow: false)
        case .initial:
            focused.activate()
        }
        pointerRouting.install()
        detached.sync()
        switch seed?.focus {
        case .notification(let conversationID):
            let target = seed?.device.flatMap { hub?.store(for: $0) } ?? application
            openInNewTab(target.address(of: conversationID))
            focusNotificationTarget(conversationID)
        case .deviceList(let peerID):
            showDevice(peerID)
        case nil:
            break
        }
    }

    private enum OpeningRoute {
        case handoff(EditorTab)
        case snapshot(SavedWindowLayout)
        case conversation(ConversationAddress)
        case missingHandoff
        case initial

        var logValue: String {
            switch self {
            case .handoff: "handoff"
            case .snapshot: "snapshot"
            case .conversation: "conversation"
            case .missingHandoff: "missingHandoff"
            case .initial: "default"
            }
        }
    }

    private func openingRoute(seed: WindowSeed?, saved: SavedWindowLayout?) -> OpeningRoute {
        if let id = seed?.tab, let tab = Self.registry.takeTransfer(id) { return .handoff(tab) }
        if let saved, saved.isWhole { return .snapshot(saved) }
        if let id = seed?.conversationID {
            let device = seed?.device.flatMap { hub?.store(for: $0) } ?? application
            return .conversation(device.address(of: id))
        }
        return seed?.tab == nil ? .initial : .missingHandoff
    }

    private func restoreEditors(from saved: SavedWindowLayout) {
        if let workspace = saved.composerWorkspace { composerDrafts.restore(workspace) }
        else { composerDrafts.restoreLegacy(saved.composer) }
        for (peer, draft) in saved.composerByDevice ?? [:] {
            guard saved.composerWorkspaceByDevice?[peer] == nil, let store = hub?.store(for: peer) else { continue }
            drafts(for: store).restoreLegacy(draft)
        }
        for (peer, workspace) in saved.composerWorkspaceByDevice ?? [:] {
            guard let store = hub?.store(for: peer) else { continue }
            drafts(for: store).restore(workspace)
        }
        if saved.composerWorkspace == nil, sharedComposer.hasUnfinishedInput { restoredComposerDraft = sharedComposer }
        let lone = saved.layout.paneIDs.count == 1 && saved.panes.values.first?.tabs.count == 1
        let restored: [EditorTab] = saved.layout.paneIDs.flatMap { paneID in
            saved.panes[paneID]!.tabs.map { tabID -> EditorTab in
                if let document = saved.artifacts?[tabID] { return ArtifactTab(id: tabID, document: document) }
                let deviceStore = saved.conversationDevices?[tabID].flatMap { hub?.store(for: $0) } ?? application
                let store = ConversationStore(device: deviceStore)
                let conversationID = saved.conversations[tabID]
                let record = saved.drafts?[tabID]
                let draft = record?.target ?? saved.creationTargets?[tabID] ?? conversationID.flatMap({ saved.unsentConversations?[$0] })
                if let choice = record?.execution ?? saved.creationChoices?[tabID], choice.peerID == deviceStore.peerID {
                    store.windowExecutionChoice = choice
                }
                let start = ConversationStore.Start.restoring(
                    conversationID: conversationID, draft: draft, ifEmpty: lone ? .firstOrDraft : .draft)
                let tab = ConversationTab(id: tabID, store: store, start: start)
                if case .open(let id) = start { tab.restoreTitle(for: id, savedTitle: saved.conversationTitles?[tabID]) }
                return tab
            }
        }
        let groups = saved.panes.compactMapValues { TabGroup(tabs: $0.tabs, selected: $0.selected) }
        replaceEditors(restored, layout: WorkspaceLayout(grid: saved.layout, groups: groups, focused: saved.focused) ?? WorkspaceLayout(tab: restored[0].id))
        restoreTabIdentities(from: saved)
        var restoredTools = saved.tools.normalized()
        restoredTools.outlinePresentation = restoredTools.outlinePresentation ?? outlinePresentation
        tools = restoredTools
        pinned = saved.pinned
        for group in workspace.groupIDs { editors[workspace.groups[group]!.selected]?.activate() }
    }
}
