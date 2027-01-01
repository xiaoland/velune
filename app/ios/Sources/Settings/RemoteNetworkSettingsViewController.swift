import UIKit

final class RemoteNetworkSettingsViewController: DeviceSettingsListController {
    typealias Endpoint = @Sendable () throws -> VeluneRemoteEndpoint
    private let model: RemoteNetworkSettingsModel
    private let advanced: Bool
    private let endpoint: Endpoint
    private var running = Set<String>()
    private var completed: String?

    init(model: RemoteNetworkSettingsModel, advanced: Bool = false, endpoint: @escaping Endpoint) {
        self.model = model
        self.advanced = advanced
        self.endpoint = endpoint
        super.init(nibName: nil, bundle: nil)
        title = advanced ? L10n.text("高级设置") : L10n.text("连接")
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        model.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
        if model.network == nil, model.failure == nil { Task { await model.load(endpoint) } }
    }

    private func run(_ id: String, completion: Bool = false, operation: @escaping () async -> Void) {
        guard !model.busy, !running.contains(id) else { return }
        running.insert(id)
        completed = nil
        refreshRows()
        Task { [weak self] in
            guard let self else { return }
            await operation()
            running.remove(id)
            if completion, model.failure == nil {
                completed = id
                Task { [weak self] in
                    try? await Task.sleep(for: .milliseconds(1200))
                    if self?.completed == id { self?.completed = nil; self?.refreshRows() }
                }
            }
            refreshRows()
        }
    }

    private func markBusy(_ rows: [Row]) -> [Row] {
        rows.map { row in
            var row = row
            if running.contains(row.id) { row.busy = true; row.enabled = false }
            return row
        }
    }

    private func writeKey(relay: Bool, url: String?) -> String {
        guard let url else { return relay ? "addRelay" : "addCredential" }
        if model.network?.relayCandidates.contains(where: { $0.url == url }) == true { return "relay:" + url }
        return "credential:" + url
    }

    override func sections() -> [(String, [Row])] {
        let state = model.network
        let saved = state?.saved
        let ready = !model.busy && saved != nil
        let candidates = state?.relayCandidates ?? []
        let phase: String?
        switch state?.phase {
        case .applied: phase = state?.appliedRevision == saved?.revision ? L10n.text("已生效") : L10n.text("等待应用")
        case .failed: phase = L10n.text("应用失败，设置仍已保存")
        case .applying: phase = L10n.text("正在应用")
        case .unapplied: phase = L10n.text("等待应用")
        case nil: phase = model.failure == nil ? L10n.text("正在读取") : nil
        }
        var status = [Row(id: "status", title: advanced ? L10n.text("状态") : L10n.text("自动连接"), detail: phase)]
        if let error = model.failure { status.append(Row(id: "failure", title: error)) }
        if state?.phase == .failed { status.append(Row(id: "retry", title: L10n.text("重试已保存的设置"), enabled: !model.busy)) }
        if state == nil, model.failure != nil { status.append(Row(id: "load", title: L10n.text("重新读取"), enabled: !model.busy)) }
        status = markBusy(status)

        if !advanced {
            var relays = candidates.map { candidate in
                let origin = candidate.source == .builtIn ? L10n.text("Velune 内置") : L10n.text("用户添加")
                let reach = candidate.enabled ? reachability(candidate.reachability, unknown: L10n.text("已启用")) : L10n.text("未启用")
                return Row(id: "relay:" + candidate.url, title: candidate.url, detail: [origin, candidate.credentialConfigured ? L10n.text("令牌已保存") : nil, reach].compactMap { $0 }.joined(separator: L10n.text("，")), menu: true)
            }
            if let saved {
                relays.append(Row(id: "addRelay", title: L10n.text("添加中继"), symbol: "plus", enabled: ready, action: true))
                if !saved.relay.builtIn { relays.append(Row(id: "enable", title: L10n.text("启用 Velune 内置中继"), enabled: ready)) }
                relays.append(Row(id: "policy", title: candidates.contains(where: \.enabled) ? L10n.text("优先直连，需要时从这些中继中自动选择。") : L10n.text("优先直连，目前未启用中继。")))
            }
            return [(L10n.text("连接"), status), (L10n.text("中继"), markBusy(relays)), (L10n.text("高级"), [Row(id: "advanced", title: L10n.text("诊断与高级设置"), detail: L10n.text("访问资格、内置中继和原始连接状态"), disclosure: true)])]
        }
        if let saved {
            let required = saved.pathPolicy == .relayOnly && saved.relay.urls.isEmpty
            status.append(Row(id: "revision", title: L10n.text("配置修订"), detail: String(saved.revision)))
            status.append(Row(id: "builtIn", title: L10n.text("Velune 内置中继"), detail: required ? L10n.text("仅中继模式下需要至少一台中继。") : nil, enabled: ready && !required, toggle: saved.relay.builtIn))
        }
        let urls = Set(candidates.map { RemoteNetworkSettingsModel.urlKey($0.url) })
        var credentials = (saved?.credentials ?? []).filter { $0.configured && !urls.contains(RemoteNetworkSettingsModel.urlKey($0.url)) }.map {
            Row(id: "credential:" + $0.url, title: $0.url, detail: L10n.text("令牌已保存"), menu: true)
        }
        credentials.append(Row(id: "addCredential", title: L10n.text("添加访问资格"), detail: L10n.text("连接使用受限中继的设备时可能需要。令牌只保存在这台设备上，不随邀请发送。"), symbol: "plus", enabled: ready, action: true))
        var facilities = (state?.facilities ?? []).enumerated().map { index, facility in
            Row(id: "facility:\(index)", title: facility.kind == .homeRelay ? L10n.text("中继") : L10n.text("地址查找"), detail: facility.url + "\n" + reachability(facility.reachability, unknown: L10n.text("尚未取得结果")))
        }
        facilities.append(Row(id: "reload", title: completed == "reload" ? L10n.text("已重新读取") : L10n.text("重新读取"), enabled: !model.busy))
        return [(L10n.text("应用"), markBusy(status)), (L10n.text("其它中继的访问资格"), markBusy(credentials)), (L10n.text("连接诊断"), markBusy(facilities))]
    }

    private func reachability(_ value: FacilityReachability, unknown: String) -> String {
        switch value {
        case .unknown: return unknown
        case .connecting: return L10n.text("正在连接")
        case .reachable: return L10n.text("可达")
        case .unavailable: return L10n.text("无法连接")
        case .authenticationDenied: return L10n.text("认证被拒绝")
        }
    }

    override func select(_ id: String) {
        switch id {
        case "advanced":
            navigationController?.pushViewController(RemoteNetworkSettingsViewController(model: model, advanced: true, endpoint: endpoint), animated: true)
        case "load", "reload": run(id, completion: true) { await self.model.load(self.endpoint) }
        case "retry": run(id) { await self.model.retry(self.endpoint) }
        case "enable": run(id) { await self.model.setBuiltIn(true, endpoint: self.endpoint) }
        case "addRelay": edit(relay: true)
        case "addCredential": edit(relay: false)
        default: break
        }
    }

    override func toggle(_ id: String, _ on: Bool) {
        run(id) { await self.model.setBuiltIn(on, endpoint: self.endpoint) }
    }

    private func edit(relay: Bool, url: String? = nil) {
        let service: Endpoint = endpoint
        let editor = RelayEditorViewController(relay: relay, url: url, model: model) { [weak self] address, token in
            guard let self else { return }
            run(writeKey(relay: relay, url: url)) {
                if relay { await self.model.addRelay(address, token: token, endpoint: service) }
                else { await self.model.setCredential(for: address, token: token, endpoint: service) }
            }
        }
        present(UINavigationController(rootViewController: editor), animated: true)
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        let relay = model.network?.relayCandidates.first { "relay:" + $0.url == id }
        guard let url = relay?.url ?? model.network?.saved?.credentials.first(where: { "credential:" + $0.url == id })?.url else { return [] }
        let configured = relay?.credentialConfigured ?? true
        var items = [UIAction(title: configured ? L10n.text("更换访问令牌") : L10n.text("设置访问令牌")) { [weak self] _ in self?.edit(relay: false, url: url) }]
        if configured {
            items.append(UIAction(title: L10n.text("移除访问令牌"), attributes: .destructive) { [weak self] _ in
                self?.confirm(L10n.text("移除访问令牌？"), message: L10n.text("需要认证的中继之后可能无法访问。"), action: L10n.text("移除令牌")) {
                    guard let self else { return }
                    self.run(self.writeKey(relay: false, url: url)) { await self.model.removeCredential(for: url, endpoint: self.endpoint) }
                }
            })
        }
        if relay?.source == .added {
            items.append(UIAction(title: L10n.text("移除中继"), attributes: .destructive) { [weak self] _ in self?.removeRelay(url) })
        }
        if model.busy { items.forEach { $0.attributes.insert(.disabled) } }
        return items
    }

    private func removeRelay(_ url: String) {
        confirm(L10n.text("移除此中继？"), message: L10n.text("移除后立即应用。已保存的访问令牌会继续保留，可在高级设置中单独移除。"), action: L10n.text("移除中继")) {
            self.run("relay:" + url) { await self.model.removeRelay(url, endpoint: self.endpoint) }
        }
    }

    override func swipe(_ id: String) -> UISwipeActionsConfiguration? {
        guard !model.busy, let relay = model.network?.relayCandidates.first(where: { "relay:" + $0.url == id && $0.source == .added }) else { return nil }
        let swipe = UISwipeActionsConfiguration(actions: [UIContextualAction(style: .destructive, title: L10n.text("移除")) { [weak self] _, _, done in
            self?.removeRelay(relay.url)
            done(true)
        }])
        swipe.performsFirstActionWithFullSwipe = false
        return swipe
    }
}

private final class RelayEditorViewController: DeviceSettingsListController, UITextFieldDelegate {
    private let relay: Bool
    private let fixedURL: String?
    private let model: RemoteNetworkSettingsModel
    private let saveValue: (String, String) async -> Void
    private let address = UITextField()
    private let token = UITextField()
    private var url: String { fixedURL ?? address.text ?? "" }
    private var validation: String? {
        guard RemoteNetworkSettingsModel.validURL(url) else { return L10n.text("请输入 HTTP 或 HTTPS 服务器根地址。") }
        let key = RemoteNetworkSettingsModel.urlKey(url)
        if relay, model.network?.relayCandidates.contains(where: { RemoteNetworkSettingsModel.urlKey($0.url) == key }) == true { return L10n.text("这台中继已经在列表中。") }
        let value = token.text ?? ""
        if !(relay && value.isEmpty), !RemoteNetworkSettingsModel.validToken(value, for: url) { return L10n.text("请输入有效令牌。令牌不能包含空格，且非本机地址需使用 HTTPS。") }
        return nil
    }

    init(relay: Bool, url: String?, model: RemoteNetworkSettingsModel, save: @escaping (String, String) async -> Void) {
        self.relay = relay
        self.fixedURL = url
        self.model = model
        self.saveValue = save
        super.init(nibName: nil, bundle: nil)
        title = relay ? L10n.text("添加中继") : url == nil ? L10n.text("添加访问资格") : L10n.text("更换访问令牌")
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.leftBarButtonItem = UIBarButtonItem.cancel(UIAction { [weak self] _ in self?.dismiss(animated: true) })
        navigationItem.rightBarButtonItem = UIBarButtonItem(title: relay ? L10n.text("添加") : L10n.text("保存"), primaryAction: UIAction { [weak self] _ in self?.save() })
        address.placeholder = "https://relay.example.com"
        address.keyboardType = .URL
        address.textContentType = .URL
        address.returnKeyType = .next
        token.placeholder = relay ? L10n.text("访问令牌（可选）") : L10n.text("访问令牌")
        token.isSecureTextEntry = true
        token.returnKeyType = .done
        for field in [address, token] {
            field.autocapitalizationType = .none
            field.autocorrectionType = .no
            field.delegate = self
            field.addTarget(self, action: #selector(update), for: .editingChanged)
        }
        model.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        update()
    }
    @objc private func update() { refreshRows() }
    override func sections() -> [(String, [Row])] {
        navigationItem.rightBarButtonItem?.isEnabled = validation == nil && !model.busy
        let explanation = relay ? L10n.text("添加后立即应用。系统只在需要时使用它，令牌仅保存在这台设备上。") : fixedURL == nil ? L10n.text("这份资格用于访问其它设备使用的受限中继，不会把该服务器加入本机候选。") : L10n.text("已有令牌不会回显；保存后由新令牌替换。")
        var rows = [Row(id: "url", title: fixedURL ?? ""), Row(id: "token", title: ""), Row(id: "note", title: explanation)]
        if let validation { rows.append(Row(id: "validation", title: validation)) }
        return [(L10n.text("服务器与认证"), rows)]
    }
    override func field(for id: String) -> UITextField? {
        switch id {
        case "url" where fixedURL == nil: return address
        case "token": return token
        default: return nil
        }
    }
    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        if textField === address { token.becomeFirstResponder() }
        else { textField.resignFirstResponder() }
        return false
    }
    override var keyCommands: [UIKeyCommand]? {
        var commands = [UIKeyCommand(title: L10n.text("保存"), action: #selector(save), input: "s", modifierFlags: .command)]
        if fixedURL == nil {
            let next = UIKeyCommand(input: "\t", modifierFlags: [], action: #selector(nextField))
            let previous = UIKeyCommand(input: "\t", modifierFlags: .shift, action: #selector(previousField))
            next.wantsPriorityOverSystemBehavior = true
            previous.wantsPriorityOverSystemBehavior = true
            commands += [next, previous]
        }
        return commands
    }
    @objc private func nextField() { token.becomeFirstResponder() }
    @objc private func previousField() { address.becomeFirstResponder() }
    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        if action == #selector(nextField) { return address.isFirstResponder }
        if action == #selector(previousField) { return token.isFirstResponder }
        if action == #selector(save) { return validation == nil && !model.busy }
        return super.canPerformAction(action, withSender: sender)
    }
    @objc private func save() {
        guard validation == nil, !model.busy else { return }
        let address = url, secret = token.text ?? ""
        dismiss(animated: true)
        Task { await saveValue(address, secret) }
    }
}
