import AppKit

extension ShortcutCommand {
    var opensPalette: Bool {
        switch self {
        case .commandPalette, .openConversation, .chooseRuntime, .chooseModel, .chooseEffort, .choosePermission, .chooseWorkingDirectory: true
        default: false
        }
    }
}

extension ConversationWindowModel {
    /// Restore the editor context captured before the child window took keyboard focus.
    func preparePaletteExecution() -> Bool {
        guard let (target, editor) = paletteTarget else { return true }
        guard pane(holding: editor) != nil,
              conversationTabs.contains(where: { $0 === target }) || editors[editor] is ArtifactTab else {
            closePalette()
            return false
        }
        if focusedEditor.id != editor { selectTab(editor) }
        if target === sheetTab || target === composerSheetTab { focusConversation(target) }
        return true
    }

    @discardableResult func returnToComposer() -> ComposerContext {
        let input = composerContext()
        closePalette()
        input.model.focusWhenShown()
        return input
    }

    private var store: ConversationStore { commandTab.store }

    func canPerform(_ command: ShortcutCommand, composerCommand: Bool = false, for context: ConversationStore? = nil) -> Bool {
        let editor = paletteTarget.flatMap { editors[$0.editor] } ?? focusedEditor
        let group = paletteTarget.flatMap { pane(holding: $0.editor) } ?? focusedPane
        if context == nil, artifactSheet != nil || !(editor is ConversationTab) {
            switch command {
            case .newProject, .newConversation, .newConversationWindow, .newWindow, .openConversation, .newTab, .reopenClosedTab, .closeTab, .closeWindow,
                 .splitRight, .splitDown, .commandPalette, .leftArea, .rightArea, .bottomArea, .editorOnly,
                 .problems, .shortcutHelp, .nextAttention, .nextTab, .previousTab, .moveTabToNewWindow,
                 .zoomIn, .zoomOut, .resetZoom,
                 .closeSplit, .nextPane, .previousPane, .keepInFront, .showList, .showOutline, .selectTab1, .selectTab2, .selectTab3, .selectTab4, .selectTab5, .selectTab6, .selectTab7, .selectTab8, .selectTab9: break
            default: return false
            }
        }
        let tab = conversationTab(for: context)
        let store = tab.store
        let input = existingComposer(for: tab).map { ComposerContext(tab: tab, model: $0) }
        return switch command {
        case .newProject: !application.isShuttingDown
        case .newConversation: !store.isSideChat && !store.device.enabledRuntimeInstances.isEmpty
        case .reopenClosedTab: canReopenClosedTab
        case .newWindow: openWorkspaceWindow != nil
        case .newConversationWindow: openWorkspaceWindow != nil && !store.isSideChat && !store.device.enabledRuntimeInstances.isEmpty
        case .openConversation, .newTab, .closeTab, .closeWindow, .find, .splitRight, .splitDown, .commandPalette, .focusTranscript, .leftArea, .rightArea, .bottomArea, .editorOnly, .problems, .shortcutHelp, .nextAttention: true
        case .stop: store.canCancel
        case .stopSubAgents: store.canStopSubAgents
        case .continueTurn: input?.submission(for: composerCommand ? .afterCommand : .draft).canResume ?? false
        case .compactContext: input?.canCompact ?? false
        case .sideChat: input?.sideChatTarget != nil
        case .attach: store.allowsAttachments && !store.isShuttingDown
        case .chooseRuntime: !store.device.enabledRuntimeInstances.filter { !store.isSideChat || store.device.supportsSideChat(agentID: $0.id) }.isEmpty && !store.isShuttingDown
        case .chooseModel: input?.canSwitchModel ?? false
        case .chooseEffort: input?.canSwitchModel == true && (input?.reasoningEffortOptions.isEmpty == false || input?.nextTurn?.choice.effort != nil)
        case .choosePermission: input?.canSwitchModel == true && input?.permissionModeOptions.isEmpty == false
        case .chooseWorkingDirectory: input?.canChangeWorkingDirectory ?? false
        case .reload: store.canReloadFromRuntimes
        case .closeSplit, .nextPane, .previousPane: isSplit
        case .back: store.navigation.back != nil
        case .forward: store.navigation.forward != nil
        case .selectTab1, .selectTab2, .selectTab3, .selectTab4, .selectTab5, .selectTab6, .selectTab7, .selectTab8, .selectTab9: command.tabPosition.map { $0 <= group.tabs.count } == true
        case .nextTab, .previousTab: group.tabs.count > 1
        case .moveTabToNewWindow: canMoveTabToNewWindow
        case .keepInFront: WindowPinning.shared.canPin
        case .showList: canToggle(.list)
        case .showOutline: canToggle(.outline)
        case .focusComposer: store.isSideChat || canToggle(.composer)
        case .showAgents: canToggle(.agents)
        case .showBackgroundTasks: canToggle(.backgroundTasks)
        case .showSessionInfo: canToggle(.sessionInfo)
        case .zoomIn, .zoomOut, .resetZoom: command.canPerformZoom
        case .globalShow, .globalNewConversation: false
        }
    }

    func perform(_ command: ShortcutCommand, for context: ConversationStore? = nil, in host: NSWindow? = nil) {
        guard preparePaletteExecution(), canPerform(command, for: context) else { return }
        let tab = conversationTab(for: context)
        let targetWindow = paletteTarget != nil ? window : (host ?? WorkspaceWindows.shared.commandKeyWindow ?? window)
        if !command.opensPalette { closePalette() }
        performResolved(command, tab: tab, in: targetWindow)
    }

    func resolveComposerCommand(_ command: ShortcutCommand, for store: ConversationStore) -> ComposerModel.SlashDispatch? {
        guard let tab = conversationTabs.first(where: { $0.store === store }),
              canPerform(command, composerCommand: true, for: store) else { return nil }
        if command == .newConversation {
            let device = store.device
            return { consume in self.focusComposerOfNewTab(self.openNewConversationTab(device: device, beforePresent: consume)) }
        }
        let host = existingComposer(for: tab)?.textView?.window ?? window
        return { consume in
            consume()
            self.performResolved(command, tab: tab, in: host)
        }
    }

    private func performResolved(_ command: ShortcutCommand, tab: ConversationTab, in host: NSWindow?) {
        let store = tab.store
        switch command {
        case .newProject: AuxiliaryWindows.shared.createProject(preferred: store.device)
        case .newConversation:
            if canTargetConversation { createConversation() } else { closeArtifactSheet(); openInNewTab(); focusComposerOfNewTab(focusedEditor as? ConversationTab) }
        case .openConversation: showPalette(.conversations)
        case .newTab: openInNewTab(); focusComposerOfNewTab(focusedEditor as? ConversationTab)
        case .reopenClosedTab: reopenClosedTab()
        case .newWindow: openWorkspaceWindow?(.workspace, WindowSeed(), nil)
        case .newConversationWindow: openWorkspaceWindow?(.single, WindowSeed(device: store.device === application ? device : store.device.peerID), nil)
        case .closeTab: if artifactSheet != nil { closeArtifactSheet() } else if !hasConversationFocus { closeTab(focusedEditor.id) } else if tab === sheetTab { closeSheet() } else if tab === composerSheetTab { closeComposerSheet() } else { closeTab(tab.id) }
        case .closeWindow: host?.performClose(nil)
        case .find: find(in: host, tab: tab)
        case .stop: store.cancel()
        case .stopSubAgents: store.stopSubAgents()
        case .continueTurn: composerContext(for: tab).resume()
        case .compactContext: composerContext(for: tab).compactContext()
        case .sideChat: openSideChat(from: tab)
        case .attach: composerContext(for: tab).chooseAttachments()
        case .chooseRuntime: showPalette(.runtime)
        case .chooseModel: showPalette(.model)
        case .chooseEffort: showPalette(.effort)
        case .choosePermission: showPalette(.permission)
        case .chooseWorkingDirectory: showPalette(.workingDirectory)
        case .nextAttention: goToNextAttention()
        case .reload: store.reloadFromRuntimes()
        case .splitRight: split(.horizontal)
        case .splitDown: split(.vertical)
        case .closeSplit: closePane(focusedPaneID)
        case .back: focused.goBack()
        case .forward: focused.goForward()
        case .selectTab1, .selectTab2, .selectTab3, .selectTab4, .selectTab5, .selectTab6, .selectTab7, .selectTab8, .selectTab9:
            if let position = command.tabPosition { selectTab(at: position) }
        case .nextPane: focusNeighbour(forward: true)
        case .previousPane: focusNeighbour(forward: false)
        case .nextTab: selectNeighbourTab(forward: true)
        case .previousTab: selectNeighbourTab(forward: false)
        case .moveTabToNewWindow: if artifactSheet != nil { moveArtifactSheetToWindow() } else { moveToNewWindow(focusedEditor.id) }
        case .keepInFront: WindowPinning.shared.toggle(window: host)
        case .commandPalette: showPalette(.commands)
        case .focusTranscript: tab.focusTranscript()
        case .showList: toggle(.list)
        case .showOutline: toggle(.outline)
        case .focusComposer:
            if tab === sheetTab || tab === composerSheetTab { tab.composer.focusWhenShown() } else { focusComposer() }
        case .showAgents: toggle(.agents)
        case .showBackgroundTasks: toggle(.backgroundTasks)
        case .showSessionInfo: toggle(.sessionInfo)
        case .zoomIn, .zoomOut, .resetZoom: command.performZoom()
        case .leftArea: tools.toggleArea(.left)
        case .rightArea: tools.toggleArea(.right)
        case .bottomArea: tools.toggleArea(.bottom)
        case .editorOnly: tools.toggleEditorOnly()
        case .problems: AuxiliaryWindows.shared.showProblems()
        case .shortcutHelp: showsShortcutHelp = true
        case .globalShow, .globalNewConversation: break
        }
    }

    func goToNextAttention() {
        let current = store.loadedConversationID
        let waiting = application.waitingConversationIDs
        if !store.pendingInteractions.isEmpty { commandTab.focusInteraction(); return }
        let listed = list.conversations.sorted { createdDescending($0, $1) }
        let ordered = listed.filter { waiting.contains($0.id) } + listed.filter { $0.status == .unread && !$0.failed && !waiting.contains($0.id) }
            + listed.filter { $0.status == .unread && $0.failed && !waiting.contains($0.id) }
        guard let next = ordered.first(where: { $0.id != current }) else { NSSound.beep(); return }
        openOnListDevice(next.id)
        if waiting.contains(next.id) { focused.focusInteraction() } else { composer(for: focused).focusWhenShown() }
    }
}
