import AppKit
import VeluneBindings

extension ApplicationMenus {
    @MainActor struct Context {
        let key: NSWindow?
        let window: ConversationWindowModel?
        let tab: ConversationTab?
        var store: ConversationStore? { tab?.store }

        init(key: NSWindow?, window: ConversationWindowModel?) {
            self.key = key
            self.window = window
            tab = window?.commandTab
        }

        var conversation: Conversation? {
            guard window?.canTargetConversation == true, let store, !store.isSideChat,
                  let id = store.loadedConversationID else { return nil }
            return store.conversation(id: id)
        }

        var input: ComposerContext? {
            guard let window, window.canTargetConversation, let tab,
                  let model = window.existingComposer(for: tab) else { return nil }
            return ComposerContext(tab: tab, model: model)
        }

        var share: LocalSessionShareTarget? {
            guard let conversation, let store else { return nil }
            return LocalSessionShareTarget.local(conversation, device: store.device)
        }

        var forkPoint: String? {
            guard window?.canTargetConversation == true, let store, store.canFork else { return nil }
            return store.transcript.rows.reversed().lazy.compactMap { $0.fork }.first
        }

        var target: MenuTarget {
            MenuTarget(key: key.map(ObjectIdentifier.init), tab: tab?.id, conversationID: store?.loadedConversationID)
        }
    }

    struct MenuTarget: Equatable {
        let key: ObjectIdentifier?
        let tab: UUID?
        let conversationID: String?
    }

    /// Menu clicks must still refer to the tab and conversation displayed when the menu opened.
    /// Keyboard shortcuts always act on the current context.
    @MainActor final class Tracking {
        private var open: Set<NSMenu> = []
        private var targets: [NSMenu: MenuTarget] = [:]

        var isEmpty: Bool { open.isEmpty }
        func contains(_ menu: NSMenu) -> Bool { open.contains(menu) }

        func begin(_ menu: NSMenu, target: MenuTarget?) {
            open.insert(menu)
            targets[menu] = target
        }

        func end(_ menu: NSMenu) {
            open.remove(menu)
            guard targets[menu] != nil else { return }
            // AppKit can deliver the action after menuDidClose in the same run-loop turn.
            DispatchQueue.main.async { [weak self, weak menu] in
                guard let self, let menu, !open.contains(menu) else { return }
                targets[menu] = nil
            }
        }

        func permits(_ item: NSMenuItem, in context: Context, title: String?) -> Bool {
            guard NSApp.currentEvent?.type != .keyDown, let menu = item.menu, let target = targets[menu] else { return true }
            return target == context.target && (title == nil || title == item.title)
        }
    }
}
