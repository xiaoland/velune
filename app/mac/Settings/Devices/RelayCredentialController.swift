import AppKit

@MainActor final class RelayCredentialController: SettingsSheetController {
    enum Mode {
        case relay, credential, replace(String)
    }

    private let mode: Mode
    private let existing: Set<String>
    private let save: (String, String) -> Void
    private var url = ""
    private var token = ""
    private let failure = deviceError("")
    private lazy var submit = SettingsControls.button(L10n.text("添加")) { [weak self] in self?.apply() }

    init(mode: Mode, existing: Set<String>, dismiss: @escaping () -> Void, save: @escaping (String, String) -> Void) {
        self.mode = mode
        self.existing = existing
        self.save = save
        super.init()
        self.dismiss = dismiss
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        switch mode {
        case .relay: form.section(L10n.text("添加中继"))
        case .credential: form.section(L10n.text("添加访问资格"))
        case .replace(let existingURL):
            form.section(L10n.text("更换访问令牌"))
            submit.title = L10n.text("保存")
            url = existingURL
        }
        if case .replace = mode {
            form.row(L10n.text("服务器地址"), SettingsControls.label(url))
        } else {
            let address = SettingsControls.field(L10n.text("服务器地址"), value: "", prompt: "https://relay.example.com") { [weak self] in
                self?.url = $0
                self?.update()
            }
            SettingsControls.inlineField(address)
            form.row(L10n.text("服务器地址"), address)
        }
        let tokenLabel: String
        if case .relay = mode { tokenLabel = L10n.text("访问令牌（可选）") }
        else { tokenLabel = L10n.text("访问令牌") }
        let credential = SettingsControls.field(tokenLabel, value: "", prompt: L10n.text("粘贴访问令牌"), secure: true) { [weak self] in
            self?.token = $0
            self?.update()
        }
        SettingsControls.inlineField(credential)
        form.row(tokenLabel, credential)
        switch mode {
        case .relay: form.note(L10n.text("添加后立即生效，按需连接。令牌仅保存在本机。"))
        case .credential: form.note(L10n.text("用于访问其他设备的受限中继。"))
        case .replace: form.note(L10n.text("保存后由新令牌替换已有令牌。"))
        }
        form.add(failure)
        let cancel = SettingsControls.button(L10n.text("取消")) { [weak self] in self?.dismiss?() }
        cancel.keyEquivalent = "\u{1b}"
        submit.keyEquivalent = "\r"
        actions(trailing: [cancel, submit])
        update(showFailure: false)
    }

    private var validation: String? {
        guard RemoteNetworkSettingsModel.validURL(url) else { return L10n.text("请输入 HTTP 或 HTTPS 服务器根地址。") }
        if case .relay = mode {
            if existing.contains(RemoteNetworkSettingsModel.urlKey(url)) { return L10n.text("这台中继已经在列表中。") }
            if token.isEmpty { return nil }
        }
        guard RemoteNetworkSettingsModel.validToken(token, for: url) else {
            return L10n.text("请输入访问令牌。令牌只可包含可见 ASCII 字符，非本机地址需使用 HTTPS。")
        }
        return nil
    }

    private func update(showFailure: Bool = true) {
        let message = validation
        failure.stringValue = message ?? ""
        failure.isHidden = !showFailure || message == nil || (url.isEmpty && token.isEmpty)
        submit.isEnabled = message == nil
        submit.toolTip = message
    }

    private func apply() {
        guard validation == nil else { return }
        save(url, token)
        dismiss?()
    }
}
