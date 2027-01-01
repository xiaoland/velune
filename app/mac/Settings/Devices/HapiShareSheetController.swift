import AppKit
import Combine

@MainActor final class HapiShareSheetController: SettingsFormController {
    private let sharing: HapiSharing
    private let target: LocalSessionShareTarget?
    private var useRelay = true
    private var address = ""
    private var pairingID: String?
    private var watch: AnyCancellable?
    private let startForm = SettingsFormView()
    private let pairingForm = SettingsFormView()
    private let originHelp = SettingsControls.label("", secondary: true)
    private let progress = SettingsControls.label("", secondary: true)
    private let failure = deviceError("")
    private lazy var startButton = SettingsControls.button(L10n.text("开启共享")) { [weak self] in self?.start() }
    private lazy var stopButton = SettingsControls.button(L10n.text("结束共享")) { [weak self] in self?.sharing.stop() }
    private lazy var closeButton = SettingsControls.button(L10n.text("关闭")) { [weak self] in self?.close() }
    private lazy var originPicker = SettingsControls.popup(L10n.text("连接方式"), options: [L10n.text("HAPI 公共中继"), L10n.text("已有 HTTPS 地址")], selected: 0) { [weak self] in
        self?.useRelay = $0 == 0
        self?.update()
    }
    private lazy var originField = SettingsControls.field(L10n.text("HTTPS 地址"), value: address, prompt: "https://hub.example.com") { [weak self] in
        self?.address = $0
        self?.update()
    }
    private lazy var originRow = SettingFieldRow(title: L10n.text("HTTPS 地址"), control: originField)

    init(sharing: HapiSharing, target: LocalSessionShareTarget?, dismiss: @escaping () -> Void) {
        self.sharing = sharing
        self.target = target
        super.init()
        self.dismiss = dismiss
        preferredContentSize = NSSize(width: 540, height: 500)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        form.section(L10n.text("分享到 HAPI"))
        if let target {
            startForm.add(SettingsControls.label(target.title))
            startForm.note(L10n.text("有配对码的 HAPI 客户端可读此会话、发消息、停止当前轮次和处理支持的审批。"))
            startForm.row(L10n.text("连接方式"), originPicker)
            startForm.add(originRow)
            startForm.add(originHelp)
        } else {
            startForm.note(L10n.text("当前没有正在共享的 HAPI 会话。"))
        }
        form.add(startForm)
        form.add(pairingForm)
        form.add(failure)
        form.add(progress)
        closeButton.keyEquivalent = "\u{1b}"
        startButton.keyEquivalent = "\r"
        form.add(ToolUI.row(closeButton, stopButton, startButton))
        watch = sharing.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.update() }
        update()
    }

    private var existingOrigin: URL? {
        guard var components = URLComponents(string: address.trimmingCharacters(in: .whitespacesAndNewlines)),
              components.scheme?.lowercased() == "https", let host = components.host, !host.isEmpty,
              components.user == nil, components.password == nil, components.query == nil, components.fragment == nil,
              components.path.isEmpty || components.path == "/",
              components.port.map({ (1...65535).contains($0) }) ?? true else { return nil }
        components.scheme = "https"
        components.path = ""
        return components.url
    }

    private func update() {
        let pairing = sharing.pairing
        if pairingID != pairing?.grant.id {
            pairingID = pairing?.grant.id
            pairingForm.clear()
            if let pairing { showPairing(pairing) }
        }
        startForm.isHidden = pairing != nil
        pairingForm.isHidden = pairing == nil
        originRow.isHidden = useRelay
        originPicker.isEnabled = !sharing.busy
        originField.isEnabled = !sharing.busy
        originHelp.stringValue = useRelay
            ? L10n.text("建立可从公网访问的 HTTPS 地址。配对码用于授权，TLS 在这台 Mac 上终止。")
            : L10n.text("将整个 HTTPS 地址转发到 127.0.0.1:{value}，并允许 SSE 实时传输。", HapiSharing.port)
        failure.stringValue = sharing.errorMessage ?? ""
        failure.isHidden = sharing.errorMessage == nil
        progress.stringValue = pairing == nil ? L10n.text("正在建立连接…") : L10n.text("正在结束共享…")
        progress.isHidden = !sharing.busy
        closeButton.title = sharing.busy && pairing == nil ? L10n.text("取消") : L10n.text("关闭")
        stopButton.isHidden = pairing == nil
        stopButton.isEnabled = !sharing.busy
        startButton.isHidden = pairing != nil || target == nil
        startButton.isEnabled = !startButton.isHidden && !sharing.busy && (useRelay || existingOrigin != nil)
        startButton.toolTip = !useRelay && existingOrigin == nil ? L10n.text("请输入有效的 HTTPS 根地址") : nil
    }

    private func showPairing(_ pairing: HapiPairing) {
        pairingForm.add(SettingsControls.label(pairing.target.title))
        pairingForm.note(L10n.text("用 HAPI 扫码，或输入地址和令牌。"))
        if let image = pairingQRCodeView(pairing.link, label: L10n.text("HAPI 配对二维码"), size: 184) { pairingForm.add(image) }
        let address = SettingsControls.label(pairing.origin.absoluteString)
        address.isSelectable = true
        pairingForm.add(address)
        pairingForm.add(ToolUI.row(
            SettingsControls.button(L10n.text("复制地址")) { copyMCPSetupText(pairing.origin.absoluteString) },
            SettingsControls.button(L10n.text("复制令牌")) { copyMCPSetupText(pairing.grant.accessToken) }
        ))
        pairingForm.note(L10n.text("关闭窗口后共享继续。可在「设置 → 设备」结束共享。"))
    }

    private func start() {
        guard let target, startButton.isEnabled else { return }
        sharing.start(target, existingOrigin: useRelay ? nil : existingOrigin)
        update()
    }

    private func close() {
        if sharing.busy && sharing.pairing == nil { sharing.cancelStart() }
        dismiss?()
    }
}
