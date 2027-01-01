import AppKit

/// The one conversation the dock tools follow: the current conversation of the group the user focused last.
/// Platform focus decides the group; this value is read afresh from that decision and is never cached,
/// so content and header labels built from one snapshot always describe the same conversation.
@MainActor struct ToolTarget {
    let tab: ConversationTab
    let pane: UUID

    var title: String { tab.store.selectedConversationTitle ?? L10n.text("新会话") }
    var deviceName: String? {
        tab.store.device.peerID.map { DeviceHub.shared?.name(of: $0) ?? L10n.text("远程设备") }
    }
    /// Secondary text shown in every tool header; the device name is added for conversations that live on another device.
    var subject: String { deviceName.map { L10n.text("{0}（{1}）", title, $0) } ?? title }
}

extension ConversationWindowModel {
    /// nil when the focused group has no conversation to follow (an empty group or a document tab).
    var toolTarget: ToolTarget? {
        (focusedEditor as? ConversationTab).map { ToolTarget(tab: $0, pane: focusedPaneID) }
    }

    func reveal(_ target: ToolTarget) {
        focusConversation(target.tab)
    }
}
