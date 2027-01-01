import AppKit
import Combine

@MainActor final class MCPShareSheetController: SettingsFormController {
    private let sharing: MCPSessionSharing
    private let target: LocalSessionShareTarget
    private var read = true
    private var send = false
    private var stop = false
    private var submitted = false
    private var watch: AnyCancellable?
    private lazy var readSwitch = SettingsControls.toggle(L10n.text("读取近期消息和运行状态"), value: read) { [weak self] in
        self?.read = $0
        self?.update()
    }
    private lazy var sendSwitch = SettingsControls.toggle(L10n.text("发送消息"), value: send) { [weak self] in
        self?.send = $0
        self?.update()
    }
    private lazy var stopSwitch = SettingsControls.toggle(L10n.text("停止指定轮次"), value: stop) { [weak self] in
        self?.stop = $0
        self?.update()
    }
    private lazy var shareButton = SettingsControls.button(L10n.text("共享")) { [weak self] in self?.share() }
    private lazy var cancelButton = SettingsControls.button(L10n.text("取消")) { [weak self] in self?.dismiss?() }
    private let scope = SettingsControls.label("", secondary: true)
    private let replacement = SettingsControls.label("", secondary: true)
    private let failure = deviceError("")

    init(sharing: MCPSessionSharing, target: LocalSessionShareTarget, dismiss: @escaping () -> Void) {
        self.sharing = sharing
        self.target = target
        super.init()
        self.dismiss = dismiss
        preferredContentSize = NSSize(width: 490, height: 340)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        form.section(L10n.text("通过 MCP 共享"))
        form.add(SettingsControls.label(target.title))
        form.add(replacement)
        form.add(scope)
        for control in [readSwitch, sendSwitch, stopSwitch] { form.add(control) }
        form.add(failure)
        cancelButton.keyEquivalent = "\u{1b}"
        form.add(ToolUI.row(cancelButton, shareButton))
        watch = sharing.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.update() }
        failure.isHidden = true
        update()
    }

    private func update() {
        let busy = submitted || sharing.busy
        let enabled = sharing.enabled
        scope.stringValue = enabled
            ? L10n.text("获准访问此网关的 MCP 客户端可使用下方权限。")
            : L10n.text("请先在「设置 → 设备」开启 MCP 会话共享。")
        for control in [readSwitch, sendSwitch, stopSwitch] {
            control.isHidden = !enabled
            control.isEnabled = !busy
        }
        cancelButton.isEnabled = !busy
        shareButton.isEnabled = !busy && enabled && (read || send || stop)
        shareButton.toolTip = !enabled ? L10n.text("请先开启 MCP 会话共享") : !(read || send || stop) ? L10n.text("请选择要共享的权限") : nil
        if let active = sharing.activeTarget, active.id != target.id || active.runtimeID != target.runtimeID {
            replacement.stringValue = L10n.text("共享此会话将结束「{value}」的共享。", active.title)
            replacement.isHidden = false
        } else {
            replacement.isHidden = true
        }
    }

    private func share() {
        guard shareButton.isEnabled else { return }
        submitted = true
        failure.isHidden = true
        update()
        Task { [weak self] in
            guard let self else { return }
            defer { submitted = false; update() }
            do {
                try await sharing.share(target, read: read, send: send, stop: stop)
                dismiss?()
            } catch {
                failure.stringValue = L10n.diagnostic(error.localizedDescription)
                failure.isHidden = false
            }
        }
    }
}
