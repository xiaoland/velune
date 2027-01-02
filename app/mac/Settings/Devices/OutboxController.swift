import AppKit
import Combine
import VeluneBindings

@MainActor final class OutboxController: SettingsSheetController {
    private let hub: DeviceHub
    private var watch: AnyCancellable?

    init(hub: DeviceHub) {
        self.hub = hub
        super.init(header: L10n.text("待执行操作"))
        preferredContentSize = NSSize(width: 560, height: 480)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        super.loadView()
        watch = hub.$state.combineLatest(hub.$failure).sink { [weak self] snapshot, error in
            self?.update(snapshot, error: error)
        }
    }

    private func update(_ snapshot: RemoteServiceSnapshot?, error: String?) {
        form.clear()
        if let error { form.add(deviceError(error)) }
        let actions = snapshot?.outbox ?? []
        if actions.isEmpty { form.note(L10n.text("没有待执行的操作")) }
        for item in actions {
            let name = snapshot?.contacts.first(where: { $0.peerId == item.peerId })?.name ?? String(item.peerId.prefix(8))
            form.section(name + " / " + (item.title.isEmpty ? item.conversationId : item.title))
            let row = ToolUI.row(DeviceRows.details(item.actionName, item.statusText), NSView())
            if !item.preview.isEmpty {
                let copy = SettingsControls.button(L10n.text("复制")) { [weak self] in self?.copyText(item.id) }
                copy.image = NSImage(systemSymbolName: "doc.on.doc", accessibilityDescription: L10n.text("复制"))
                copy.imagePosition = .imageOnly
                copy.toolTip = L10n.text("复制")
                row.addArrangedSubview(copy)
            }
            if item.canCancel || item.needsAttention {
                let remove = SettingsControls.button(item.removalTitle) { [weak self] in
                    guard let self else { return }
                    confirmDeviceAction(in: self.view.window,
                                        title: item.canCancel ? L10n.text("取消这项操作？") : L10n.text("移除这条记录？"),
                                        detail: item.preview, action: item.removalTitle) { [weak self] in
                        self?.hub.removeAction(item.id)
                    }
                }
                row.addArrangedSubview(remove)
            }
            form.add(row)
            if !item.preview.isEmpty { form.note(item.preview) }
            if let detail = item.detail { form.note(L10n.diagnostic(detail)) }
        }
    }

    private func copyText(_ id: String) {
        do {
            let text = try hub.remoteEndpoint().outboxText(id: id)
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
        } catch { update(hub.state, error: ClientTelemetry.message(error)) }
    }
}
private extension OutboxItem {
    var actionName: String {
        switch kind {
        case .send: L10n.text("发送消息")
        case .queue: L10n.text("排队消息")
        case .stop: L10n.text("停止本轮")
        }
    }
    var statusText: String {
        switch phase {
        case .waiting: L10n.text("等待连接或前序操作")
        case .delivering: L10n.text("正在执行")
        case .retrying: L10n.text("等待重试（已尝试 {0}/{1} 次）", Int(attempts), Int(maxAttempts))
        case .rejected: L10n.text("未执行")
        case .uncertain: L10n.text("结果未知，请核对会话")
        }
    }
    var removalTitle: String { canCancel ? L10n.text("取消操作") : L10n.text("移除记录") }
}
