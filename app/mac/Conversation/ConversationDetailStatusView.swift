import AppKit

/// Positions a pinned accessory in its reading or input column.
@MainActor class ConversationAccessorySlot: NSView {
    private var left: NSLayoutConstraint?
    private var contentWidth: NSLayoutConstraint?

    func display(_ content: NSView?) {
        subviews.forEach { $0.removeFromSuperview() }
        left = nil
        contentWidth = nil
        isHidden = content == nil
        guard let content else { return }
        content.translatesAutoresizingMaskIntoConstraints = false
        addSubview(content)
        let start = content.leadingAnchor.constraint(equalTo: leadingAnchor)
        let width = content.widthAnchor.constraint(equalToConstant: superview?.bounds.width ?? bounds.width)
        // Allow the pane to shrink before the new viewport is laid out.
        start.priority = .init(999)
        width.priority = .init(999)
        NSLayoutConstraint.activate([start, width, content.trailingAnchor.constraint(equalTo: trailingAnchor),
                                     content.topAnchor.constraint(equalTo: topAnchor),
                                     content.bottomAnchor.constraint(equalTo: bottomAnchor)])
        left = start
        contentWidth = width
    }

    func align(left: CGFloat, width: CGFloat) {
        if self.left?.constant != left { self.left?.constant = left }
        if contentWidth?.constant != width { contentWidth?.constant = width }
    }
}

@MainActor final class ConversationDetailStatusView: ConversationAccessorySlot {
    private enum State: Equatable {
        case hidden, deleting, forking, connectionLost, observation(String), recovery(String)
    }

    private var state: State = .hidden
    private var banner: RuntimeRecoveryBanner?

    override init(frame: NSRect) {
        super.init(frame: frame)
        isHidden = true
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func update(store: ConversationStore, showingTranscript: Bool) -> Bool {
        let recovery = store.runtimeRecovery
        let next: State
        if !showingTranscript { next = .hidden }
        else if store.isDeletingMessage { next = .deleting }
        else if store.isForking { next = .forking }
        else if store.followUp.guestConnectionLost { next = .connectionLost }
        else if let failure = store.projection.observationFailure { next = .observation(failure) }
        else if let recovery { next = .recovery(recovery.id) }
        else { next = .hidden }

        if state != next {
            state = next
            banner = nil
            switch next {
            case .hidden: display(nil)
            case .deleting, .forking:
                display(progress(next == .deleting ? L10n.text("正在删除消息…") : L10n.text("正在创建分叉会话…")))
            case .connectionLost:
                let notice = ReadFailureView(title: L10n.text("与客机的连接已断开"), detail: L10n.text("客机可能仍在执行。"),
                                             icon: "wifi.exclamationmark")
                notice.edgeInsets = NSEdgeInsets(top: 10, left: 0, bottom: 10, right: 0)
                display(notice)
            case .observation(let detail):
                let notice = ReadFailureView(title: L10n.text("会话内容可能过期"), detail: detail, icon: "exclamationmark.circle")
                notice.edgeInsets = NSEdgeInsets(top: 10, left: 0, bottom: 10, right: 0)
                display(notice)
            case .recovery(let id):
                if let recovery {
                    let banner = RuntimeRecoveryBanner(recovery: recovery, stopping: store.isStopping,
                        canStop: store.canCancel, stop: store.cancel, dismiss: { [weak store] in store?.dismissFailure(id) })
                    self.banner = banner
                    display(banner)
                }
            }
        } else if let recovery {
            banner?.update(recovery: recovery, stopping: store.isStopping, canStop: store.canCancel)
        }
        return recovery?.active == true
    }

    private func progress(_ text: String) -> NSView {
        let spinner = NSProgressIndicator()
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.startAnimation(nil)
        let label = NSTextField(labelWithString: text)
        label.textColor = .secondaryLabelColor
        label.setContentHuggingPriority(.defaultLow, for: .horizontal)
        let row = NSStackView(views: [spinner, label])
        row.alignment = .centerY
        row.spacing = 8
        row.edgeInsets = NSEdgeInsets(top: 8, left: 0, bottom: 8, right: 0)
        return row
    }
}
