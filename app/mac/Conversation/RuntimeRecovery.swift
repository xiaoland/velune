import AppKit
import VeluneBindings

typealias RuntimeRecovery = FailureNotice

extension ConversationStore {
    var runtimeRecovery: FailureNotice? { followUp.failureNotice }

    func dismissFailure(_ id: String) {
        guard let current = snapshot, current.followUp.failureNotice?.id == id else { return }
        #if VELUNE_DEV_CHECKS
        if isPreview {
            snapshot?.followUp.failureNotice = nil
            objectWillChange.send()
            return
        }
        #endif
        guard let transport, pendingOperations[.dismissFailure] == nil else { return }
        enqueue(.dismissFailure, {
            try transport.withApplication("dismissConversationFailure", .writes, .conversationWrite) {
                try $0.dismissConversationFailure(runtimeId: current.contextRuntimeID,
                    conversationId: current.conversation.id, failureId: id)
            }
        }, apply: { [weak self] _ in self?.requestProjectionResync() })
    }
}

@MainActor final class RuntimeRecoveryBanner: NSStackView {
    private var recovery: RuntimeRecovery
    private var stopping: Bool
    private var diagnosticDetail: String { recovery.detail.map(L10n.diagnostic) ?? recovery.failure.title }
    private let symbol = NSImageView()
    private let spinner = NSProgressIndicator()
    private let headline = NSTextField(wrappingLabelWithString: "")
    private let detail = NSTextField(wrappingLabelWithString: "")
    private let statusLabel = NSTextField(wrappingLabelWithString: "")
    private let detailsPopover = NSPopover()
    private var timer: Timer?
    private let stopButton: ConversationActionButton

    init(recovery: RuntimeRecovery, stopping: Bool, canStop: Bool, stop: @escaping () -> Void, dismiss: @escaping () -> Void) {
        self.recovery = recovery
        self.stopping = stopping
        stopButton = ConversationActionButton(L10n.text("停止重试"), perform: stop)
        super.init(frame: .zero)
        orientation = .horizontal
        alignment = .top
        distribution = .fill
        edgeInsets = NSEdgeInsets(top: 10, left: 0, bottom: 10, right: 0)
        spacing = 10
        setAccessibilityRole(.group)
        setAccessibilityLabel(L10n.text("请求恢复状态"))
        setAccessibilityIdentifier("runtime-recovery")

        symbol.contentTintColor = .secondaryLabelColor
        symbol.setAccessibilityElement(false)
        spinner.style = .spinning
        spinner.controlSize = .small
        for icon in [symbol, spinner] as [NSView] {
            icon.widthAnchor.constraint(equalToConstant: 16).isActive = true
            icon.heightAnchor.constraint(equalToConstant: 16).isActive = true
        }
        let appearance = AppearancePreferences.shared.values
        headline.font = appearance.uiFont(size: 12, weight: .medium)
        detail.font = appearance.uiFont(size: 12)
        detail.maximumNumberOfLines = 3
        detail.cell?.truncatesLastVisibleLine = true
        detail.isSelectable = true
        statusLabel.font = appearance.uiFont(size: 11)
        statusLabel.textColor = .secondaryLabelColor

        let details = NSButton(title: L10n.text("错误详情…"), target: self, action: #selector(showDetails(_:)))
        details.bezelStyle = .inline
        details.controlSize = .small
        details.setContentHuggingPriority(.required, for: .horizontal)
        let text = NSStackView(views: [headline, detail, statusLabel, details])
        text.orientation = .vertical
        text.alignment = .leading
        text.spacing = 3
        text.setHuggingPriority(.defaultLow, for: .horizontal)
        for label in [headline, detail, statusLabel] {
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            label.widthAnchor.constraint(equalTo: text.widthAnchor).isActive = true
        }

        let dismissButton = WorkspaceActionButton(symbol: "xmark", label: L10n.text("忽略此提示"))
        dismissButton.toolTip = L10n.text("隐藏此提示，代理继续执行；错误记录仍保留在工作过程中")
        dismissButton.perform = dismiss
        stopButton.controlSize = .small
        stopButton.setContentHuggingPriority(.required, for: .horizontal)
        stopButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        for child in [symbol, spinner, text, stopButton, dismissButton] as [NSView] {
            addArrangedSubview(child)
        }
        // AppKit top-aligns the nested stack but can fit the row flush to its last button.
        text.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -edgeInsets.bottom).isActive = true
        update(recovery: recovery, stopping: stopping, canStop: canStop)
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func update(recovery: RuntimeRecovery, stopping: Bool, canStop: Bool) {
        if self.recovery.detail != recovery.detail { detailsPopover.close() }
        self.recovery = recovery
        self.stopping = stopping
        headline.stringValue = recovery.active ? L10n.text("正在恢复请求") : recovery.failure.title
        detail.stringValue = diagnosticDetail
        detail.toolTip = diagnosticDetail
        symbol.image = NSImage(systemSymbolName: "exclamationmark.circle", accessibilityDescription: nil)
        symbol.isHidden = recovery.active
        spinner.isHidden = !recovery.active
        if recovery.active { spinner.startAnimation(nil) } else { spinner.stopAnimation(nil) }
        stopButton.title = stopping ? L10n.text("正在停止…") : L10n.text("停止重试")
        stopButton.isEnabled = canStop && !stopping
        stopButton.isHidden = !recovery.active
        updateStatus()
        updateTimer()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil { detailsPopover.close() }
        updateTimer()
    }

    private func updateStatus() {
        let text = status(at: .now)
        if statusLabel.stringValue != text { statusLabel.stringValue = text }
    }

    private func updateTimer() {
        if window != nil, case .waiting = recovery.retry, !stopping {
            guard timer == nil else { return }
            timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] timer in
                MainActor.assumeIsolated {
                    if let self { self.updateStatus() } else { timer.invalidate() }
                }
            }
        } else {
            timer?.invalidate()
            timer = nil
        }
    }

    @objc private func showDetails(_ sender: NSButton) {
        guard let window, window.isVisible else { return }
        detailsPopover.showFailure(diagnosticDetail, from: sender)
    }

    private func status(at date: Date) -> String {
        if stopping { return L10n.text("正在停止自动重试…") }
        switch recovery.retry {
        case .waiting(let attempt, let maximum, let at):
            let seconds = max(Int(ceil(Double(at) / 1000 - date.timeIntervalSince1970)), 0)
            return seconds > 0 ? L10n.text("将在 {0} 秒后自动重试（第 {1}/{2} 次）", seconds, attempt, maximum) : L10n.text("正在开始自动重试（第 {0}/{1} 次）", attempt, maximum)
        case .attempted(let attempt, let maximum): return L10n.text("正在自动重试（第 {0}/{1} 次）", attempt, maximum)
        case .native: return L10n.text("代理正在自动重试")
        case .exhausted(let attempts): return L10n.text("自动重试已用尽，共 {value} 次", attempts)
        case .cancelled: return L10n.text("自动重试已停止")
        case .recovered: return L10n.text("重试成功，已恢复")
        case nil: return L10n.text("当前没有待进行的自动重试")
        }
    }
}
