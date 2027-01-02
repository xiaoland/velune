import AppKit
import OSLog
import Combine
import VeluneBindings

extension ConversationWindowModel {
    func attachDraftHandlers(_ drafts: ComposerDrafts) {
        drafts.changes.sink { [weak self] _ in self?.persistWorkspace() }.store(in: &draftHandlers)
        drafts.cursorChanges.sink { [weak self] _ in self?.objectWillChange.send() }.store(in: &draftHandlers)
        drafts.creations.sink { [weak self] creation in
            guard let self, let input = drafts.existing(creation.inputId) else { return }
            let tabs = self.conversationTabs.filter { tab in
                tab.store.isUnsentConversation && drafts.owns(input, for: tab)
            }
            guard !tabs.isEmpty else { return }
            for tab in tabs {
                let previous = tab.store.selectedConversationID ?? tab.store.loadedConversationID ?? ConversationStore.legacyNewConversationID
                drafts.reassociate(input, from: previous, to: creation.conversationId, targetTab: tab, publish: false)
            }
            tabs.forEach { $0.store.followComposerCreation(creation) }
            self.objectWillChange.send()
        }.store(in: &draftHandlers)
    }

    func drafts(for store: DeviceStore) -> ComposerDrafts {
        if store === application { return composerDrafts }
        guard let peer = hub?.peerID(of: store) else { return composerDrafts }
        if let drafts = remoteDrafts[peer] { return drafts }
        let drafts = ComposerDrafts(device: store)
        remoteDrafts[peer] = drafts
        attachDraftHandlers(drafts)
        return drafts
    }
    func listStore(for store: DeviceStore) -> ConversationStore {
        if store === application { return list }
        if let device = aggregated.devices.first(where: { $0.store === store }) { return aggregated.listStore(for: device) }
        return list
    }
    var sharedComposer: ComposerModel { composerDrafts.shared }
    func sharedComposer(for tab: ConversationTab) -> ComposerModel { drafts(for: tab.store.device).shared }
    func composerOwner(for tab: ConversationTab, tools placement: ToolWindowLayout? = nil) -> ComposerDrafts.Owner? {
        if tab.store.isSideChat || tab.store.loadedParentConversationID != nil { return nil }
        let placement = placement ?? tools
        if tab === sheetTab || tab === composerSheetTab { return .conversation(tab.store.selectedConversationID ?? tab.store.loadedConversationID ?? "tab:\(tab.id)") }
        switch placement[.composer].place {
        case .window, .docked: return .shared
        default: return .conversation(tab.store.selectedConversationID ?? tab.store.loadedConversationID ?? "tab:\(tab.id)")
        }
    }
    private func composerInputOwner(for tab: ConversationTab) -> ComposerDrafts.Owner? {
        guard composerOwner(for: tab) != nil else { return nil }
        return .conversation(tab.store.selectedConversationID ?? tab.store.loadedConversationID ?? "tab:\(tab.id)")
    }
    func composer(for tab: ConversationTab) -> ComposerModel {
        if tab === sheetTab, let source = sheetPreviewSource, let owner = Self.owning(tab: source.id) {
            return owner.composer(for: source)
        }
        guard let owner = composerInputOwner(for: tab) else { return tab.composer }
        let model = drafts(for: tab.store.device).model(for: owner, tab: tab)
        tab.composer = model
        return model
    }
    func existingComposer(for tab: ConversationTab) -> ComposerModel? {
        if tab === sheetTab, let source = sheetPreviewSource, let owner = Self.owning(tab: source.id) {
            return owner.existingComposer(for: source)
        }
        guard let owner = composerInputOwner(for: tab) else { return tab.composer }
        return drafts(for: tab.store.device).existingModel(for: owner)
    }
    func selectComposerDraft(_ entry: ComposerDraftEntry, for tab: ConversationTab) {
        switch entry.action {
        case .openConversation(let runtimeID, let conversationID):
            tab.store.openConversation(id: conversationID, runtimeID: runtimeID, move: .new)
        case .bindInput(let inputID):
            guard composerInputOwner(for: tab) != nil else { return }
            let context = tab.store.selectedConversationID ?? tab.store.loadedConversationID ?? ConversationStore.legacyNewConversationID
            let inputs = tab.store.device.composerInputs
            inputs.flushScheduledSave(for: composer(for: tab).id)
            inputs.selectDraft(inputID, in: context)
        }
    }
    func newComposerDraft(for tab: ConversationTab) {
        guard let owner = composerInputOwner(for: tab) else { return }
        drafts(for: tab.store.device).newDraft(replacing: composer(for: tab), owner: owner, tab: tab)
        objectWillChange.send()
        composer(for: tab).focusWhenShown()
    }
    func navigateComposer(to id: String, tab: ConversationTab, checkpointPrevious: Bool = true) {
        guard composerOwner(for: tab) != nil else { return }
        drafts(for: tab.store.device).navigate(to: id, tab: tab, checkpointPrevious: checkpointPrevious)
    }
    @discardableResult
    func createConversation() -> ConversationTab? {
        let tab: ConversationTab?
        if let shown = focusedEditor as? ConversationTab, shown.store.isUnsentConversation { tab = shown }
        else { tab = openNewConversationTab() }
        focusComposerOfNewTab(tab)
        return tab
    }
    /// The caret goes to the composer only when the user asked for a new conversation.
    /// Restoring a window, a remote event opening a tab and selecting an existing
    /// session never call this, so none of them takes focus.
    func focusComposerOfNewTab(_ tab: ConversationTab?) {
        guard let tab, tab.store.isUnsentConversation else { return }
        composer(for: tab).focusWhenShown()
    }
    func createConversation(in group: ConversationGroupKey, device target: DeviceStore? = nil) {
        let device = target ?? application
        let runtimeID: String? = if case .runtime(let id) = group { id } else { nil }
        let tab: ConversationTab?
        if let shown = focusedEditor as? ConversationTab, shown.store.isUnsentConversation {
            tab = shown
        } else {
            tab = openNewConversationTab(device: device, runtimeID: runtimeID)
        }
        guard let tab else { return }
        focusComposerOfNewTab(tab)
        let input = composerContext(for: tab)
        switch group {
        case .project(let id):
            let project = id.flatMap { key -> ComposerProject? in
                if let item = aggregated.composerProjectCatalog[.device(peerID: nil, key: key)]
                    ?? aggregated.composerProjectCatalog[.device(peerID: device.peerID, key: key)] { return item }
                guard let listed = device.directory.projects.first(where: { $0.path == key }) else { return nil }
                let selection = ComposerProjectSelection(id: .device(peerID: nil, key: listed.path),
                                                         name: device.directory.projectNames[listed.path])
                return ComposerProject(selection: selection, owner: device, project: listed)
            }
            selectComposerProject(project, for: input)
        case .runtime(let id):
            if let agent = device.enabledRuntimeInstances.first(where: { $0.id == id }) {
                if input.store.device === device {
                    if input.store.nextTurnAgentID != id || input.store.explicitComposerAgentID != nil {
                        chooseComposerAgent(agent, for: input)
                    }
                } else {
                    let target = composerProject(for: input)?.workspace(on: device, agent: agent)
                    changeComposerDevice(to: device, agent: agent.id, for: input, project: input.draftProject, workspace: target)
                }
            }
        default: break
        }
    }

    func changeComposerDevice(to device: DeviceStore, agent: String, for input: ComposerContext,
                              project: ComposerProjectSelection?, workspace: ComposerProject.Workspace?) {
        let tab = input.tab
        guard input.canChangeProject, editors[tab.id] === tab else { return }
        let source = input.model
        let revision = source.revision

        func apply() {
            guard editors[tab.id] === tab, source.revision == revision, composerContext(for: tab).canChangeProject,
                  device.enabledRuntimeInstances.contains(where: { $0.id == agent }) else { return }
            let store = ConversationStore(device: device)
            let replacement = ConversationTab(id: tab.id, store: store, start: .observeOnly)
            guard store.createConversation(runtimeID: agent, cwd: workspace?.cwd, project: workspace?.native, selection: project) else { return }
            drafts(for: tab.store.device).checkpoint()
            replaceEditor(tab, with: replacement)
            if let id = replacement.store.loadedConversationID { navigateComposer(to: id, tab: replacement, checkpointPrevious: false) }
            let destination = composer(for: replacement)
            destination.restoreSavedDraft(SavedComposerDraft(text: source.text, attachments: destination.attachments))
            replacement.store.noteExecutionEdit(runtimeID: agent, waitForPlan: true)
            if workspace != nil || project == nil { replacement.store.selectComposerRuntime(agent) }
            else { replacement.store.refreshNextTurn() }
            noteSelected(replacement)
            noteTabsChanged()
            persistWorkspace()
        }

        if source.attachments.isEmpty { apply(); return }
        guard let parent = window else { return }
        DispatchQueue.main.async {
            let warning = NSAlert()
            warning.messageText = L10n.text("更换执行设备？")
            warning.informativeText = L10n.text("正文会带到所选设备，附件会留在原设备的草稿中。")
            warning.addButton(withTitle: L10n.text("更换设备"))
            warning.addButton(withTitle: L10n.text("取消")).keyEquivalent = "\u{1b}"
            warning.beginSheetModal(for: parent) { if $0 == .alertFirstButtonReturn { apply() } }
        }
    }

    func openNewConversationTab(device: DeviceStore? = nil, runtimeID: String? = nil, cwd: String? = nil,
                                project: NewConversationProject? = nil, prefilledText: String? = nil,
                                beforePresent: (() -> Void)? = nil) -> ConversationTab? {
        let inherited = inheritedExecution().flatMap { value in
            (device == nil || device === value.0) && (runtimeID == nil || runtimeID == value.1.runtimeID) ? value : nil
        }
        let store = ConversationStore(device: device ?? inherited?.0 ?? application)
        store.windowExecutionChoice = inherited?.1
        let tab = ConversationTab(store: store, start: .observeOnly)
        let inheritsLocation = cwd == nil && project == nil
        let temporary = inheritsLocation && inherited?.1.temporary == true
        guard store.createConversation(runtimeID: runtimeID ?? inherited?.1.runtimeID, cwd: temporary ? nil : cwd ?? inherited?.2?.cwd,
                                       project: temporary ? nil : project ?? inherited?.2?.native,
                                       selection: inheritsLocation ? inherited?.1.project : nil, temporary: temporary) else { return nil }
        beforePresent?()
        insertTab(tab, at: afterShownTab)
        navigateComposer(to: tab.store.loadedConversationID ?? ConversationStore.legacyNewConversationID, tab: tab)
        if let prefilledText {
            composer(for: tab).restoreSavedDraft(SavedComposerDraft(text: prefilledText, attachments: []))
        }
        objectWillChange.send()
        noteSelected(tab)
        return tab
    }
    func releaseComposerForHandoff(_ editor: EditorTab) {
        guard let tab = editor as? ConversationTab, !tab.store.isSideChat,
              let replacement = drafts(for: tab.store.device).releaseEditingModel(tab.composer) else { return }
        for remaining in conversationTabs where remaining !== tab && remaining.composer === tab.composer {
            remaining.composer = replacement
        }
        if restoredComposerDraft === tab.composer { restoredComposerDraft = replacement }
    }
}

func composerDraftLabel(_ entry: ComposerDraftEntry) -> String {
    let source = switch entry.source {
    case .codex: L10n.text("来自 Codex 的草稿")
    case .retained: L10n.text("搁置草稿")
    case .submissionUnknown: L10n.text("发送结果未知")
    }
    let date = entry.updatedAtUnixMs > 0 ? Date(timeIntervalSince1970: Double(entry.updatedAtUnixMs) / 1000).formatted(date: .abbreviated, time: .shortened) : nil
    return [source, entry.summary, date].compactMap { $0 }.joined(separator: L10n.text("，"))
}
