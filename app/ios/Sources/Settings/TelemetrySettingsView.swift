import SwiftUI
#if canImport(VeluneBindings)
import VeluneBindings
#endif

struct TelemetryDraft {
    struct Header: Identifiable { let id = UUID(); var name: String; var value: String }

    var revision: UInt64?
    var preference: TelemetryPreference = .unset
    var endpoint = ""
    var ratio = 1.0
    var headers: [Header] = []

    init(_ settings: TelemetrySettings? = nil) {
        guard let settings else { return }
        revision = settings.revision
        preference = settings.preference
        if let profile = settings.profile {
            endpoint = profile.endpoint
            ratio = profile.sampleRatio
            headers = profile.headers.sorted(by: { $0.key < $1.key }).map { Header(name: $0.key, value: $0.value) }
        }
    }

    func profile() throws -> TelemetryProfile? {
        let address = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !address.isEmpty else {
            if preference == .on || !headers.isEmpty { throw TelemetryClientError(L10n.text("请填写遥测地址")) }
            return nil
        }
        guard Set(headers.map(\.name)).count == headers.count else { throw TelemetryClientError(L10n.text("认证字段名称不能重复")) }
        return TelemetryProfile(endpoint: address, headers: Dictionary(uniqueKeysWithValues: headers.map { ($0.name, $0.value) }), sampleRatio: ratio)
    }
}

private struct TelemetryFields: View {
    @Binding var draft: TelemetryDraft

    var body: some View {
        Picker(L10n.text("启用"), selection: $draft.preference) {
            Text(L10n.text("未设置")).tag(TelemetryPreference.unset)
            Text(L10n.text("关")).tag(TelemetryPreference.off)
            Text(L10n.text("开")).tag(TelemetryPreference.on)
        }
        TextField(L10n.text("OTLP/gRPC 地址"), text: $draft.endpoint)
            .textContentType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
        HStack {
            Text(L10n.text("新链路采样率"))
            Slider(value: $draft.ratio, in: 0...1)
            Text(draft.ratio, format: .percent.precision(.fractionLength(0))).monospacedDigit()
        }
        ForEach($draft.headers) { $header in
            HStack {
                TextField(L10n.text("Metadata 名称"), text: $header.name).textInputAutocapitalization(.never).autocorrectionDisabled()
                SecureField(L10n.text("值"), text: $header.value)
                Button { draft.headers.removeAll { $0.id == header.id } } label: { Image(systemName: "minus.circle") }
                    .buttonStyle(.borderless).accessibilityLabel(L10n.text("移除认证字段"))
            }
        }
        if draft.headers.count < 16 {
            Button(L10n.text("添加认证字段")) { draft.headers.append(.init(name: "authorization", value: "")) }
        }
    }
}

struct TelemetryWrite {
    let peer: String
    let revision: UInt64
    let preference: TelemetryPreference
    let profile: TelemetryProfile?
    let fromLocal: Bool

    var message: String {
        let setting: String
        switch preference {
        case .on: setting = L10n.text("开")
        case .off: setting = L10n.text("关")
        case .unset: setting = L10n.text("未设置")
        }
        guard let profile else {
            return L10n.text("将清除目标设备的地址和认证，遥测开关将设为「{value}」。", setting)
        }
        let summary = fromLocal
            ? L10n.text("将用本机已保存的地址、采样率和认证覆盖目标配置，遥测开关将设为「{value}」。", setting)
            : L10n.text("将保存目标设备的地址、采样率和认证，遥测开关将设为「{value}」。", setting)
        let rate = Int((profile.sampleRatio * 100).rounded())
        let auth = profile.headers.isEmpty ? L10n.text("未配置认证") : L10n.text("已配置认证")
        return summary + "\n" + profile.endpoint + "\n" + L10n.text("新链路采样率") + " \(rate)%" + L10n.text("，") + auth
    }
}

extension ClientTelemetry {
    func saveSettings(revision: UInt64, preference: TelemetryPreference, profile: TelemetryProfile?) throws -> TelemetrySettings {
        let committed: UInt64
        do {
            try save(revision: revision, preference: preference, profile: profile)
            committed = revision + 1
        } catch let error as ClientTelemetry.ActivationFailed { committed = error.revision }
        let saved = try binding.savedSettings()
        guard saved.revision == committed else {
            throw TelemetryClientError(L10n.text("本机设置已更改，请重新载入后再编辑。"))
        }
        return saved
    }
}

struct TelemetrySettingsView: View {
    @ObservedObject var directory: DeviceDirectory
    let coordinator: () throws -> ClientTelemetry
    let remote: () throws -> VeluneRemoteEndpoint
    @State private var local = TelemetryDraft()
    @State private var health = ""
    @State private var currentRevision: UInt64?
    @State private var feedback = ""
    @State private var failure: String?
    @State private var busy = false
    @State private var display = 0
    @State private var peer = ""
    @State private var target = TelemetryDraft()
    @State private var targetStatus = ""
    @State private var targetFailure: String?
    @State private var pending: TelemetryWrite?


    var body: some View {
        Form {
            Section(L10n.text("本机遥测")) {
                if let currentRevision, let revision = local.revision, currentRevision > revision {
                    Text(L10n.text("本机设置已更改，请重新载入后再编辑。")).foregroundStyle(.secondary)
                }
                if local.revision != nil {
                    TelemetryFields(draft: $local)
                    HStack {
                        Button(L10n.text("保存")) { saveLocal() }
                        Button(L10n.text("发送测试事件")) { test() }.disabled(local.endpoint.isEmpty)
                    }.buttonStyle(.borderless)
                }
                if !health.isEmpty { Text(health).foregroundStyle(.secondary).textSelection(.enabled) }
                if !feedback.isEmpty { Text(feedback).textSelection(.enabled) }
                if let failure { Text(failure).foregroundStyle(.red).textSelection(.enabled) }
                Button(L10n.text("重新载入")) { load() }
            }
            Section(L10n.text("其他设备")) {
                Picker(L10n.text("选择设备"), selection: $peer) {
                    Text(L10n.text("未选择")).tag("")
                    ForEach(directory.telemetryTargets, id: \.peerId) { device in
                        Text(directory.trustedName(device.peerId)).tag(device.peerId)
                    }
                }
                .pickerStyle(.menu)
                .onChange(of: peer) { _, _ in
                    clearTarget()
                    if !peer.isEmpty { readTarget() }
                }
                if directory.telemetryTargets.isEmpty { Text(L10n.text("没有可用的信任组设备")).foregroundStyle(.secondary) }
                if !peer.isEmpty {
                    if target.revision != nil {
                        Button(L10n.text("复制到本机（含认证，保留本机开关）")) { saveLocal(copyFrom: peer) }
                            .disabled(local.revision == nil)
                        Button(L10n.text("推送本机已保存的设置…")) { preparePush() }
                        TelemetryFields(draft: $target)
                        Button(L10n.text("保存到「{value}」…", directory.trustedName(peer))) { prepareEdit() }
                        Text(targetStatus).foregroundStyle(.secondary).textSelection(.enabled)
                    }
                    if let targetFailure { Text(targetFailure).foregroundStyle(.red).textSelection(.enabled) }
                    Button(L10n.text("重新载入")) { readTarget() }
                }
            }
        }
        .formStyle(.grouped)
        .disabled(busy)
        .overlay { if busy { ProgressView() } }
        .onChange(of: directory.telemetryTargets.map(\.peerId)) { _, ids in
            if !ids.contains(peer) { peer = "" }
        }
        .alert(L10n.text("更新「{value}」的遥测设置？", directory.trustedName(peer)), isPresented: Binding(
            get: { pending != nil }, set: { if !$0 { pending = nil } }
        ), presenting: pending) { request in
            Button(L10n.text("取消"), role: .cancel) {}
            Button(L10n.text("确认更新")) { write(request) }
        } message: { request in Text(request.message) }
        .task {
            load()
            let getCoordinator = coordinator
            while !Task.isCancelled {
                if let snapshot = try? await Task.detached(operation: { try getCoordinator().binding.snapshot() }).value, !Task.isCancelled {
                    currentRevision = snapshot.revision
                    health = statusText(snapshot)
                }
                do { try await Task.sleep(nanoseconds: 1_000_000_000) } catch { return }
            }
        }
        .onDisappear {
            display += 1
            busy = false
            local = TelemetryDraft()
            peer = ""
            clearTarget()
        }
    }

    private func clearTarget() {
        target = TelemetryDraft()
        targetStatus = ""
        targetFailure = nil
        pending = nil
    }

    private func load() {
        perform { try coordinator().binding.savedSettings() } success: { settings in
            local = TelemetryDraft(settings)
        }
    }

    private func saveLocal(copyFrom source: String? = nil) {
        guard let revision = local.revision else { return }
        let draft = local
        perform {
            let owner = try coordinator()
            let profile: TelemetryProfile?
            let preference: TelemetryPreference
            if let source {
                guard let saved = try remote().readTelemetrySettings(peerId: source).profile else {
                    throw TelemetryClientError(L10n.text("来源设备尚未保存遥测配置"))
                }
                profile = saved
                preference = try owner.binding.savedSettings().preference
            } else {
                profile = try draft.profile()
                preference = draft.preference
            }
            return try owner.saveSettings(revision: revision, preference: preference, profile: profile)
        } success: { saved in
            local = TelemetryDraft(saved)
            if !saved.applied { feedback = L10n.text("已保存，尚未应用") }
            else if source != nil {
                let host = saved.profile.flatMap { URL(string: $0.endpoint)?.host }
                feedback = ["localhost", "127.0.0.1", "::1", "[::1]"].contains(host ?? "")
                    ? L10n.text("已复制；来源地址为回环地址，请调整并测试") : L10n.text("已复制到本机")
            }
        }
    }

    private func readTarget() {
        let id = peer
        perform(for: id) { try remote().readTelemetrySettings(peerId: id) } success: { showTarget($0) }
    }

    private func showTarget(_ settings: TelemetrySettings) {
        target = TelemetryDraft(settings)
        targetStatus = settings.applied ? L10n.text("已应用配置（修订号 {value}）", String(settings.revision)) : L10n.text("已保存，尚未应用")
    }

    private func preparePush() {
        guard let revision = target.revision else { return }
        let id = peer
        perform(for: id) {
            let saved = try coordinator().binding.savedSettings()
            guard let profile = saved.profile else { throw TelemetryClientError(L10n.text("本机尚未保存遥测配置")) }
            return TelemetryWrite(peer: id, revision: revision, preference: saved.preference, profile: profile, fromLocal: true)
        } success: { pending = $0 }
    }

    private func prepareEdit() {
        guard let revision = target.revision else { return }
        do { pending = try TelemetryWrite(peer: peer, revision: revision, preference: target.preference, profile: target.profile(), fromLocal: false) }
        catch { targetFailure = ClientTelemetry.message(error) }
    }

    private func write(_ request: TelemetryWrite) {
        guard request.peer == peer, directory.telemetryTargets.contains(where: { $0.peerId == peer }) else { return }
        perform(for: request.peer) {
            try remote().updateTelemetrySettings(peerId: request.peer, expectedRevision: request.revision,
                                                 preference: request.preference, profile: request.profile)
        } success: { showTarget($0) }
    }

    private func test() {
        let draft = local
        perform {
            guard let profile = try draft.profile() else { throw TelemetryClientError(L10n.text("请填写遥测地址")) }
            return try coordinator().binding.sendTest(profile: profile)
        } success: { result in
            feedback = L10n.text("追踪：{0}；日志：{1}；指标：{2}", telemetryTestText(result.traces), telemetryTestText(result.logs), telemetryTestText(result.metrics))
        }
    }

    private func perform<T>(for id: String? = nil, _ work: @escaping () throws -> T, success: @escaping (T) -> Void) {
        guard !busy else { return }
        let ticket = display
        busy = true
        if id != nil { targetFailure = nil }
        else { failure = nil; feedback = "" }
        Task {
            let result = await Task.detached { Result { try work() } }.value
            guard display == ticket else { return }
            busy = false
            if let id, peer != id { return }
            switch result {
            case .success(let value): success(value)
            case .failure(let error):
                if id != nil { targetFailure = ClientTelemetry.message(error) }
                else { failure = ClientTelemetry.message(error) }
            }
        }
    }

    private func statusText(_ state: TelemetrySnapshot) -> String {
        if state.status == "development_configuration_unavailable" { return L10n.text("开发启动配置不可用，遥测未接入") }
        if !state.configurationAvailable { return L10n.text("配置无法读取，遥测未启用；原文件已保留") }
        let source = state.developmentOverride ? L10n.text("开发启动配置：") : ""
        if !state.applied { return source + L10n.text("已保存，尚未应用") }
        if state.rustActiveRevision == nil { return L10n.text("已关闭") }
        return source + L10n.text("已应用配置（修订号 {value}）", String(state.revision))
            + "\nRust: \(healthText(state.rustExport))\nApple: \(healthText(state.nativeExport))"
    }
    private func healthText(_ health: TelemetryExportHealth) -> String {
        switch health.lastTransportResult { case "rpc_completed": return L10n.text("最近 RPC 完成"); case nil: return L10n.text("尚无回执"); default: return L10n.text("最近导出失败") }
    }
}

func telemetryTestText(_ value: String) -> String {
    switch value {
    case "accepted": return L10n.text("接收端已接受")
    case "partially_rejected": return L10n.text("部分拒绝")
    case "unauthenticated", "permission_denied": return L10n.text("认证被拒绝")
    case "timeout": return L10n.text("超时")
    case "unavailable": return L10n.text("无法连接")
    default: return L10n.text("被拒绝")
    }
}
