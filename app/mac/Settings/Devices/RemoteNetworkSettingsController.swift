import AppKit
import Combine
import VeluneBindings

@MainActor final class RemoteNetworkSettingsController: SettingsSheetController {
    private let model: RemoteNetworkSettingsModel
    private let endpoint: @Sendable () throws -> VeluneRemoteEndpoint
    private var watch: AnyCancellable?
    private var advanced = false
    private var showBuiltIn: Bool?
    private var applied: Presentation?

    private struct Presentation: Equatable {
        let saved: NetworkSettingsSummary?
        let phase: NetworkApplicationPhase?
        let appliedRevision: UInt64?
        let facilities: [FacilityStatus]
        let candidates: [RelayCandidateStatus]
        let failure: String?
        let busy: Bool
    }

    init(model: RemoteNetworkSettingsModel, endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint,
         dismiss: @escaping () -> Void) {
        self.model = model
        self.endpoint = endpoint
        super.init(header: L10n.text("连接设置"))
        self.dismiss = dismiss
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        watch = model.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.update() }
        update()
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        if model.network?.saved == nil { run { await $0.load($1) } }
    }

    private func update() {
        let state = model.network
        let next = Presentation(saved: state?.saved, phase: state?.phase,
                                appliedRevision: state?.appliedRevision, facilities: state?.facilities ?? [],
                                candidates: state?.relayCandidates ?? [], failure: model.failure, busy: model.busy)
        guard next != applied else { return }
        applied = next
        form.clear()
        ToolUI.availability(doneButton, blocked: next.busy ? L10n.text("正在应用") : nil)
        let status = SettingsControls.label(connectionStatus(next), secondary: true)
        status.setAccessibilityIdentifier("remote.relay.state")
        let summary: String
        if next.saved == nil {
            summary = L10n.text("中继、访问凭据与诊断")
        } else if next.saved?.pathPolicy == .relayOnly {
            summary = L10n.text("仅使用中继")
        } else {
            summary = next.candidates.contains(where: \.enabled)
                ? L10n.text("优先直连，需要时自动选择中继") : L10n.text("优先直连，目前未启用中继")
        }
        status.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
        form.add(ToolUI.row(DeviceRows.symbol("network"), DeviceRows.details(L10n.text("自动连接"), summary), NSView(), status))
        if let failure = next.failure {
            let label = deviceError(failure)
            label.setAccessibilityIdentifier("remote.relay.failure")
            form.add(label)
        }
        if next.phase == .failed {
            form.add(action(L10n.text("重试已保存的设置")) { [weak self] in self?.run { await $0.retry($1) } })
        }

        form.section(L10n.text("中继"))
        if next.saved == nil { form.note(next.failure == nil ? L10n.text("正在读取中继…") : L10n.text("读取连接设置后可以管理中继。")) }
        let builtIn = next.candidates.filter { $0.source == .builtIn }
        if !builtIn.isEmpty {
            let rows = SettingsFormView()
            for candidate in builtIn { showCandidate(candidate, in: rows) }
            let issues = builtIn.filter { $0.enabled && ($0.reachability == .unavailable || $0.reachability == .authenticationDenied) }
            let summary = issues.isEmpty ? L10n.text("已启用 {value} 台", builtIn.filter(\.enabled).count)
                                         : L10n.text("{value} 台连接异常", issues.count)
            let list = form.disclosure(L10n.text("内置中继"), content: rows,
                                       expanded: showBuiltIn ?? !issues.isEmpty, summary: summary)
            list.identify("remote.relay.built-in")
            list.onChange = { [weak self] in self?.showBuiltIn = $0 }
        }
        for candidate in next.candidates where candidate.source != .builtIn { showCandidate(candidate, in: form) }
        let add = DeviceRows.add(L10n.text("添加中继…")) { [weak self] in self?.edit(.relay) }
        ToolUI.availability(add, blocked: next.saved == nil ? L10n.text("正在读取连接设置") : next.busy ? L10n.text("正在应用") : nil)
        add.setAccessibilityIdentifier("remote.relay.server.add")
        form.add(add)
        if next.saved?.relay.builtIn == false {
            form.add(action(L10n.text("启用 Velune 内置中继")) { [weak self] in self?.run { await $0.setBuiltIn(true, endpoint: $1) } })
        }

        form.group()
        let disclosure = form.disclosure(L10n.text("诊断与高级设置"), content: advancedFields(next), expanded: advanced)
        disclosure.onChange = { [weak self] in self?.advanced = $0 }
    }

    private func showCandidate(_ candidate: RelayCandidateStatus, in group: SettingsFormView) {
        let label: NSView = candidate.credentialConfigured ? DeviceRows.details(candidate.url, L10n.text("令牌已保存"))
                                                           : SettingsControls.label(candidate.url)
        let status = SettingsControls.label(candidate.enabled ? relayReachability(candidate.reachability, unknown: L10n.text("已启用")) : L10n.text("未启用"), secondary: true)
        status.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
        let menu = credentialMenu(url: candidate.url, configured: candidate.credentialConfigured)
        if candidate.source == .added {
            menu.menu?.addItem(.separator())
            menu.menu?.addItem(ClosureMenuItem(L10n.text("移除中继…")) { [weak self] in self?.remove(candidate.url, relay: true) })
        }
        let icon = DeviceRows.symbol(candidate.source == .builtIn ? "shippingbox" : "server.rack")
        group.add(ToolUI.row(icon, label, NSView(), status, menu))
    }

    private func advancedFields(_ next: Presentation) -> SettingsFormView {
        let fields = SettingsFormView()
        let reload = action(L10n.text("重新读取连接状态")) { [weak self] in self?.run { await $0.load($1) } }
        fields.value(L10n.text("应用状态"), connectionStatus(next), actions: [reload])
        if let saved = next.saved {
            fields.value(L10n.text("配置修订"), String(saved.revision))
            if saved.relay.builtIn {
                let disabled = saved.pathPolicy == .relayOnly && saved.relay.urls.isEmpty
                let button = action(L10n.text("停用内置中继")) { [weak self] in
                    self?.run { await $0.setBuiltIn(false, endpoint: $1) }
                }
                button.isEnabled = button.isEnabled && !disabled
                button.toolTip = disabled ? L10n.text("当前连接策略要求至少启用一台中继") : L10n.text("保留用户添加的中继")
                fields.row(L10n.text("Velune 内置"), button)
            }
        }
        let add = action(L10n.text("添加访问资格…")) { [weak self] in self?.edit(.credential) }
        ToolUI.availability(add, blocked: next.saved == nil ? L10n.text("正在读取连接设置") : next.busy ? L10n.text("正在应用") : nil)
        fields.section(L10n.text("其他中继的访问资格"), trailing: add)
        let candidates = Set(next.candidates.map { RemoteNetworkSettingsModel.urlKey($0.url) })
        for credential in next.saved?.credentials ?? [] where credential.configured && !candidates.contains(RemoteNetworkSettingsModel.urlKey(credential.url)) {
            fields.add(ToolUI.row(DeviceRows.details(credential.url, L10n.text("令牌已保存")),
                                  NSView(), credentialMenu(url: credential.url, configured: true)))
        }
        fields.note(L10n.text("访问其他设备使用的受限中继时可能需要令牌。令牌仅保存在这台设备上。"))
        if !next.facilities.isEmpty {
            fields.section(L10n.text("原始诊断"))
            for facility in next.facilities {
                let kind = facility.kind == .homeRelay ? L10n.text("中继") : L10n.text("地址查找")
                fields.add(ToolUI.row(DeviceRows.details(facility.url, kind), NSView(),
                                      SettingsControls.label(relayReachability(facility.reachability), secondary: true)))
            }
        }
        return fields
    }

    private func credentialMenu(url: String, configured: Bool) -> NSPopUpButton {
        let menu = SettingsControls.actionMenu(L10n.text("{value} 的中继操作", url))
        menu.menu?.addItem(ClosureMenuItem(configured ? L10n.text("更换访问令牌…") : L10n.text("设置访问令牌…")) { [weak self] in
            self?.edit(.replace(url))
        })
        if configured {
            menu.menu?.addItem(ClosureMenuItem(L10n.text("移除访问令牌…")) { [weak self] in self?.remove(url, relay: false) })
        }
        menu.isEnabled = !model.busy
        return menu
    }

    private func remove(_ url: String, relay: Bool) {
        let detail = relay ? L10n.text("移除后立即应用。为访问其他设备保存的令牌可在高级设置中管理。")
            : L10n.text("需要认证的中继之后可能无法访问。")
        confirmDeviceAction(in: view.window, title: relay ? L10n.text("移除此中继？") : L10n.text("移除访问令牌？"),
                            detail: url + "\n\n" + detail,
                            action: relay ? L10n.text("移除中继") : L10n.text("移除令牌")) { [weak self] in
            if relay {
                self?.run { await $0.removeRelay(url, endpoint: $1) }
            } else {
                self?.run { await $0.removeCredential(for: url, endpoint: $1) }
            }
        }
    }

    private func edit(_ mode: RelayCredentialController.Mode) {
        guard !model.busy else { return }
        let existing = Set(model.network?.relayCandidates.map { RemoteNetworkSettingsModel.urlKey($0.url) } ?? [])
        SettingsControls.sheet(in: view.window, size: NSSize(width: 530, height: 250)) { [weak self] dismiss in
            RelayCredentialController(mode: mode, existing: existing, dismiss: dismiss) { url, token in
                self?.run { model, endpoint in
                    switch mode {
                    case .relay: await model.addRelay(url, token: token, endpoint: endpoint)
                    case .credential, .replace: await model.setCredential(for: url, token: token, endpoint: endpoint)
                    }
                }
            }
        }
    }

    private func action(_ title: String, perform: @escaping () -> Void) -> NSButton {
        let button = SettingsControls.button(title, action: perform)
        button.isEnabled = !model.busy
        return button
    }

    private func run(_ operation: @escaping (RemoteNetworkSettingsModel, @escaping @Sendable () throws -> VeluneRemoteEndpoint) async -> Void) {
        Task { [model, endpoint] in await operation(model, endpoint) }
    }

    private func connectionStatus(_ next: Presentation) -> String {
        guard let saved = next.saved, let phase = next.phase else { return L10n.text("正在读取") }
        switch phase {
        case .unapplied: return L10n.text("等待应用")
        case .applying: return L10n.text("正在应用")
        case .failed: return L10n.text("应用失败，设置仍已保存")
        case .applied: return next.appliedRevision == saved.revision ? L10n.text("设置已生效") : L10n.text("等待应用")
        }
    }

    private func relayReachability(_ value: FacilityReachability, unknown: String = L10n.text("尚未取得结果")) -> String {
        switch value {
        case .unknown: unknown
        case .connecting: L10n.text("正在连接")
        case .reachable: L10n.text("可达")
        case .unavailable: L10n.text("无法连接")
        case .authenticationDenied: L10n.text("认证被拒绝")
        }
    }
}
