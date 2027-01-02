import Combine
import UIKit

final class OutboxViewController: DeviceSettingsListController {
    private let directory: DeviceDirectory
    private var failure: String?

    init(directory: DeviceDirectory) {
        self.directory = directory
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("待执行操作")
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        directory.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
    }

    override func sections() -> [(String, [Row])] {
        var groups: [(String, [Row])] = []
        if let failure { groups.append((L10n.text("需要处理"), [Row(id: "error", title: failure)])) }
        let actions = directory.state?.outbox ?? []
        if actions.isEmpty { groups.append(("", [Row(id: "empty", title: L10n.text("没有待执行的操作"))])) }
        // The list uses its visible header as the diffable section identifier.
        // Several queued messages can belong to the very same session.
        for (index, item) in actions.enumerated() {
            let session = item.title.isEmpty ? item.conversationId : item.title
            let name = "\(index + 1). " + directory.trustedName(item.peerId) + " / " + session
            var rows = [Row(id: item.id, title: item.actionName, detail: item.statusText)]
            if !item.preview.isEmpty {
                rows.append(Row(id: "copy-" + item.id, title: item.preview, symbol: "doc.on.doc", action: true))
            }
            if let detail = item.detail { rows.append(Row(id: "detail-" + item.id, title: L10n.diagnostic(detail))) }
            if item.canCancel || item.needsAttention {
                rows.append(Row(id: "remove-" + item.id, title: item.removalTitle, action: true, destructive: true))
            }
            groups.append((name, rows))
        }
        return groups
    }

    override func select(_ id: String) {
        guard let item = directory.state?.outbox.first(where: { id == "copy-" + $0.id || id == "remove-" + $0.id }) else { return }
        if id == "copy-" + item.id {
            Task {
                do {
                    let text = try await RemoteService.shared.service { try $0.outboxText(id: item.id) }
                    UIPasteboard.general.setItems([["public.utf8-plain-text": text]], options: [.localOnly: true])
                } catch { failure = mobileError(error); refreshRows() }
            }
            return
        }
        let prompt = UIAlertController(title: item.canCancel ? L10n.text("取消这项操作？") : L10n.text("移除这条记录？"),
                                      message: item.preview, preferredStyle: .alert)
        prompt.addAction(UIAlertAction(title: L10n.text("保留"), style: .cancel))
        prompt.addAction(UIAlertAction(title: item.removalTitle, style: .destructive) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                do {
                    try await RemoteService.shared.service { try $0.removeOutboxItem(id: item.id) }
                    self.failure = nil
                } catch { self.failure = mobileError(error) }
                self.refreshRows()
            }
        })
        present(prompt, animated: true)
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
