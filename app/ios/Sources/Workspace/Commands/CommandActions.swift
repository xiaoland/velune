import UIKit

extension WorkspaceController {
    func canPerform(_ command: WorkspaceCommand) -> Bool { action(for: command) != nil }

    func perform(_ command: WorkspaceCommand) { action(for: command)?() }

    /// Resolve against the current focus each time. A menu may stay open while
    /// the focused pane, connection or ownership of the input changes.
    func action(for command: WorkspaceCommand) -> (() -> Void)? {
        let host = presenter as? WorkspaceViewController
        let pane = host?.focusedConversation
        if let pane, pane.sideChatOwnsInput {
            switch command {
            case .stop: return pane.canStopSideChat ? { pane.stopSideChat() } : nil
            case .submit, .steer, .stopSubAgents, .continueTurn, .compactContext, .sessionControl, .chooseRuntime, .chooseModel,
                 .chooseEffort, .choosePermission, .executionSettings: return nil
            default: break
            }
        }
        if lists.browsers.isEmpty {
            switch command {
            case .settings, .connectionSettings, .diagnosticsSettings, .telemetrySettings,
                 .problems, .shortcutHelp, .devices, .newWindow, .closeWindow: break
            default: return nil
            }
        }
        let store = windowStore
        let layout = store.layout
        let model = model
        switch command {
        case .newConversation, .newTab:
            guard let peer = newConversationPeer else { return nil }
            return { self.newConversation(on: peer, placement: .newTab) }
        case .newWindow:
            guard supportsMultipleWindows, let openWindow else { return nil }
            return { openWindow(store.newWindowRoute()) }
        case .newConversationWindow:
            guard supportsMultipleWindows, let openWindow, let peer = store.applicationPeer(among: newConversationDevices.map(\.peer)),
                  let browser = lists.browser(peer) else { return nil }
            return {
                let agents = browser.enabledHarnesses
                let runtime = agents.first?.id ?? ""
                openWindow(store.newWindowRoute(target: ConversationTarget(peer: peer, runtime: runtime, cwd: nil)))
            }
        case .closeWindow: return supportsMultipleWindows ? dismissWindow : nil
        case .moveTabToNewWindow:
            guard supportsMultipleWindows, let openWindow, let tab = store.focusedTab,
                  let route = store.routeForMovingTab(tab.id) else { return nil }
            return { openWindow(route) }
        case .openConversation: return { [self] in palette = palette == .conversations ? nil : .conversations }
        case .reopenClosedTab: return store.canReopenClosedTab ? { store.reopenClosedTab() } : nil
        case .closeTab:
            if let tab = store.focusedTab { return { store.close(tab: tab.id) } }
            return layout.isSplit ? { store.closeGroup(store.focusedGroup.id) } : nil
        case .splitRight, .splitDown:
            guard layout.groups.count < WorkspaceLayout.maximumGroups else { return nil }
            return { store.split(command == .splitRight ? .horizontal : .vertical) }
        case .closeSplit: return layout.isSplit ? { store.closeGroup(store.focusedGroup.id) } : nil
        case .back: return store.canGoBack ? { store.back() } : nil
        case .forward: return store.canGoForward ? { store.forward() } : nil
        case .nextPane, .previousPane:
            return layout.isSplit ? { store.focusNeighbourGroup(forward: command == .nextPane) } : nil
        case .nextTab, .previousTab:
            guard store.focusedGroup.tabs.count > 1 else { return nil }
            return { store.selectNeighbourTab(forward: command == .nextTab) }
        case .selectTab1, .selectTab2, .selectTab3, .selectTab4, .selectTab5, .selectTab6, .selectTab7, .selectTab8, .selectTab9:
            let count = store.focusedGroup.tabs.count
            guard let position = command.tabPosition, position == 9 ? count > 0 : position <= count else { return nil }
            return { store.selectTab(at: position) }
        case .allTabs:
            guard host != nil, !store.focusedGroup.tabs.isEmpty else { return nil }
            return { self.palette = .tabs }
        case .archivedConversations:
            guard host != nil, lists.visible.contains(where: { store.directory.isConnected($0.peer) }) else { return nil }
            return { self.palette = .archived }
        case .find:
            guard let model else { return focusSearch }
            return { model.inlineOutline = false; model.find.show() }
        case .searchConversations: return focusSearch
        case .nextAttention: return goToNextAttention
        case .reload:
            guard let model, !model.isNew, store.directory.isConnected(model.peer) else { return nil }
            return { model.requestReload() }

        case .submit:
            guard let model else { return nil }
            let composer = model.composer, deferred = store.directory.defersActions(for: model)
            guard (deferred ? composer.deferredMode : composer.primarySubmit) != nil,
                  deferred || store.directory.isConnected(model.peer) || model.peer == "preview" else { return nil }
            return { composer.send(deferred: deferred) }
        case .stop:
            guard let model else { return nil }
            let deferred = store.directory.defersActions(for: model)
            guard deferred || store.directory.isConnected(model.peer) || model.peer == "preview" else { return nil }
            return model.resolveStop(from: presenter, deferred: deferred)
        case .stopSubAgents:
            guard let model, model.snapshot?.followUp.canStopSubAgents == true, !model.busy && !model.stoppingSubAgents else { return nil }
            return model.stopSubAgents
        case .continueTurn:
            guard let model, model.canResume else { return nil }
            return model.resume
        case .sessionControl:
            guard let model, model.controlMenuAction != nil, !model.busy, model.activeTakeover == nil else { return nil }
            return { model.requestSessionControl(from: self.presenter) }
        case .compactContext:
            guard let model, model.snapshot?.followUp.canCompact == true else { return nil }
            return model.compact
        case .sideChat:
            guard let pane, pane.model === model, pane.canOpenSideChat else { return nil }
            return pane.openSideChat
        case .steer:
            guard let composer = model?.composer, composer.canSteer else { return nil }
            return { composer.steer(); self.focusComposer() }
        case .executionSettings:
            guard let host, let model, pane?.model === model, model.editing == nil else { return nil }
            return host.showExecutionSettings
        case .composerStatus:
            guard let model, model.snapshot != nil, let presenter else { return nil }
            return { ComposerDetails.present(.status, model: model, from: presenter) }
        case .composerQuota:
            guard let model, model.composer.canReadQuota, let presenter else { return nil }
            return { ComposerDetails.present(.quota, model: model, from: presenter) }
        case .retainedInputs:
            guard let model, let presenter, model.composer.canOfferRetainedInputs,
                  model.composer.hasInput || !model.composer.retainedInputs.isEmpty else { return nil }
            return { ComposerDetails.present(.drafts, model: model, from: presenter) { entry in self.openComposerDraft(entry, peer: model.peer) } }
        case .previousInput, .nextInput:
            let direction: InputHistoryDirection = command == .previousInput ? .older : .newer
            guard let model, model.canBrowseComposerHistory(direction) else { return nil }
            return { if model.browseComposerHistory(direction) { self.focusComposer() } }
        case .chooseRuntime: return choose(.runtime)
        case .chooseModel: return choose(.model)
        case .chooseEffort: return choose(.effort)
        case .choosePermission: return choose(.permission)

        case .commandPalette: return { [self] in palette = palette == .commands ? nil : .commands }
        case .selectSidebarRows, .sidebarActions:
            guard !WorkspaceCommand.legacyInterface,
                  command == .selectSidebarRows ? !lists.listSections.isEmpty : sidebarHasActions else { return nil }
            return { self.requestSidebarCommand(command) }
        case .showList:
            return { [self] in
                if usesDocks { store.mutate { $0.tools.toggle(.list) } }
                else { sidebarVisible.toggle() }
            }
        case .bottomArea: return usesDocks ? { store.mutate { $0.tools.toggleArea(.bottom) } } : nil
        case .editorOnly: return usesDocks ? { store.mutate { $0.tools.toggleEditorOnly() } } : nil
        case .showOutline:
            guard model != nil || usesDocks && layout.tools.isOpen(.outline) else { return nil }
            if ConversationPreferences.inlineOutline, let inline = action(for: .inlineOutline) { return inline }
            return { self.togglePanel(.outline) }
        case .inlineOutline:
            guard !WorkspaceCommand.legacyInterface, let model,
                  model.inlineOutline || model.snapshot?.transcriptOutline.isEmpty == false else { return nil }
            return { [self] in
                if !model.inlineOutline {
                    model.find.shown = false
                    if inspectorVisible, inspectorPanel == .outline { inspectorVisible = false }
                    if usesDocks, store.layout.tools.isOpen(.outline) { store.mutate { $0.tools.toggle(.outline) } }
                }
                model.inlineOutline.toggle()
            }
        case .focusComposer: return model != nil && model?.openFailure == nil ? { self.focusComposer() } : nil
        case .showAgents, .showBackgroundTasks:
            let panel: ConversationPanel = command == .showAgents ? .agents : .tasks
            guard model != nil || usesDocks && layout.tools.isOpen(panel.tool) else { return nil }
            return { self.togglePanel(panel) }
        case .latest:
            guard let model, model.snapshot != nil else { return nil }
            return model.scrollToLatest
        case .focusTranscript, .attach:
            guard let area = host?.paneCommandArea, area.canPerformReadingCommand(command) else { return nil }
            return { area.performReadingCommand(command) }
        case .problems:
            return { [self] in
                if host != nil { settingsDestination = .problems }
                else { problems = true }
            }
        case .devices: return { self.managingDevices = true }
        case .settings, .connectionSettings, .diagnosticsSettings, .telemetrySettings:
            return host != nil ? { self.settingsDestination = command } : nil
        case .shortcutHelp: return { self.shortcutHelp = true }
        }
    }

    private func choose(_ mode: PaletteMode) -> (() -> Void)? {
        guard let model, ExecutionMenu.choices(mode, model: model, workspace: self).contains(where: \.enabled) else { return nil }
        return { self.palette = mode }
    }
}
