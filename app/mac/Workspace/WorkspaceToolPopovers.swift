import AppKit
import VeluneBindings

@MainActor final class WorkspaceToolPopovers: NSObject, NSPopoverDelegate {
    private let model: ConversationWindowModel
    private var popovers: [ToolWindowKind: NSPopover] = [:]
    private var context: Context?

    private struct Context: Equatable {
        let tab: UUID
        let pending: String?
        let loaded: String?
        let outline: OutlinePresentation
    }

    init(model: ConversationWindowModel) {
        self.model = model
        super.init()
    }

    func follow(_ tab: ConversationTab) {
        let next = Context(tab: tab.id, pending: tab.store.pendingConversationID, loaded: tab.store.loadedConversationID,
                           outline: model.outlinePresentation)
        defer { context = next }
        guard let context, context != next else { return }
        let conversationChanged = context.tab != next.tab || context.loaded != next.loaded
            || (next.pending != nil && context.pending != next.pending)
        if conversationChanged || context.outline != next.outline { model.outlinePopover = false }
        if conversationChanged {
            model.agentsPopover = false
            model.backgroundTasksPopover = false
        }
    }

    func present(_ kind: ToolWindowKind, anchor: NSView?, shown: Bool) {
        if !shown {
            popovers[kind]?.performClose(nil)
            return
        }
        guard NSApp.activationPolicy() != .prohibited, popovers[kind]?.isShown != true,
              let anchor, anchor.window != nil, !anchor.isHiddenOrHasHiddenAncestor else { return }
        let popover = NSPopover()
        popover.behavior = .transient
        popover.delegate = self
        popover.contentViewController = ToolContentFactory.make(kind, window: model, presentation: .popover)
        popovers[kind] = popover
        let visible = anchor.bounds.intersection(anchor.visibleRect)
        let rect = anchor is NSButton ? anchor.bounds : visible.divided(atDistance: PaneChrome.barHeight, from: .maxYEdge).slice
        popover.show(relativeTo: rect, of: anchor, preferredEdge: .minY)
    }

    func popoverDidClose(_ notification: Notification) {
        guard let popover = notification.object as? NSPopover,
              let kind = popovers.first(where: { $0.value === popover })?.key else { return }
        popovers[kind] = nil
        switch kind {
        case .outline: if model.outlinePopover { model.outlinePopover = false }
        case .agents: if model.agentsPopover { model.agentsPopover = false }
        case .backgroundTasks: if model.backgroundTasksPopover { model.backgroundTasksPopover = false }
        default: break
        }
    }
}
