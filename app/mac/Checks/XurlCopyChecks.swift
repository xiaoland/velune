#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func xurlCopyChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    let device = DeviceStore.preview()
    let window = ConversationWindowModel(application: device, kind: .workspace)
    let store = window.focused.store
    let expected = "agents://claude/00000000-0000-4000-8000-0000000000a1"
    var snapshot = device.previewSnapshots["sample-0"]!
    snapshot.conversation = Conversation(id: "claude:00000000-0000-4000-8000-0000000000a1",
                                         title: "合成会话", updatedAtUnixMs: nil, runtimeID: "claude", cwd: nil)
    snapshot.contextRuntimeID = "claude"
    snapshot.conversation.agentsURI = expected
    store.checkAccess.isDraft = false
    store.checkAccess.apply(snapshot)

    func copyItem(for target: Conversation) -> NSMenuItem {
        let menu = NSMenu.workspace()
        let targets: [ConversationMenu.Target] = [(store, target)]
        ConversationMenu.populate(menu, window: window, targets: targets) { targets }
        return menu.item(withTitle: L10n.text("复制与共享"))!.submenu!.item(withTitle: L10n.text("xURL 链接"))!
    }

    let id = snapshot.conversation.id
    precondition(!device.conversations.contains { $0.id == id } && device.directory.remembered[id] == nil)
    let opened = store.conversation(id: id)!
    precondition(opened.agentsURI == expected)
    let enabled = copyItem(for: opened)
    precondition(enabled.isEnabled && enabled.toolTip == nil)

    var unavailable = opened
    unavailable.agentsURI = nil
    unavailable.agentURIUnavailable = .linkedConversation
    let disabled = copyItem(for: unavailable)
    precondition(!disabled.isEnabled && disabled.toolTip == L10n.text("复合会话包含多个原生会话，请拷贝 Velune 链接"))
    unavailable.agentURIUnavailable = .unsupportedRuntime
    precondition(copyItem(for: unavailable).toolTip == L10n.text("此代理的会话不支持 xURL 链接"))

    print("PASS Mac xURL copy: off-list snapshot enables xURL, linked and unsupported sessions explain disabled copy")
    exit(0)
}
#endif
