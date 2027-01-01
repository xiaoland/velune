import AppKit
import Combine

@MainActor final class WorkspaceSheetCoordinator {
    enum Kind: Equatable {
        case rename(String), delete
        case composer(UUID), conversation(UUID), artifact(UUID), shortcuts, agentURI, mcp, hapi
    }

    private let model: ConversationWindowModel
    private weak var parent: NSWindow?
    private var subscriptions = Set<AnyCancellable>()
    private var current: (kind: Kind, window: NSWindow)?
    private var scheduled = false
    private(set) var activeKind: Kind?

    init(window: NSWindow, model: ConversationWindowModel) {
        parent = window
        self.model = model
        model.objectWillChange.sink { [weak self] in self?.schedule() }.store(in: &subscriptions)
        model.agentURI.$showsAgentURI.dropFirst().sink { [weak self] _ in self?.schedule() }.store(in: &subscriptions)
        NotificationCenter.default.publisher(for: NSWindow.didEndSheetNotification, object: window)
            .sink { [weak self] _ in self?.schedule() }.store(in: &subscriptions)
    }

    private func schedule() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            scheduled = false
            sync()
        }
    }

    private var request: Kind? {
        if let target = model.renameTarget { return .rename(target.id) }
        if !model.deleteTargets.isEmpty { return .delete }
        if let tab = model.sheetTab { return .conversation(tab.id) }
        if let tab = model.composerSheetTab { return .composer(tab.id) }
        if let tab = model.artifactSheet { return .artifact(tab.id) }
        if model.showsShortcutHelp { return .shortcuts }
        if model.agentURI.showsAgentURI { return .agentURI }
        if model.mcpShareTarget != nil { return .mcp }
        if model.hapiShareTarget != nil { return .hapi }
        return nil
    }

    var blocksTabClose: Bool {
        guard let kind = current?.kind ?? request else { return parent?.attachedSheet != nil }
        switch kind {
        case .conversation, .composer, .artifact: return false
        default: return true
        }
    }

    private func sync() {
        let request = self.request
        activeKind = request
        guard let parent, NSApp.activationPolicy() != .prohibited else { return }
        if let current {
            if request != current.kind { current.window.sheetParent?.endSheet(current.window) }
            return
        }
        guard let request else { return }
        let origin = model.sheetPreviewOrigin
        let host = origin?.window ?? parent
        guard host.attachedSheet == nil else { return }
        if request == .delete {
            confirmDelete(in: host)
            return
        }
        guard let content = content(for: request) else { return }
        let preview = model.isSheetPreview && content is ConversationSheetController
        let frame = NSRect(x: 0, y: 0, width: 400, height: 200)
        let sheet = preview
            ? ConversationPreviewPanel(contentRect: frame, styleMask: .titled, backing: .buffered, defer: true)
            : NSPanel(contentRect: frame, styleMask: .titled, backing: .buffered, defer: true)
        if let panel = sheet as? ConversationPreviewPanel {
            panel.permitsKeyWindow = host.canBecomeKey
            panel.appearance = host.appearance
        }
        sheet.isReleasedWhenClosed = false
        sheet.contentViewController = content
        let preferred = content.preferredContentSize
        let size = preferred.width > 0 && preferred.height > 0 ? preferred : content.view.fittingSize
        if size.width > 0, size.height > 0 { sheet.setContentSize(size) }
        current = (request, sheet)
        let editorID = model.focusedEditor.id
        let address = model.focused.store.selectedAddress
        let previous = model.sheetPreviewPreviousControl ?? origin
        if preview { sheet.initialFirstResponder = content.view }
        host.beginSheet(sheet) { [weak self, weak host, weak previous] _ in
            guard let self else { return }
            didEnd(request, restoreSideChatFocus: !preview)
            if preview, let host, model.focusedEditor.id == editorID, model.focused.store.selectedAddress == address,
               host.focusedControl === previous || host.focusedControl == nil {
                host.restoreFocus(to: previous)
            }
        }
        if preview { sheet.makeFirstResponder(content.view) }
    }

    private func dismiss(_ kind: Kind) {
        switch kind {
        case .rename: model.renameTarget = nil
        case .delete: model.deleteTargets = []
        case .conversation: model.closeSheet()
        case .composer: model.closeComposerSheet()
        case .artifact: model.closeArtifactSheet()
        case .shortcuts: model.showsShortcutHelp = false
        case .agentURI: model.agentURI.showsAgentURI = false
        case .mcp: model.mcpShareTarget = nil
        case .hapi: model.hapiShareTarget = nil
        }
    }

    private func didEnd(_ kind: Kind, restoreSideChatFocus: Bool = false) {
        current = nil
        if request == kind { dismiss(kind) }
        if restoreSideChatFocus, case .conversation = kind, model.focused.store.isSideChat { model.focused.composer.focusWhenShown() }
        schedule()
    }

    private func confirmDelete(in parent: NSWindow) {
        let targets = model.deleteTargets
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = targets.count == 1 ? L10n.text("删除会话？") : L10n.text("删除 {value} 个会话？", targets.count)
        let names = targets.prefix(4).map { target in
            let device = model.aggregated.devices.first { $0.store === target.device }?.name ?? target.device.peerID ?? L10n.text("本机")
            let title = target.conversation.title
            let shortTitle = title.count > 48 ? String(title.prefix(47)) + "…" : title
            return L10n.text("{0}（{1}）", shortTitle, device)
        }
        let more = targets.count > names.count ? "\n" + L10n.text("另有 {value} 个会话", targets.count - names.count) : ""
        alert.informativeText = names.joined(separator: "\n") + more + "\n\n" + L10n.text("将永久删除这些会话及其在各代理中的关联会话数据。此操作无法撤销。")
        alert.addButton(withTitle: L10n.text("取消")).keyEquivalent = "\u{1b}"
        let delete = alert.addButton(withTitle: L10n.text("删除"))
        delete.keyEquivalent = ""
        delete.hasDestructiveAction = true
        current = (.delete, alert.window)
        alert.beginSheetModal(for: parent) { [weak self] result in
            guard let self else { return }
            if result == .alertSecondButtonReturn {
                let current: [ConversationMenu.Target] = targets.compactMap { target in
                    let store = self.model.listStore(for: target.device)
                    guard store.device === target.device,
                          let conversation = store.conversation(id: target.conversation.id)
                              ?? self.model.allTabs.lazy.compactMap({ $0 as? ConversationTab }).filter({ $0.store.device === target.device })
                                  .compactMap({ $0.store.conversation(id: target.conversation.id) }).first,
                          conversation.runtimeID == target.conversation.runtimeID else { return nil }
                    return (store, conversation)
                }
                if current.count == targets.count,
                   ConversationMenu.operations(current).contains(where: { $0.action == .delete && $0.blocked == nil }) {
                    for batch in Dictionary(grouping: targets, by: { ObjectIdentifier($0.device) }).values {
                        if let device = batch.first?.device {
                            self.model.listStore(for: device).deleteConversations(batch.map(\.conversation))
                        }
                    }
                }
            }
            didEnd(.delete)
        }
    }

    private func content(for kind: Kind) -> NSViewController? {
        let dismiss: () -> Void = { [weak self] in
            guard let self, request == kind else { return }
            self.dismiss(kind)
        }
        switch kind {
        case .rename:
            guard let target = model.renameTarget else { return nil }
            let store = model.listStore(for: target.device)
            guard store.device === target.device else { dismiss(); return nil }
            return ConversationRenameController(store: store, conversation: target.conversation, dismiss: dismiss)
        case .conversation: return model.sheetTab.map { ConversationSheetController(window: model, tab: $0) }
        case .composer: return model.composerSheetTab.map { ComposerSheetController(window: model, tab: $0) }
        case .artifact: return model.artifactSheet.map { ArtifactViewController(tab: $0, sheetIn: model) }
        case .shortcuts: return ShortcutHelpController(dismiss: dismiss)
        case .agentURI: return AgentURIViewController(resolution: model.agentURI, device: model.list.device, openConversation: { [weak model] in model?.openOnListDevice($0) })
        case .mcp:
            guard let target = model.mcpShareTarget, let hub = DeviceHub.shared else { return nil }
            return MCPShareSheetController(sharing: hub.mcpSessionSharing, target: target, dismiss: dismiss)
        case .hapi:
            guard let target = model.hapiShareTarget, let hub = DeviceHub.shared else { return nil }
            return HapiShareSheetController(sharing: hub.hapiSharing, target: target, dismiss: dismiss)
        case .delete: return nil
        }
    }
}
