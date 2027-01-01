import AppKit
import Combine
import VeluneBindings

@MainActor final class PortForwardController: SettingsSheetController {
    private let hub: DeviceHub
    private var peerID: String?
    private var targets: [(id: String, name: String)] = []
    private var busy = false
    private var failure: String?
    private var watch: AnyCancellable?
    private let active = SettingsFormView(grouped: true)
    private let localControls = SettingsFormView(grouped: true)
    private let status = SettingsControls.label("", secondary: true)
    private let help = SettingsControls.label("", secondary: true)
    private var current: [PortForward] = []
    private var labels: [String: String] = [:]
    private var ready = false
    private var accepting = false
    private var pendingPage: String

    private lazy var receive = SettingsSwitch(L10n.text("允许可信设备发起转发"), value: false) { [weak self] enabled in
        self?.perform { endpoint in
            try endpoint.setPortForwardIngress(enabled: enabled)
            return nil
        }
    }
    private lazy var device = ToolPicker([], selected: -1) { [weak self] index in
        guard let self else { return }
        peerID = index == 0 ? nil : targets[index - 1].id
        updateControls()
    }
    private lazy var direction = SettingsControls.popup(L10n.text("方向"), options: [
        L10n.text("正向（访问对方的服务）"), L10n.text("反向（共享本机服务）"),
    ], selected: 0) { [weak self] _ in self?.updateControls() }
    private lazy var service = SettingsControls.field(L10n.text("目标服务"), value: pendingPage) { [weak self] _ in
        self?.updateControls()
    }
    private lazy var listener = SettingsControls.field(L10n.text("监听端口"), value: "", prompt: L10n.text("留空自动选择")) { _ in }
    private lazy var start = primaryButton(L10n.text("开始转发")) { [weak self] in self?.startRule() }

    static func present(from presenter: NSViewController, hub: DeviceHub, peerID: String? = nil, page: String = "", failure: String? = nil) {
        let content = PortForwardController(hub: hub, peerID: peerID, page: page, failure: failure)
        SettingsControls.sheet(presenter, content, title: L10n.text("端口转发"))
    }

    nonisolated static func isLocalPage(_ url: URL) -> Bool {
        ["http", "https"].contains(url.scheme?.lowercased() ?? "")
            && ["localhost", "127.0.0.1", "::1", "[::1]"].contains(url.host?.lowercased() ?? "")
            && url.user == nil && url.password == nil
    }

    init(hub: DeviceHub, peerID: String? = nil, page: String = "", failure: String? = nil) {
        self.failure = failure
        self.hub = hub
        self.peerID = peerID
        pendingPage = page
        super.init(header: L10n.text("端口转发"))
        preferredContentSize = NSSize(width: 616, height: 550)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        super.loadView()
        device.setAccessibilityIdentifier("ports.device")
        device.setAccessibilityLabel(L10n.text("设备"))
        device.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        service.setAccessibilityIdentifier("ports.service")
        listener.setAccessibilityIdentifier("ports.listen")
        direction.setAccessibilityIdentifier("ports.direction")
        start.setAccessibilityIdentifier("ports.start")
        receive.setAccessibilityIdentifier("ports.allow")
        active.isHidden = true
        form.addSection(active)
        form.section(L10n.text("新建转发"))
        form.row(L10n.text("设备"), device)
        form.row(L10n.text("方向"), direction)
        form.row(L10n.text("目标服务"), service)
        form.row(L10n.text("监听端口"), listener)
        status.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        form.add(ToolUI.row(status, start))
        form.addSection(localControls)
        localControls.section(L10n.text("本机"))
        localControls.add(ToolUI.row(SettingsControls.label(L10n.text("允许可信设备发起转发")), NSView(), receive))
        localControls.add(help)
        form.note(L10n.text("仅限本机回环地址。任一端都可停止，断开连接后转发结束。"))
        watch = hub.$state.sink { [weak self] in self?.update($0) }
    }

    private func update(_ state: RemoteServiceSnapshot?) {
        ready = state != nil
        accepting = state?.controlIngress == true
        receive.state = state?.portForwardIngress == true ? .on : .off
        help.stringValue = accepting ? L10n.text("开启后，可信设备可访问本机的 TCP 服务，也可在本机监听端口。")
            : L10n.text("请先在设备页允许其他设备控制本机。")
        let names = state.map(DeviceSettingsProjection.trustedTargets) ?? []
        let confirmed = Set((state?.contacts ?? []).compactMap { contact -> String? in
            if case .confirmed = contact.confirmation { return contact.peerId }
            return nil
        })
        targets = names.filter { confirmed.contains($0.id) }
        if peerID == nil, targets.count == 1 { peerID = targets[0].id }
        let selected = targets.firstIndex { $0.id == peerID }.map { $0 + 1 } ?? 0
        device.replace([L10n.text("选择设备")] + targets.map(\.name), selected: selected)
        let next = state?.portForwards ?? []
        let nextLabels = Dictionary(uniqueKeysWithValues: names.map { ($0.id, $0.name) })
        if current != next || labels != nextLabels {
            current = next
            labels = nextLabels
            rebuildRows()
        }
        updateControls()
    }

    private func rebuildRows() {
        active.clear()
        active.isHidden = current.isEmpty || !pendingPage.isEmpty
        guard !active.isHidden else { return }
        active.section(L10n.text("正在转发"))
        for rule in current.reversed() {
            let name = labels[rule.peerId] ?? String(rule.peerId.prefix(8))
            let here = L10n.text("本机")
            let title = L10n.text("{0} {1} → {2} {3}", rule.listeningHere ? here : name, rule.listenPort,
                                  rule.listeningHere ? name : here, rule.targetPort)
            let destination = rule.listeningHere ? "127.0.0.1:\(rule.listenPort)" : L10n.text("在“{value}”上访问", name)
            let detail = rule.targetUnreachable ? L10n.text("未连上目标服务，请检查服务是否在运行。") : destination
            let row = ToolUI.row(DeviceRows.details(title, detail), NSView())
            if let url = rule.webUrl {
                let copy = MessageCopyButton(label: L10n.text("复制访问地址"))
                copy.text = url
                row.addArrangedSubview(copy)
                let open = SettingsControls.button(L10n.text("打开网页")) { [weak self] in self?.open(url) }
                row.addArrangedSubview(open)
            }
            let stop = SettingsControls.button(L10n.text("停止")) { [weak self] in
                self?.perform { endpoint in
                    try endpoint.stopPortForward(id: rule.id)
                    return nil
                }
            }
            stop.setAccessibilityLabel(L10n.text("停止转发端口 {value}", rule.listenPort))
            stop.isEnabled = !busy
            row.addArrangedSubview(stop)
            active.add(row)
        }
    }

    private var forward: Bool { direction.indexOfSelectedItem == 0 }
    private var input: String { service.stringValue.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var opensPage: Bool { forward && URL(string: input).map(Self.isLocalPage) == true }

    private func updateControls() {
        let available = ready && !busy && !targets.isEmpty
        receive.isEnabled = ready && !busy && (accepting || receive.state == .on)
        device.isEnabled = available
        direction.isEnabled = available
        service.isEnabled = available
        localControls.isHidden = !pendingPage.isEmpty
        listener.isEnabled = available
        service.placeholderString = forward ? L10n.text("对方的服务端口或本地链接") : L10n.text("本机服务端口")
        let listenLabel = forward ? L10n.text("本机监听端口") : L10n.text("对方的监听端口")
        listener.placeholderString = L10n.text("{value}（留空自动选择）", listenLabel)
        listener.setAccessibilityLabel(listenLabel)
        start.title = opensPage ? L10n.text("转发并打开") : L10n.text("开始转发")
        start.isEnabled = available && device.indexOfSelectedItem > 0 && !input.isEmpty
        status.stringValue = busy ? L10n.text("正在处理…")
            : failure ?? (ready && targets.isEmpty ? L10n.text("请先配对并启用另一台设备。") : "")
        status.toolTip = failure
    }

    private func startRule() {
        guard start.isEnabled, let peerID else { return }
        let mode: PortForwardDirection = forward ? .forward : .reverse
        let target = input
        let port = listener.stringValue
        perform(openPage: opensPage) { endpoint in
            try endpoint.startPortForward(peerId: peerID, direction: mode, target: target, listenPort: port)
        }
    }

    private func perform(openPage: Bool = false, work: @escaping @Sendable (VeluneRemoteEndpoint) throws -> PortForward?) {
        guard !busy else { return }
        busy = true
        failure = nil
        updateControls()
        rebuildRows()
        Task { [weak self, hub] in
            let result = await Task.detached { Result { try work(hub.remoteEndpoint()) } }.value
            guard let self else { return }
            busy = false
            switch result {
            case .failure(let error):
                failure = ClientTelemetry.message(error)
            case .success(let rule):
                if let rule {
                    pendingPage = ""
                    service.stringValue = ""
                    listener.stringValue = ""
                    if openPage, let url = rule.webUrl, view.window != nil { open(url) }
                }
            }
            update(hub.state)
            rebuildRows()
        }
    }

    static func browse(_ raw: String?) -> Bool {
        guard let raw, let url = URL(string: raw) else { return false }
        return NSWorkspace.shared.open(url)
    }

    private func open(_ raw: String) {
        guard Self.browse(raw) else {
            failure = L10n.text("无法打开浏览器，请复制地址后打开。")
            updateControls()
            return
        }
    }
}
