import UIKit

final class DeviceTelemetryViewController: DeviceSettingsListController {
    private struct Header {
        let id = UUID().uuidString
        let name: UITextField
        let secret: UITextField
    }
    enum Mode { case local, target }
    private let mode: Mode
    private let peer: String?
    private let directory: DeviceDirectory
    private let resources = RemoteService.shared.resources
    private var revision: UInt64?
    private var busy = false
    private var running: String?
    private var preference = TelemetryPreference.unset
    private let address = UITextField()
    private let ratio = UISlider()
    private var headers: [Header] = []
    private var status: String?
    private var failure: String?
    private var feedback: String?
    private var currentRevision: UInt64?
    private var healthUpdates: Task<Void, Never>?
    private var hasRemoteProfile = false

    init(directory: DeviceDirectory, mode: Mode = .local, peer: String? = nil) {
        self.directory = directory
        self.mode = mode
        self.peer = peer
        super.init(nibName: nil, bundle: nil)
        switch mode {
        case .local: title = L10n.text("设备遥测")
        case .target: title = peer.map(directory.trustedName)
        }
    }
    required init?(coder: NSCoder) { fatalError() }
    override func viewDidLoad() {
        super.viewDidLoad()
        address.placeholder = L10n.text("OTLP/gRPC 地址")
        address.keyboardType = .URL
        address.autocorrectionType = .no
        address.autocapitalizationType = .none
        address.addTarget(self, action: #selector(changed), for: .editingChanged)
        ratio.accessibilityLabel = L10n.text("新链路采样率")
        ratio.value = 1
        ratio.addTarget(self, action: #selector(changed), for: .valueChanged)
        directory.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        load()
    }

    @objc private func changed() { scheduleRefresh() }
    private func perform<T>(action: String? = nil, _ work: @escaping @Sendable () throws -> T, then: @escaping (T) -> Void) {
        guard !busy else { return }
        busy = true
        running = action
        failure = nil
        refreshRows()
        Task {
            let result = await Task.detached { Result { try work() } }.value
            busy = false
            running = nil
            switch result {
            case .success(let value): then(value)
            case .failure(let error): failure = ClientTelemetry.message(error)
            }
            refreshRows()
        }
    }
    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        guard mode == .local else { return }
        healthUpdates = Task { [weak self, resources] in
            let observer = await Task.detached { try? resources.telemetry().binding.observeStatus() }.value
            guard let observer, !Task.isCancelled else { observer?.cancel(); return }
            let updates = AsyncStream<TelemetrySnapshot>(bufferingPolicy: .bufferingNewest(1)) { stream in
                stream.onTermination = { _ in observer.cancel() }
                Thread {
                    while let change = try? observer.nextChange(), change.status != "stopped" {
                        stream.yield(change)
                    }
                    stream.finish()
                }.start()
            }
            for await snapshot in updates {
                guard let self, !Task.isCancelled else { break }
                self.receiveHealth(snapshot)
                self.scheduleRefresh()
            }
        }
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        healthUpdates?.cancel()
        healthUpdates = nil
    }

    private func load(manual: Bool = false) {
        let action: String? = manual ? "load" : nil
        if let peer {
            perform(action: action, { [resources] in try resources.endpoint().readTelemetrySettings(peerId: peer) }) { settings in
                self.adopt(settings)
                if manual { self.feedback = L10n.text("已重新读取") }
            }
        } else {
            perform(action: action, { [resources] in
                let binding = try resources.telemetry().binding
                return (try binding.savedSettings(), try binding.snapshot())
            }) { settings, snapshot in
                self.adopt(settings)
                self.receiveHealth(snapshot)
                if manual { self.feedback = L10n.text("已重新读取") }
            }
        }
    }

    private func adopt(_ settings: TelemetrySettings) {
        revision = settings.revision
        preference = settings.preference
        address.text = settings.profile?.endpoint ?? ""
        ratio.value = Float(settings.profile?.sampleRatio ?? 1)
        headers = (settings.profile?.headers ?? [:]).sorted { $0.key < $1.key }.map { header($0.key, $0.value) }
        hasRemoteProfile = settings.profile != nil
        status = settings.applied ? L10n.text("已应用配置（修订号 {value}）", settings.revision) : L10n.text("已保存，尚未应用")
    }

    private func receiveHealth(_ snapshot: TelemetrySnapshot) {
        guard snapshot.revision >= (currentRevision ?? 0) else { return }
        currentRevision = snapshot.revision
        status = health(snapshot)
    }

    private func refreshHealth() {
        perform(action: "health", { [resources] in try resources.telemetry().binding.snapshot() }) {
            self.receiveHealth($0)
            self.feedback = L10n.text("已重新读取")
        }
    }

    private func header(_ name: String, _ value: String) -> Header {
        let h = Header(name: UITextField(), secret: UITextField())
        h.name.placeholder = L10n.text("Metadata 名称")
        h.name.text = name
        h.secret.placeholder = L10n.text("值")
        h.secret.isSecureTextEntry = true
        h.secret.text = value
        for field in [h.name, h.secret] {
            field.autocapitalizationType = .none
            field.autocorrectionType = .no
        }
        return h
    }
    private func health(_ state: TelemetrySnapshot) -> String {
        if state.status == "development_configuration_unavailable" { return L10n.text("开发启动配置不可用，遥测未接入") }
        if !state.configurationAvailable { return L10n.text("配置无法读取，原文件已保留") }
        let prefix = state.developmentOverride ? L10n.text("开发启动配置：") : ""
        if !state.applied { return prefix + L10n.text("已保存，尚未应用") }
        guard state.rustActiveRevision != nil else { return L10n.text("已关闭") }
        func text(_ health: TelemetryExportHealth) -> String {
            switch health.lastTransportResult {
            case nil: return L10n.text("尚无回执")
            case "rpc_completed": return L10n.text("最近 RPC 完成")
            default: return L10n.text("最近导出失败")
            }
        }
        return L10n.text("{0}已应用（修订 {1}），Rust：{2}，Apple：{3}", prefix, state.revision, text(state.rustExport), text(state.nativeExport))
    }

    private func preferenceText(_ preference: TelemetryPreference) -> String {
        switch preference {
        case .on: return L10n.text("开启")
        case .off: return L10n.text("关闭")
        case .unset: return L10n.text("未设置")
        }
    }
    override func sections() -> [(String, [Row])] {
        let targets = directory.telemetryTargets
        if let peer, !targets.contains(where: { $0.peerId == peer }) {
            return [("", [Row(id: "removed", title: L10n.text("没有可用的信任组设备"))])]
        }
        let editor = (peer == nil ? L10n.text("本机遥测") : "", editorRows())
        guard peer == nil else { return [editor] }
        let devices = targets.map { device in
            Row(id: "target:" + device.peerId, title: self.directory.trustedName(device.peerId), enabled: !busy, disclosure: true)
        }
        return [editor, (L10n.text("其他设备"), devices.isEmpty
            ? [Row(id: "empty", title: L10n.text("没有可用的信任组设备"))] : devices)]
    }

    private func editorRows() -> [Row] {
        var rows: [Row] = []
        let stale = currentRevision.map { current in revision.map { current > $0 } ?? false } ?? false
        if busy, revision == nil { rows.append(Row(id: "loading", title: L10n.text("正在读取"))) }
        if stale { rows.append(Row(id: "stale", title: L10n.text("本机设置已更改，请重新载入后再编辑。"))) }
        if revision != nil {
            let editable = !busy && !stale
            rows += [Row(id: "preference", title: L10n.text("启用"), detail: preferenceText(preference), enabled: editable, menu: true),
                     Row(id: "address", title: "", enabled: editable),
                     Row(id: "ratio", title: L10n.text("新链路采样率"), detail: Double(ratio.value).formatted(.percent), enabled: editable)]
            for h in headers {
                rows += [Row(id: "name:" + h.id, title: "", enabled: editable), Row(id: "secret:" + h.id, title: "", enabled: editable),
                         Row(id: "remove:" + h.id, title: L10n.text("移除认证字段"), enabled: editable, action: true)]
            }
            if headers.count < 16 { rows.append(Row(id: "add", title: L10n.text("添加认证字段"), enabled: editable, action: true)) }
            if let peer {
                rows += [Row(id: "save", title: L10n.text("保存到「{value}」…", directory.trustedName(peer)), enabled: editable, action: true),
                         Row(id: "push", title: L10n.text("推送本机已保存的设置…"), enabled: editable, action: true),
                         Row(id: "copy", title: L10n.text("复制到本机（含认证，保留本机开关）"), enabled: hasRemoteProfile && editable, action: true)]
            } else {
                rows += [Row(id: "save", title: L10n.text("保存"), enabled: editable, action: true),
                         Row(id: "test", title: L10n.text("发送测试事件"), enabled: !(address.text ?? "").isEmpty && editable, action: true),
                         Row(id: "health", title: L10n.text("刷新状态"), enabled: !busy, action: true)]
            }
        }
        if let status { rows.append(Row(id: "status", title: status)) }
        if let feedback { rows.append(Row(id: "feedback", title: feedback)) }
        if let failure { rows.append(Row(id: "failure", title: failure)) }
        rows.append(Row(id: "load", title: L10n.text("重新载入"), enabled: !busy, action: true))
        return rows.map { row in
            var row = row
            if row.id == running { row.busy = true; row.enabled = false }
            return row
        }
    }
    override func field(for id: String) -> UITextField? {
        let field: UITextField?
        if id == "address" { field = address }
        else if let h = headers.first(where: { "name:" + $0.id == id }) { field = h.name }
        else { field = headers.first(where: { "secret:" + $0.id == id })?.secret }
        field?.isEnabled = !busy
        return field
    }
    override func configureField(_ id: String, cell: UICollectionViewListCell, accessories: inout [UICellAccessory]) {
        guard id == "ratio" else { return }
        ratio.isEnabled = !busy
        accessories.append(.customView(configuration: .init(customView: ratio, placement: .trailing(), reservedLayoutWidth: .custom(130))))
    }
    override func actions(_ id: String) -> [UIMenuElement] {
        guard !busy else { return [] }
        if id == "preference" {
            return [TelemetryPreference.unset, .off, .on].map { p in
                UIAction(title: preferenceText(p), state: p == preference ? .on : .off) { [weak self] _ in self?.preference = p; self?.refreshRows() }
            }
        }
        return []
    }

    private func profile() throws -> TelemetryProfile? {
        var draft = TelemetryDraft()
        draft.preference = preference
        draft.endpoint = address.text ?? ""
        draft.ratio = Double(ratio.value)
        draft.headers = headers.map { .init(name: $0.name.text ?? "", value: $0.secret.text ?? "") }
        return try draft.profile()
    }

    private func confirmWrite(_ write: TelemetryWrite, action: String) {
        let name = directory.trustedName(write.peer)
        let alert = UIAlertController(title: L10n.text("更新「{value}」的遥测设置？", name),
                                      message: write.message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: L10n.text("确认更新"), style: .default) { [weak self] _ in
            guard let self, directory.telemetryTargets.contains(where: { $0.peerId == write.peer }) else { return }
            perform(action: action, { [resources] in
                try resources.endpoint().updateTelemetrySettings(peerId: write.peer, expectedRevision: write.revision,
                                                                 preference: write.preference, profile: write.profile)
            }) { self.adopt($0) }
        })
        present(alert, animated: true)
    }

    override func select(_ id: String) {
        switch id {
        case "load": load(manual: true)
        case "health": refreshHealth()
        case "add": headers.append(header("authorization", "")); refreshRows()
        case "save", "test":
            do {
                let profile = try profile()
                if id == "save", let revision {
                    if let peer {
                        confirmWrite(.init(peer: peer, revision: revision, preference: preference, profile: profile, fromLocal: false), action: "save")
                    } else {
                        perform(action: "save", { [resources, preference] in
                            let owner = try resources.telemetry()
                            let settings = try owner.saveSettings(revision: revision, preference: preference, profile: profile)
                            return (settings, try owner.binding.snapshot())
                        }) { settings, snapshot in
                            self.adopt(settings)
                            self.receiveHealth(snapshot)
                            self.feedback = settings.applied ? nil : L10n.text("已保存，尚未应用")
                        }
                    }
                } else if let profile {
                    feedback = nil
                    perform(action: "test", { [resources] in try resources.telemetry().binding.sendTest(profile: profile) }) { result in
                        self.feedback = L10n.text("追踪：{0}；日志：{1}；指标：{2}", telemetryTestText(result.traces),
                                                  telemetryTestText(result.logs), telemetryTestText(result.metrics))
                    }
                }
            } catch { failure = ClientTelemetry.message(error); refreshRows() }
        case "push":
            guard let peer, let revision else { return }
            perform(action: "push", { [resources] in
                let saved = try resources.telemetry().binding.savedSettings()
                guard let profile = saved.profile else { throw TelemetryClientError(L10n.text("本机尚未保存遥测配置")) }
                return TelemetryWrite(peer: peer, revision: revision, preference: saved.preference, profile: profile, fromLocal: true)
            }) { self.confirmWrite($0, action: "push") }
        case "copy":
            guard let peer else { return }
            perform(action: "copy", { [resources] in
                let owner = try resources.telemetry()
                let local = try owner.binding.savedSettings()
                guard let profile = try resources.endpoint().readTelemetrySettings(peerId: peer).profile else {
                    throw TelemetryClientError(L10n.text("来源设备尚未保存遥测配置"))
                }
                return try owner.saveSettings(revision: local.revision, preference: local.preference, profile: profile)
            }) { saved in
                if !saved.applied { self.feedback = L10n.text("已复制到本机，尚未生效。") }
                else if let host = saved.profile.flatMap({ URL(string: $0.endpoint)?.host }),
                        ["localhost", "127.0.0.1", "::1", "[::1]"].contains(host) {
                    self.feedback = L10n.text("已复制；来源地址为回环地址，请调整并测试")
                } else {
                    self.feedback = L10n.text("已复制到本机，开关保持不变。")
                }
            }
        default:
            if let i = headers.firstIndex(where: { "remove:" + $0.id == id }) {
                headers.remove(at: i)
                refreshRows()
            } else if let member = directory.telemetryTargets.first(where: { "target:" + $0.peerId == id }) {
                navigationController?.pushViewController(DeviceTelemetryViewController(directory: directory, mode: .target, peer: member.peerId), animated: true)
            }
        }
    }
}
