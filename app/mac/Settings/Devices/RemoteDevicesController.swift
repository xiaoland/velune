import AppKit
import Combine

@MainActor final class RemoteDevicesController: SettingsFormController {
    private struct Snapshot: Equatable {
        let localName: String
        let ingress: Bool
        let ready: Bool
        let trustedCount: Int
        let devices: [DeviceSettingsItem]
        let connection: String
        let forwardCount: Int
        let outboxCount: Int
        let sharing: String
        let failure: String?
    }

    private let hub: DeviceHub
    private let installation = IPadInstallationModel()
    private var watches: Set<AnyCancellable> = []
    private var applied: Snapshot?
    private var setupFailure: String?
    init(hub: DeviceHub) {
        self.hub = hub
        super.init(grouped: true)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        let models = [
            hub.objectWillChange, hub.networkSettings.objectWillChange,
            hub.mcpSessionSharing.objectWillChange, hub.hapiSharing.objectWillChange,
        ]
        Publishers.MergeMany(models).receive(on: RunLoop.main).sink { [weak self] _ in
            self?.refresh()
        }.store(in: &watches)
        refresh()
    }

    private func refresh() {
        let next = snapshot()
        guard applied != next else { return }
        applied = next
        form.clear()
        form.section(L10n.text("设备"))
        let permission = L10n.text("允许其他设备控制这台 Mac")
        // A failed write can publish the same status twice. Reconcile the switch in either case.
        let ingress = SettingsSwitch(permission, value: next.ingress) { [weak self] enabled in
            self?.applied = nil
            self?.hub.setIngress(enabled)
        }
        ToolUI.availability(ingress, blocked: next.ready ? nil : L10n.text("正在启动远程控制服务"), help: permission)
        let gutter = NSView()
        gutter.widthAnchor.constraint(equalToConstant: SettingsControls.menuWidth).isActive = true
        let local = DeviceRows.details(L10n.text("{value}（本机）", next.localName), localStatus(next))
        local.setAccessibilityIdentifier("devices.local")
        form.add(ToolUI.row(local, NSView(), ingress, gutter))

        for device in next.devices { addDevice(device) }
        let add = DeviceRows.add(L10n.text("添加设备…")) { [weak self] in self?.showPairing() }
        ToolUI.availability(add, blocked: next.ready ? nil : L10n.text("正在启动远程控制服务"))
        add.setAccessibilityIdentifier("devices.add")
        let install = SettingsControls.button(L10n.text("安装到 iPad…")) { [weak self] in self?.showInstallation() }
        form.add(ToolUI.row(add, NSView(), install))
        if let failure = next.failure { form.add(deviceError(failure)) }

        form.section(L10n.text("连接与共享"))
        let connection = DeviceLink(L10n.text("连接设置"), note: next.connection, symbol: "network") { [weak self] in self?.showConnection() }
        ToolUI.availability(connection, blocked: next.ready ? nil : L10n.text("正在启动远程控制服务"))
        connection.alphaValue = next.ready ? 1 : 0.5
        connection.setAccessibilityIdentifier("devices.connection")
        form.add(connection)
        let actions = DeviceLink(L10n.text("待执行操作"),
                                 note: next.outboxCount == 0 ? L10n.text("没有待执行的操作") : L10n.text("待执行操作（{value}）", next.outboxCount),
                                 symbol: "tray.full") { [weak self] in
            guard let self else { return }
            SettingsControls.sheet(self, OutboxController(hub: self.hub), title: L10n.text("待执行操作"))
        }
        actions.setAccessibilityIdentifier("devices.outbox")
        form.add(actions)
        let ports = DeviceLink(L10n.text("端口转发"),
                               note: next.forwardCount == 0 ? L10n.text("在两台设备间访问本地服务") : L10n.text("正在转发 {value} 个端口", next.forwardCount),
                               symbol: "arrow.left.arrow.right") { [weak self] in self?.showPorts() }
        ToolUI.availability(ports, blocked: next.ready ? nil : L10n.text("正在启动远程控制服务"))
        ports.setAccessibilityIdentifier("devices.ports")
        form.add(ports)
        let sharing = DeviceLink(L10n.text("会话共享"), note: next.sharing, symbol: "rectangle.stack") { [weak self] in self?.showSharing() }
        sharing.setAccessibilityIdentifier("devices.sharing")
        form.add(sharing)
        let telemetry = DeviceLink(L10n.text("设备遥测"), note: L10n.text("可信设备可相互查看和修改遥测配置及凭据"), symbol: "waveform.path.ecg") { [weak self] in
            self?.showTelemetry()
        }
        telemetry.toolTip = L10n.text("可信设备可相互读取和修改遥测配置及认证信息")
        telemetry.setAccessibilityHelp(telemetry.toolTip)
        telemetry.setAccessibilityIdentifier("devices.telemetry")
        form.add(telemetry)
    }

    private func localStatus(_ snapshot: Snapshot) -> String {
        if !snapshot.ready { return L10n.text("正在启动远程控制服务") }
        if !snapshot.ingress { return L10n.text("不允许其他设备控制本机") }
        if snapshot.trustedCount == 0 { return L10n.text("允许控制，尚无可信设备") }
        return L10n.text("允许控制，已有 {value} 台可信设备", snapshot.trustedCount)
    }

    private func addDevice(_ device: DeviceSettingsItem) {
        let name = device.displayName
        let row: NSStackView
        if device.canOpen {
            let open = DeviceLink(name, note: device.status) { [hub] in hub.openDevice(device.id) }
            open.setAccessibilityLabel(L10n.text("打开 {value}", name))
            open.toolTip = L10n.text("打开 {value}", name)
            row = ListValueRow(open, value: nil)
        } else {
            row = ToolUI.row(DeviceRows.details(name, device.status), NSView())
        }
        if let enabled = device.enabled {
            row.addArrangedSubview(SettingsSwitch(L10n.text("启用设备 {value}", name), value: enabled) { [weak self] value in
                self?.applied = nil
                self?.hub.setEnabled(value, for: device.id)
            })
        }
        if device.canCancel {
            let cancel = SettingsControls.button(L10n.text("取消配对")) { [hub] in hub.cancelPairing(device.id) }
            cancel.setAccessibilityLabel(L10n.text("取消与“{value}”配对", name))
            row.addArrangedSubview(cancel)
        }
        if device.trusted || device.canForget {
            let options = SettingsControls.actionMenu(L10n.text("更多设备操作，{value}", name))
            if device.canExecute {
                let open = ClosureMenuItem(L10n.text("打开")) { [hub] in hub.openDevice(device.id) }
                open.isEnabled = device.canOpen
                open.toolTip = device.canOpen ? nil : L10n.text("先启用此设备")
                options.menu?.addItem(open)
            }
            if device.trusted {
                let enabled = device.enabled != false
                let telemetry = ClosureMenuItem(L10n.text("设备遥测…")) { [weak self] in self?.showTelemetry(peerID: device.id) }
                telemetry.isEnabled = enabled
                telemetry.toolTip = enabled ? nil : L10n.text("先启用此设备")
                options.menu?.addItem(telemetry)
                let ports = ClosureMenuItem(L10n.text("端口转发…")) { [weak self] in self?.showPorts(peerID: device.id) }
                ports.isEnabled = device.enabled == true
                options.menu?.addItem(ports)
                options.menu?.addItem(.separator())
                options.menu?.addItem(ClosureMenuItem(L10n.text("在本机撤销信任…")) { [weak self] in self?.confirm(device, revoke: true) })
            }
            if device.canForget {
                options.menu?.addItem(ClosureMenuItem(L10n.text("在本机移除此设备…")) { [weak self] in self?.confirm(device, revoke: false) })
            }
            row.addArrangedSubview(options)
        }
        row.setAccessibilityIdentifier("devices.peer.\(device.id)")
        form.add(row)
    }

    private func confirm(_ device: DeviceSettingsItem, revoke: Bool) {
        let target = device.displayName
        let unconfirmed = hub.state?.pending.count { $0.peerId == device.id && $0.status != .completed && $0.status != .businessFailed } ?? 0
        let detail = revoke
            ? L10n.text("它将不能控制这台 Mac，也不能经由本机传递信任。其他设备上的关系不变。")
            : L10n.text("本机不会再通过普通发现重新加入它。其他设备上的关系不变。")
                + (unconfirmed > 0 ? "\n" + L10n.text("还有 {value} 项操作结果待确认，移除后不再确认。", unconfirmed) : "")
        confirmDeviceAction(in: view.window, title: revoke ? L10n.text("在本机撤销对“{value}”的信任？", target) : L10n.text("在本机移除“{value}”？", target),
                            detail: detail,
                            action: revoke ? L10n.text("撤销信任") : L10n.text("移除设备")) { [hub] in
            if revoke { hub.revoke(device.id) } else { hub.forget(device.id) }
        }
    }

    private func showPairing() {
        SettingsControls.sheet(in: view.window, size: DevicePairingController.panelSize(for: hub)) { [hub] dismiss in
            DevicePairingController(hub: hub, dismiss: dismiss)
        }
    }

    private func showConnection() {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 620, height: 530)) { [hub] dismiss in
            RemoteNetworkSettingsController(model: hub.networkSettings, endpoint: { try hub.remoteEndpoint() }, dismiss: dismiss)
        }
    }

    private func showSharing() {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 650, height: 510)) { [hub, weak self] dismiss in
            MCPSessionSharingSettingsController(hub: hub, dismiss: dismiss) { [weak self] prompt in
                guard let self else { return }
                setupFailure = nil
                dismiss()
                WorkspaceWindows.shared.openLocalConversation(prefilled: prompt) { [weak self] failure in
                    self?.setupFailure = failure
                    self?.refresh()
                }
            }
        }
    }

    private func showPorts(peerID: String? = nil) {
        PortForwardController.present(from: self, hub: hub, peerID: peerID)
    }

    private func showTelemetry(peerID: String? = nil) {
        RemoteTelemetryController.present(from: self, hub: hub, peerID: peerID)
    }

    private func showInstallation() {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 600, height: 310)) { [installation] dismiss in
            IPadInstallationController(model: installation, dismiss: dismiss)
        }
    }

    private func snapshot() -> Snapshot {
        let state = hub.state
        let name = state?.descriptor?.name ?? DeviceHub.deviceName
        let items = DeviceSettingsProjection.items(contacts: state?.contacts ?? [], members: state?.members ?? [],
                                                   localName: name, controlIngress: state?.controlIngress == true,
                                                   status: hub.statusText, requestSummary: requestSummary)
        return Snapshot(localName: name, ingress: state?.controlIngress ?? false, ready: state != nil,
                        trustedCount: Set(state?.members.map(\.peerId) ?? []).count, devices: items,
                        connection: connectionSummary, forwardCount: state?.portForwards.count ?? 0, outboxCount: state?.outbox.count ?? 0, sharing: sharingSummary,
                        failure: setupFailure ?? hub.failure)
    }

    private var connectionSummary: String {
        guard let network = hub.networkSettings.network, network.saved != nil else { return L10n.text("中继、访问凭据与诊断") }
        if network.phase == .failed { return L10n.text("应用失败，设置仍已保存") }
        if network.saved?.pathPolicy == .relayOnly { return L10n.text("仅使用中继") }
        if network.facilities.contains(where: { $0.kind == .homeRelay && $0.reachability == .reachable }) {
            return L10n.text("自动连接，中继可达")
        }
        let count = network.relayCandidates.filter(\.enabled).count
        return count == 0 ? L10n.text("自动连接，仅使用直连") : L10n.text("自动连接，已启用 {value} 台中继", count)
    }

    private var sharingSummary: String {
        let mcp = hub.mcpSessionSharing
        let hapi = hub.hapiSharing
        var active: [String] = []
        if mcp.deviceControlEnabled {
            active.append(L10n.text("MCP 已允许控制所有会话"))
        } else if let target = mcp.activeTarget {
            active.append(L10n.text("MCP 正在共享“{value}”", target.title))
        } else if mcp.enabled {
            active.append(L10n.text("MCP 已开启"))
        }
        if mcp.deviceConfigurationEnabled { active.append(L10n.text("MCP 已允许管理设备配置")) }
        if let pairing = hapi.pairing { active.append(L10n.text("HAPI 正在共享“{value}”", pairing.target.title)) }
        return active.isEmpty ? L10n.text("未共享") : active.joined(separator: L10n.text("、"))
    }

    private func requestSummary(for peer: String) -> String? {
        let requests = hub.state?.pending.filter { $0.peerId == peer } ?? []
        let completed = requests.filter { $0.status == .completed }.count
        let failed = requests.filter { $0.status == .businessFailed }.count
        let unresolved = requests.count - completed - failed
        let parts = [
            completed > 0 ? L10n.text("恢复确认 {value} 项已完成", completed) : nil,
            failed > 0 ? L10n.text("恢复确认 {value} 项失败", failed) : nil,
            unresolved > 0 ? L10n.text("{value} 项待确认", unresolved) : nil,
        ].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: L10n.text("，"))
    }
}

@MainActor func deviceError(_ text: String) -> NSTextField {
    let label = SettingsControls.label(text)
    label.textColor = .systemRed
    label.isSelectable = true
    return label
}

@MainActor func confirmDeviceAction(in window: NSWindow?, title: String, detail: String, action: String, perform: @escaping () -> Void) {
    guard let window, window.attachedSheet == nil else { return }
    let alert = NSAlert()
    alert.alertStyle = .warning
    alert.messageText = title
    alert.informativeText = detail
    alert.addButton(withTitle: action).keyEquivalent = ""
    alert.addButton(withTitle: L10n.text("取消")).keyEquivalent = "\u{1b}"
    alert.window.defaultButtonCell = nil
    alert.beginSheetModal(for: window) { response in
        if response == .alertFirstButtonReturn { perform() }
    }
}
