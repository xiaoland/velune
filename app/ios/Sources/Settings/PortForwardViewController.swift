import Combine
import SafariServices
import UIKit

final class PortForwardViewController: DeviceSettingsListController {
    private let directory: DeviceDirectory
    private var peer: String?
    private var retryingPage: Bool
    private var direction: PortForwardDirection = .forward
    private var busy: String?
    private var failure: String?
    private let target = UITextField()
    private let listener = UITextField()

    nonisolated static func isLocalPage(_ url: URL) -> Bool {
        ["http", "https"].contains(url.scheme?.lowercased() ?? "")
            && ["localhost", "127.0.0.1", "::1", "[::1]"].contains(url.host?.lowercased() ?? "")
            && url.user == nil && url.password == nil
    }

    init(store: WindowStore, peer: String? = nil, page: URL? = nil, failure: String? = nil) {
        self.failure = failure
        directory = store.directory
        self.peer = peer
        retryingPage = page != nil
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("端口转发")
        target.text = page?.absoluteString
        if page != nil {
            navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak self] _ in
                self?.dismiss(animated: true)
            })
        }
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        for field in [target, listener] {
            field.autocorrectionType = .no
            field.autocapitalizationType = .none
            field.clearButtonMode = .whileEditing
            field.addAction(UIAction { [weak self] _ in self?.scheduleRefresh() }, for: .editingChanged)
        }
        listener.keyboardType = .numberPad
        directory.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
    }

    private var targets: [String] {
        let ids = Set(directory.trustedMembers.map(\.peerId))
        return (directory.state?.contacts ?? []).compactMap {
            guard ids.contains($0.peerId), !$0.paused, case .confirmed = $0.confirmation else { return nil }
            return $0.peerId
        }
    }
    private var selected: String? { peer.flatMap { targets.contains($0) ? $0 : nil } }
    private var forward: Bool { direction == .forward }
    private var input: String { (target.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines) }
    private var opensPage: Bool { forward && URL(string: input).map(Self.isLocalPage) == true }
    private func directionLabel(_ direction: PortForwardDirection) -> String {
        direction == .forward ? L10n.text("正向（访问对方的服务）") : L10n.text("反向（共享本机服务）")
    }

    override func sections() -> [(String, [Row])] {
        guard let state = directory.state else { return [("", [Row(id: "loading", title: L10n.text("正在连接设备服务…"))])] }
        let enabled = busy == nil
        var groups: [(String, [Row])] = []
        if !retryingPage, !state.portForwards.isEmpty {
            let rows = state.portForwards.reversed().map { rule -> Row in
                let name = directory.trustedName(rule.peerId)
                let here = L10n.text("本机")
                let title = L10n.text("{0} {1} → {2} {3}", rule.listeningHere ? here : name, rule.listenPort,
                                      rule.listeningHere ? name : here, rule.targetPort)
                let address = rule.listeningHere ? "127.0.0.1:\(rule.listenPort)" : L10n.text("在“{value}”上访问", name)
                let detail = rule.targetUnreachable ? L10n.text("未连上目标服务，请检查服务是否在运行。") : address
                return Row(id: rule.id, title: title, detail: detail, symbol: rule.listeningHere ? "safari" : nil,
                           enabled: enabled, busy: busy == rule.id, action: rule.listeningHere)
            }
            groups.append((L10n.text("正在转发"), rows))
        }
        var form: [Row] = []
        if targets.isEmpty {
            form.append(Row(id: "pair", title: L10n.text("请先配对并启用另一台设备。")))
        } else {
            form = [
                Row(id: "device", title: L10n.text("设备"), detail: selected.map(directory.trustedName) ?? L10n.text("选择设备"), enabled: enabled, choice: true),
                Row(id: "direction", title: L10n.text("方向"), detail: directionLabel(direction), enabled: enabled, choice: true),
                Row(id: "service", title: "", enabled: enabled),
                Row(id: "listen", title: "", enabled: enabled),
                Row(id: "start", title: opensPage ? L10n.text("转发并打开") : L10n.text("开始转发"),
                    enabled: enabled && selected != nil && !input.isEmpty, busy: busy == "start", action: true),
            ]
        }
        if let failure { form.append(Row(id: "error", title: failure)) }
        groups.append((L10n.text("新建转发"), form))
        guard !retryingPage else { return groups }
        groups.append((L10n.text("本机"), [
            Row(id: "allow", title: L10n.text("允许可信设备发起转发"),
                detail: state.controlIngress ? L10n.text("开启后，可信设备可访问本机的 TCP 服务，也可在本机监听端口。")
                    : L10n.text("请先在设备页允许其他设备控制本机。"),
                enabled: enabled && (state.controlIngress || state.portForwardIngress),
                toggle: state.portForwardIngress, busy: busy == "allow"),
            Row(id: "help", title: L10n.text("仅限本机回环地址。任一端都可停止，断开连接后转发结束。"), enabled: false),
        ]))
        return groups
    }

    override func refreshRows() {
        if peer == nil, targets.count == 1 { peer = targets.first }
        target.keyboardType = forward ? .URL : .numberPad
        target.placeholder = forward ? L10n.text("对方的服务端口或本地链接") : L10n.text("本机服务端口")
        target.accessibilityLabel = target.placeholder
        let listenLabel = forward ? L10n.text("本机监听端口") : L10n.text("对方的监听端口")
        listener.accessibilityLabel = listenLabel
        listener.placeholder = L10n.text("{value}（留空自动选择）", listenLabel)
        super.refreshRows()
    }
    override func field(for id: String) -> UITextField? {
        let field = id == "service" ? target : id == "listen" ? listener : nil
        field?.isEnabled = busy == nil
        return field
    }
    override func actions(_ id: String) -> [UIMenuElement] {
        if id == "device" {
            return targets.map { peer in
                UIAction(title: directory.trustedName(peer), state: peer == selected ? .on : .off) { [weak self] _ in
                    self?.peer = peer
                    self?.refreshRows()
                }
            }
        }
        if id == "direction" {
            return [PortForwardDirection.forward, .reverse].map { mode in
                UIAction(title: directionLabel(mode), state: direction == mode ? .on : .off) { [weak self] _ in
                    self?.direction = mode
                    self?.refreshRows()
                }
            }
        }
        return []
    }
    private func activeRule(_ id: String) -> PortForward? {
        directory.state?.portForwards.first(where: { $0.id == id })
    }

    override func configureField(_ id: String, cell: UICollectionViewListCell, accessories: inout [UICellAccessory]) {
        cell.accessibilityHint = nil
        guard let rule = activeRule(id) else { return }
        func button(_ symbol: String, _ label: String, perform: @escaping () -> Void) -> UICellAccessory {
            let button = UIButton(type: .system, primaryAction: UIAction { _ in perform() })
            button.setImage(UIImage(systemName: symbol), for: .normal)
            button.accessibilityLabel = label
            button.isEnabled = busy == nil
            button.isPointerInteractionEnabled = true
            return .customView(configuration: .init(customView: button, placement: .trailing()))
        }
        if rule.webUrl != nil {
            // Another window can reuse this port for a new document without changing the row.
            accessories.append(button("doc.on.doc", L10n.text("复制访问地址")) { [weak self] in
                guard let url = self?.activeRule(id)?.webUrl else { return }
                UIPasteboard.general.string = url
            })
            cell.accessibilityHint = L10n.text("打开网页")
        }
        accessories.append(button("stop.circle", L10n.text("停止转发端口 {value}", rule.listenPort)) { [weak self] in
            self?.run(id) { endpoint in try endpoint.stopPortForward(id: id); return nil }
        })
    }

    override func toggle(_ id: String, _ on: Bool) {
        guard id == "allow" else { return }
        run(id) { endpoint in try endpoint.setPortForwardIngress(enabled: on); return nil }
    }

    override func select(_ id: String) {
        if let link = activeRule(id)?.webUrl {
            open(link)
            return
        }
        guard id == "start", let selected else { return }
        view.endEditing(true)
        let service = input, listen = listener.text ?? "", mode = direction
        run(id, browse: opensPage) {
            try $0.startPortForward(peerId: selected, direction: mode, target: service, listenPort: listen)
        }
    }

    private func run(_ id: String, browse: Bool = false, operation: @escaping @Sendable (VeluneRemoteEndpoint) throws -> PortForward?) {
        guard busy == nil else { return }
        busy = id
        failure = nil
        refreshRows()
        Task { [weak self] in
            let result = await Task.detached {
                Result { try operation(RemoteService.shared.resources.endpoint()) }
            }.value
            guard let self else { return }
            await directory.refresh()
            busy = nil
            switch result {
            case .success(let rule):
                if let rule {
                    retryingPage = false
                    target.text = ""
                    listener.text = ""
                    if browse, let url = rule.webUrl { open(url) }
                }
            case .failure(let error):
                failure = mobileError(error)
            }
            refreshRows()
        }
    }

    private func open(_ link: String) {
        guard viewIfLoaded?.window != nil, presentedViewController == nil else { return }
        Self.open(link, from: self)
    }

    static func open(_ link: String, from presenter: UIViewController) {
        guard let url = URL(string: link) else { return }
        // Stay in the Velune scene so iOS doesn't suspend the endpoint behind Safari.
        presenter.present(SFSafariViewController(url: url), animated: true)
    }
}
