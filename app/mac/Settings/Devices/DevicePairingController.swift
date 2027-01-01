import AppKit
import Combine
import CoreImage.CIFilterBuiltins
import VeluneBindings

@MainActor final class DevicePairingController: SettingsSheetController {
    static func panelSize(for hub: DeviceHub) -> NSSize {
        NSSize(width: 580, height: hub.invitation == nil ? 212 : 320)
    }

    enum Intent {
        case createInvitation, pasteInvitation

        var title: String {
            switch self {
            case .createInvitation: L10n.text("创建配对邀请")
            case .pasteInvitation: L10n.text("粘贴设备邀请")
            }
        }
    }

    private let hub: DeviceHub
    private var intent: Intent?
    private var offer = ""
    private var connecting = false
    private var watch: AnyCancellable?
    private let body = SettingsFormView(grouped: true)
    private let failure = deviceError("")
    private var shownIntent: Intent?
    private var shownInvitation: String?
    private var shownIngress: Bool?
    private var connectButton: NSButton?
    private var invitationButton: NSButton?

    init(hub: DeviceHub, dismiss: @escaping () -> Void) {
        self.hub = hub
        super.init(grouped: false, header: L10n.text("添加设备"))
        self.dismiss = dismiss
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        form.add(body)
        form.add(failure)
        showStep()
        watch = hub.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.update() }
    }

    private func update() {
        let active: Intent? = hub.invitation == nil ? intent : .createInvitation
        if shownIntent != active || shownInvitation != hub.invitation?.encoded ||
            (active == .createInvitation && shownIngress != hub.state?.controlIngress) { showStep() }
        let ready = hub.state != nil
        let waiting = ready ? nil : L10n.text("正在启动远程控制服务。")
        if let invitationButton {
            invitationButton.title = hub.creatingInvitation ? L10n.text("正在生成…") : L10n.text("生成配对二维码")
            ToolUI.availability(invitationButton, blocked: hub.creatingInvitation ? L10n.text("正在生成配对二维码。") : waiting)
        }
        if let connectButton {
            let empty = offer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            let reason = connecting ? L10n.text("正在连接另一台设备。") : waiting ?? (empty ? L10n.text("请先粘贴另一台设备的邀请。") : nil)
            connectButton.title = connecting ? L10n.text("正在连接…") : L10n.text("连接")
            ToolUI.availability(connectButton, blocked: reason)
        }
        failure.stringValue = hub.failure ?? ""
        failure.isHidden = hub.failure == nil
    }

    private func showStep() {
        let invitation = hub.invitation
        shownIntent = invitation == nil ? intent : .createInvitation
        if (shownInvitation == nil) != (invitation == nil), let panel = view.window, let parent = panel.sheetParent {
            panel.setContentSize(SettingsControls.sheetSize(Self.panelSize(for: hub), in: parent))
        }
        shownInvitation = invitation?.encoded
        shownIngress = hub.state?.controlIngress
        body.clear()
        connectButton = nil
        invitationButton = nil
        let back = SettingsControls.button(L10n.text("返回")) { [weak self] in self?.goBack() }
        navigation(shownIntent?.title ?? L10n.text("添加设备"), back: shownIntent == nil ? nil : back)
        switch shownIntent {
        case nil:
            choice(L10n.text("创建配对邀请"), note: L10n.text("在另一台设备上扫描二维码"), intent: .createInvitation)
            choice(L10n.text("粘贴设备邀请"), note: L10n.text("使用另一台设备已生成的邀请链接"), intent: .pasteInvitation)
        case .createInvitation:
            if let invitation {
                showInvitation(invitation)
            } else {
                let button = SettingsControls.button(L10n.text("生成配对二维码")) { [weak self] in
                    self?.hub.createInvitation()
                    self?.update()
                }
                let description = hub.state?.controlIngress == false
                    ? L10n.text("生成二维码会开启本机远程控制。")
                    : L10n.text("在另一台设备上扫描二维码")
                body.add(ToolUI.row(DeviceRows.details(L10n.text("设备配对二维码"), description), NSView(), button))
                invitationButton = button
            }
            body.note(L10n.text("请核对两端的数字。可信设备可相互读取和修改遥测配置及认证信息。"))
        case .pasteInvitation:
            let relayHelp = L10n.text("中继需要认证时，先在“连接设置”中添加服务器。")
            let hint = SettingsControls.label(relayHelp, secondary: true)
            let field = SettingsControls.field(L10n.text("邀请"), value: offer, prompt: L10n.text("粘贴另一台设备的邀请")) { [weak self] in
                self?.offer = $0
                hint.stringValue = relayHelp
                self?.update()
            }
            let button = SettingsControls.button(L10n.text("连接")) { [weak self, weak field] in
                guard let self, !connecting else { return }
                connecting = true
                let submitted = offer
                update()
                hub.beginPairing(submitted) { [weak self, weak field] accepted in
                    guard let self else { return }
                    connecting = false
                    if accepted, offer == submitted, let field, field.isDescendant(of: body) {
                        offer = ""
                        field.stringValue = ""
                        hint.stringValue = L10n.text("已发起配对，可在设备列表中查看进度。")
                    }
                    update()
                }
            }
            button.keyEquivalent = "\r"
            connectButton = button
            body.row(L10n.text("邀请"), ToolUI.row(field, button))
            hint.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            body.add(hint)
            if NSApp.activationPolicy() != .prohibited { view.window?.makeFirstResponder(field) }
        }
        update()
    }

    private func choice(_ title: String, note: String, intent: Intent) {
        let button = DeviceLink(title, note: note, symbol: intent == .createInvitation ? "qrcode" : "link.badge.plus") { [weak self] in
            self?.select(intent)
        }
        body.add(ToolUI.row(button))
    }

    private func showInvitation(_ invitation: BindingRemoteInvitation) {
        let expiry = Date(timeIntervalSince1970: Double(invitation.expiresAtUnixSeconds))
        let instructions = SettingsFormView()
        instructions.add(SettingsControls.label(L10n.text("在另一台设备上扫码或粘贴邀请。")))
        instructions.note(L10n.text("到期时间 {value}", expiry.formatted(date: .omitted, time: .shortened)))
        instructions.add(ToolUI.row(
            SettingsControls.button(L10n.text("复制邀请")) { copyMCPSetupText(invitation.encoded) },
            SettingsControls.button(L10n.text("结束邀请")) { [weak self] in
                self?.intent = .createInvitation
                self?.hub.cancelInvitation()
            }, NSView()
        ))
        if let image = pairingQRCodeView(invitation.encoded, label: L10n.text("设备配对二维码"), size: 180) {
            image.widthAnchor.constraint(equalToConstant: 180).isActive = true
            body.add(ToolUI.row(image, instructions, spacing: 16))
        } else {
            body.add(instructions)
        }
    }

    private func select(_ intent: Intent) {
        self.intent = intent
        if isViewLoaded { showStep() }
    }

    private func goBack() {
        hub.cancelInvitation()
        intent = nil
        showStep()
    }

}

@MainActor func pairingQRCodeView(_ text: String, label: String, size: CGFloat) -> NSView? {
    let filter = CIFilter.qrCodeGenerator()
    filter.message = Data(text.utf8)
    filter.correctionLevel = "M"
    guard let output = filter.outputImage else { return nil }
    guard let bitmap = CIContext().createCGImage(output, from: output.extent) else { return nil }
    let image = NSImage(cgImage: bitmap, size: output.extent.size)
    let view = PairingQRImageView(image: image)
    view.imageScaling = .scaleProportionallyUpOrDown
    view.wantsLayer = true
    view.layer?.backgroundColor = NSColor.white.cgColor
    view.setAccessibilityLabel(label)
    let canvas = NSView()
    let card = NSView()
    card.translatesAutoresizingMaskIntoConstraints = false
    card.wantsLayer = true
    card.layer?.backgroundColor = NSColor.white.cgColor
    canvas.addSubview(card)
    ToolUI.pin(view, in: card, inset: 10)
    NSLayoutConstraint.activate([
        card.widthAnchor.constraint(equalToConstant: size),
        card.heightAnchor.constraint(equalToConstant: size),
        card.leadingAnchor.constraint(equalTo: canvas.leadingAnchor),
        card.topAnchor.constraint(equalTo: canvas.topAnchor),
        card.bottomAnchor.constraint(equalTo: canvas.bottomAnchor),
    ])
    return canvas
}

@MainActor private final class PairingQRImageView: NSImageView {
    override func draw(_ dirtyRect: NSRect) {
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current?.imageInterpolation = .none
        super.draw(dirtyRect)
        NSGraphicsContext.restoreGraphicsState()
    }
}
