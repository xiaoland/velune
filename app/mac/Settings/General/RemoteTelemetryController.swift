import AppKit
import Combine
import VeluneBindings

@MainActor final class RemoteTelemetryController: SettingsSheetController {
    private let hub: DeviceHub
    private let fields = TelemetryFields()
    private let editor = SettingsFormView(grouped: true)
    private let status = SettingsControls.label("", secondary: true)
    private var targets: [(id: String, name: String)] = []
    private var peerID: String?
    private var watch: AnyCancellable?
    private var request: Task<Void, Never>?
    private var writing = false

    private lazy var picker = ToolPicker([], selected: -1) { [weak self] in self?.choose($0) }
    private lazy var reload = SettingsControls.button(L10n.text("重新读取")) { [weak self] in self?.discardChanges(then: .reload) }
    private lazy var push = SettingsControls.button(L10n.text("推送本机配置…")) { [weak self] in self?.transfer(push: true) }
    private lazy var pull = SettingsControls.button(L10n.text("复制到本机…")) { [weak self] in self?.transfer(push: false) }
    private lazy var save = SettingsControls.button(L10n.text("保存到设备…")) { [weak self] in self?.edit() }
    private lazy var close = cancelButton(L10n.text("完成")) { [weak self] in self?.discardChanges(then: .close) }
    var confirm = confirmDeviceAction

    static func present(from presenter: NSViewController, hub: DeviceHub, peerID: String? = nil) {
        SettingsControls.sheet(presenter, RemoteTelemetryController(hub: hub, peerID: peerID), title: L10n.text("设备遥测"))
    }

    init(hub: DeviceHub, peerID: String? = nil) {
        self.hub = hub
        self.peerID = peerID
        super.init(header: L10n.text("设备遥测"))
        preferredContentSize = NSSize(width: 600, height: 464)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        super.loadView()
        picker.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        picker.setAccessibilityLabel(L10n.text("目标设备"))
        let heading = ToolUI.heading(L10n.text("设备遥测"))
        heading.setAccessibilityRole(.init(rawValue: "AXHeading"))
        actions(leading: [heading], trailing: [save, close])
        form.row(L10n.text("目标设备"), ToolUI.row(picker, reload))
        form.add(status)
        form.addSection(editor)
        editor.add(ToolUI.row(push, pull))
        editor.section(L10n.text("设备设置"))
        editor.row(L10n.text("遥测"), fields.preference)
        fields.addConnection(to: editor)
        fields.changed = { [weak self] in
            guard let self else { return }
            fields.updateSummary()
            if fields.value == .on && fields.missingAddress {
                status.stringValue = L10n.text("请先填写 OTLP/gRPC 地址。")
            } else if let saved = fields.saved {
                status.stringValue = fields.hasChanges ? L10n.text("修改尚未保存。") : Self.summary(saved)
            }
            updateControls()
        }
        watch = hub.$state.sink { [weak self] state in self?.updateTargets(state) }
        if peerID != nil { read() }
    }

    private var target: (id: String, name: String)? { targets.first { $0.id == peerID } }

    private func updateTargets(_ state: RemoteServiceSnapshot?) {
        targets = state.map(DeviceSettingsProjection.trustedTargets) ?? []
        if peerID != nil, target == nil { select(nil) }
        if peerID == nil {
            status.stringValue = state == nil ? L10n.text("正在启动远程控制服务")
                : targets.isEmpty ? L10n.text("请先添加或启用可信设备。") : L10n.text("选择可信设备，读取其已保存的遥测配置。")
        }
        updateControls()
    }

    private enum Exit { case reload, close }

    private func discardChanges(then action: Exit) {
        let current = peerID
        let proceed = { [weak self] in
            guard let self, peerID == current, !writing else { return }
            switch action {
            case .reload: read()
            case .close: dismiss?()
            }
        }
        guard fields.hasChanges else { proceed(); return }
        confirm(view.window, L10n.text("放弃未保存的修改？"), L10n.text("此操作会丢弃当前未保存的修改。"),
                action == .reload ? L10n.text("重新读取") : L10n.text("放弃修改"), proceed)
    }

    private func choose(_ index: Int) {
        guard !writing, (0...targets.count).contains(index) else { return }
        let id = index == 0 ? nil : targets[index - 1].id
        guard id != peerID else { return }
        if fields.hasChanges {
            updateControls()
            confirm(view.window, L10n.text("放弃未保存的修改？"), L10n.text("切换设备会丢弃当前修改。"), L10n.text("切换设备")) { [weak self] in
                guard let self, id == nil || targets.contains(where: { $0.id == id }) else { return }
                select(id)
            }
        } else {
            select(id)
        }
    }

    private func select(_ id: String?) {
        request?.cancel()
        request = nil
        writing = false
        peerID = id
        fields.show(nil)
        status.stringValue = L10n.text("选择可信设备，读取其已保存的遥测配置。")
        updateControls()
        if id != nil { read() }
    }

    private func read() {
        guard let peerID else { return }
        run(for: peerID) { [hub] in
            try hub.remoteEndpoint().readTelemetrySettings(peerId: peerID)
        } success: { controller, settings in controller.show(settings) }
    }

    private func show(_ settings: TelemetrySettings) {
        fields.show(settings)
        status.stringValue = Self.summary(settings)
    }

    private static func summary(_ settings: TelemetrySettings) -> String {
        if settings.revision == 0 { return L10n.text("设备尚未配置遥测。") }
        return settings.applied ? L10n.text("已保存并生效") : L10n.text("已保存，尚未生效。请重新读取以确认状态。")
    }

    private func edit() {
        guard let target, let saved = fields.saved else { return }
        do {
            let profile = try fields.draft()
            confirmWrite(target, revision: saved.revision, preference: fields.value, profile: profile)
        } catch {
            status.stringValue = ClientTelemetry.message(error)
        }
    }

    private func transfer(push: Bool) {
        guard let target, let saved = fields.saved, let transport = hub.localStore?.transport else { return }
        run(for: target.id) {
            try transport.telemetryCoordinator().binding.savedSettings()
        } success: { controller, local in
            if push {
                guard let profile = local.profile else {
                    controller.status.stringValue = L10n.text("请先在本机诊断设置中保存连接配置。")
                    return
                }
                controller.confirmWrite(target, revision: saved.revision, preference: local.preference, profile: profile, source: (transport, local.revision))
            } else if let profile = saved.profile {
                controller.confirmPull(target, revision: saved.revision, profile: profile, local: local, transport: transport)
            }
        }
    }

    private func confirmWrite(_ target: (id: String, name: String), revision: UInt64,
                              preference: TelemetryPreference, profile: TelemetryProfile?, source: (transport: Transport, revision: UInt64)? = nil) {
        let pushing = source != nil
        let title = pushing ? L10n.text("将本机已保存的配置推送到“{value}”？", target.name) : L10n.text("修改“{value}”的遥测配置？", target.name)
        var detail = profile == nil
            ? L10n.text("将清除接收地址和认证信息，并将遥测设为“{value}”。", TelemetryStatus.title(preference))
            : L10n.text("将替换接收地址、采样率和认证信息，并将遥测设为“{value}”。", TelemetryStatus.title(preference))
        if pushing && fields.hasChanges { detail += "\n" + L10n.text("此操作会丢弃当前未保存的修改。") }
        if let profile { detail += Self.connectionSummary(profile) }
        confirm(view.window, title, detail, pushing ? L10n.text("推送") : L10n.text("保存")) { [weak self] in
            guard let self, peerID == target.id, fields.saved?.revision == revision else { return }
            run(for: target.id, writing: true) { [hub] in
                if let source, try source.transport.telemetryCoordinator().binding.savedSettings().revision != source.revision {
                    throw TelemetryClientError(L10n.text("本机配置已更改，请重新推送。"))
                }
                return try hub.remoteEndpoint().updateTelemetrySettings(peerId: target.id, expectedRevision: revision,
                                                                           preference: preference, profile: profile)
            } success: { controller, settings in controller.show(settings) }
        }
    }

    private func confirmPull(_ target: (id: String, name: String), revision: UInt64, profile: TelemetryProfile,
                             local: TelemetrySettings, transport: Transport) {
        let detail = L10n.text("将替换这台 Mac 的接收地址、采样率和认证信息，保留本机遥测开关。") + Self.connectionSummary(profile)
        confirm(view.window, L10n.text("将“{value}”已保存的配置复制到本机？", target.name), detail, L10n.text("复制到本机")) { [weak self] in
            guard let self, peerID == target.id, fields.saved?.revision == revision else { return }
            run(for: target.id, writing: true) { [hub] in
                let source = try hub.remoteEndpoint().readTelemetrySettings(peerId: target.id)
                guard source.revision == revision else {
                    throw TelemetryClientError(L10n.text("配置已更改，请重新读取后再编辑。"))
                }
                return try transport.telemetryCoordinator().saveSettings(revision: local.revision, preference: local.preference, profile: profile)
            } success: { controller, saved in
                controller.status.stringValue = saved.applied ? L10n.text("已复制到本机并生效。") : L10n.text("已复制到本机，尚未生效。请检查本机诊断设置。")
            }
        }
    }

    private static func connectionSummary(_ profile: TelemetryProfile) -> String {
        let rate = Int((profile.sampleRatio * 100).rounded())
        let auth = profile.headers.isEmpty ? L10n.text("未配置认证") : L10n.text("已配置认证")
        let summary = "\n" + profile.endpoint + "\n" + L10n.text("新链路采样率") + " \(rate)%" + L10n.text("，") + auth
        return summary + loopbackWarning(profile)
    }

    private static func loopbackWarning(_ profile: TelemetryProfile) -> String {
        let host = URL(string: profile.endpoint)?.host?.lowercased() ?? ""
        return ["localhost", "127.0.0.1", "::1", "[::1]"].contains(host)
            ? "\n" + L10n.text("回环地址将指向接收配置的设备本身。") : ""
    }

    private func run<T: Sendable>(for id: String, writing: Bool = false, work: @escaping @Sendable () throws -> T,
                                  success: @escaping (RemoteTelemetryController, T) -> Void) {
        guard request == nil, peerID == id else { return }
        let previous = status.stringValue
        self.writing = writing
        status.stringValue = L10n.text("正在处理…")
        request = Task { [weak self] in
            let result = await Task.detached { Result { try work() } }.value
            guard let self, !Task.isCancelled, peerID == id else { return }
            request = nil
            self.writing = false
            switch result {
            case .success(let value):
                status.stringValue = previous
                success(self, value)
            case .failure(let error):
                status.stringValue = ClientTelemetry.message(error)
            }
            updateControls()
        }
        updateControls()
    }

    private func updateControls() {
        let selected = targets.firstIndex { $0.id == peerID }.map { $0 + 1 } ?? 0
        picker.replace([L10n.text("选择设备")] + targets.map(\.name), selected: selected)
        let busy = request == nil ? nil : L10n.text("正在处理诊断配置。")
        disable(picker, reason: writing ? busy : targets.isEmpty ? L10n.text("请先添加或启用可信设备。") : nil)
        close.title = fields.hasChanges ? L10n.text("取消") : L10n.text("完成")
        disable(close, reason: writing ? busy : nil)
        save.isHidden = !fields.hasChanges
        disable(reload, reason: busy ?? (peerID == nil ? L10n.text("请选择目标设备。") : nil))
        editor.isHidden = fields.saved == nil
        fields.enable(busy == nil && fields.saved != nil)
        let local = busy ?? (hub.localStore?.transport == nil ? L10n.text("本机配置暂不可用。") : nil)
        disable(push, reason: local)
        disable(pull, reason: local ?? (fields.saved?.profile == nil ? L10n.text("来源设备尚未保存遥测配置") : nil))
        disable(save, reason: busy ?? (fields.value == .on && fields.missingAddress ? L10n.text("请先填写 OTLP/gRPC 地址。") : nil))
    }
}
