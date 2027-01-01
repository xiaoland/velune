#if DEBUG
import SwiftUI

#if canImport(VeluneBindings)
import VeluneBindings
#endif

struct RemoteNetworkSettingsView: View {
    @ObservedObject var model: RemoteNetworkSettingsModel
    let endpoint: @Sendable () throws -> VeluneRemoteEndpoint
    var observes = true

    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @State private var addingRelay = false
    @State private var addingCredential = false
    @State private var editingCredential: String?
    @State private var removingCredential: String?
    @State private var removingRelay: String?

    var body: some View {
        List {
            connectionSection
            relaySection
            Section {
                NavigationLink {
                    RemoteNetworkAdvancedView(
                        model: model,
                        endpoint: { [endpoint] in try endpoint() },
                        addCredential: { addingCredential = true },
                        editCredential: { editingCredential = $0 },
                        removeCredential: { removingCredential = $0 }
                    )
                } label: {
                    Label {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(L10n.text("诊断与高级设置"))
                            Text(L10n.text("访问资格、内置中继和原始连接状态"))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    } icon: {
                        Image(systemName: "waveform.path.ecg")
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .listStyle(.insetGrouped)
        .contentMargins(.horizontal, horizontalSizeClass == .regular ? 40 : 0)
        .navigationTitle(L10n.text("连接"))
        .navigationBarTitleDisplayMode(.inline)
        .task {
            guard observes else { return }
            await model.observe(endpoint)
        }
        .sheet(isPresented: $addingRelay) {
            MobileAddRelaySheet(
                existing: Set(model.network?.relayCandidates.map { RemoteNetworkSettingsModel.urlKey($0.url) } ?? [])
            ) { url, token in
                Task { await model.addRelay(url, token: token, endpoint: endpoint) }
            }
        }
        .sheet(isPresented: $addingCredential) {
            MobileCredentialSheet(url: nil) { url, token in
                Task { await model.setCredential(for: url, token: token, endpoint: endpoint) }
            }
        }
        .sheet(isPresented: Binding(
            get: { editingCredential != nil },
            set: { if !$0 { editingCredential = nil } }
        )) {
            if let url = editingCredential {
                MobileCredentialSheet(url: url) { _, token in
                    Task { await model.setCredential(for: url, token: token, endpoint: endpoint) }
                }
            }
        }
        .confirmationDialog(
            L10n.text("移除此中继？"),
            isPresented: Binding(get: { removingRelay != nil }, set: { if !$0 { removingRelay = nil } }),
            titleVisibility: .visible
        ) {
            Button(L10n.text("移除中继"), role: .destructive) {
                guard let url = removingRelay else { return }
                removingRelay = nil
                Task { await model.removeRelay(url, endpoint: endpoint) }
            }
            Button(L10n.text("取消"), role: .cancel) { removingRelay = nil }
        } message: {
            Text(L10n.text("移除后立即应用。已保存的访问令牌会继续保留，可在高级设置中单独移除。"))
        }
        .confirmationDialog(
            L10n.text("移除访问令牌？"),
            isPresented: Binding(get: { removingCredential != nil }, set: { if !$0 { removingCredential = nil } }),
            titleVisibility: .visible
        ) {
            Button(L10n.text("移除令牌"), role: .destructive) {
                guard let url = removingCredential else { return }
                removingCredential = nil
                Task { await model.removeCredential(for: url, endpoint: endpoint) }
            }
            Button(L10n.text("取消"), role: .cancel) { removingCredential = nil }
        } message: {
            Text(L10n.text("需要认证的中继之后可能无法访问。"))
        }
    }

    private var connectionSection: some View {
        Section {
            Label {
                HStack(alignment: .firstTextBaseline) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(L10n.text("自动连接"))
                        Text(connectionDetail)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    Spacer(minLength: 12)
                    Text(connectionStatus)
                        .font(.callout)
                        .foregroundStyle(connectionColor)
                }
            } icon: {
                Image(systemName: connectionImage)
                    .foregroundStyle(connectionColor)
            }
            if let failure = model.failure {
                Text(failure)
                    .font(.callout)
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
            }
            if model.network?.phase == .failed {
                Button(L10n.text("重试已保存的设置")) {
                    Task { await model.retry(endpoint) }
                }
                .disabled(model.busy)
            }
        }
    }

    private var relaySection: some View {
        Section {
            if let candidates = model.network?.relayCandidates {
                ForEach(candidates, id: \.url) { candidate in
                    MobileRelayCandidateRow(
                        candidate: candidate,
                        editCredential: { editingCredential = candidate.url },
                        removeCredential: { removingCredential = candidate.url },
                        removeRelay: { removingRelay = candidate.source == .added ? candidate.url : nil }
                    )
                    .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                        if candidate.source == .added {
                            Button(L10n.text("移除"), role: .destructive) { removingRelay = candidate.url }
                        }
                    }
                }
            } else {
                HStack {
                    ProgressView()
                    Text(L10n.text("正在读取中继…")).foregroundStyle(.secondary)
                }
            }
            Button {
                addingRelay = true
            } label: {
                Label(L10n.text("添加中继"), systemImage: "plus")
            }
            .disabled(model.busy || model.network?.saved == nil)
            if model.network?.saved?.relay.builtIn == false {
                Button(L10n.text("启用 Velune 内置中继")) {
                    Task { await model.setBuiltIn(true, endpoint: endpoint) }
                }
                .disabled(model.busy)
            }
        } header: {
            Text(L10n.text("中继"))
        } footer: {
            Text(L10n.text("优先直连，需要时从这些中继中自动选择。"))
        }
    }

    private var enabledRelayCount: Int {
        model.network?.relayCandidates.filter(\.enabled).count ?? 0
    }

    private var connectionDetail: String {
        enabledRelayCount == 0 ? L10n.text("优先直连，目前未启用中继") : L10n.text("优先直连，需要时自动选择中继")
    }

    private var connectionStatus: String {
        guard let state = model.network, let saved = state.saved else { return L10n.text("正在读取") }
        switch state.phase {
        case .unapplied: return L10n.text("等待应用")
        case .applying: return L10n.text("正在应用")
        case .failed: return L10n.text("需要处理")
        case .applied: return state.appliedRevision == saved.revision ? L10n.text("已生效") : L10n.text("等待应用")
        }
    }

    private var connectionImage: String {
        if model.network?.phase == .failed { return "exclamationmark.triangle.fill" }
        if model.network?.phase == .applying || model.network?.phase == .unapplied { return "arrow.triangle.2.circlepath" }
        return "checkmark.circle.fill"
    }

    private var connectionColor: Color {
        model.network?.phase == .failed ? .red : .secondary
    }
}

private struct MobileRelayCandidateRow: View {
    let candidate: RelayCandidateStatus
    let editCredential: () -> Void
    let removeCredential: () -> Void
    let removeRelay: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: candidate.source == .builtIn ? "shippingbox" : "server.rack")
                .foregroundStyle(.secondary)
                .frame(width: 22)
            VStack(alignment: .leading, spacing: 3) {
                Text(candidate.url)
                    .font(.callout)
                    .lineLimit(2)
                    .textSelection(.enabled)
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer(minLength: 8)
            Text(status)
                .font(.caption)
                .foregroundStyle(statusColor)
                .fixedSize()
            Menu {
                Button(candidate.credentialConfigured ? L10n.text("更换访问令牌") : L10n.text("设置访问令牌"), action: editCredential)
                if candidate.credentialConfigured {
                    Button(L10n.text("移除访问令牌"), role: .destructive, action: removeCredential)
                }
                if candidate.source == .added {
                    Divider()
                    Button(L10n.text("移除中继"), role: .destructive, action: removeRelay)
                }
            } label: {
                Image(systemName: "ellipsis")
                    .frame(width: 28, height: 28)
            }
            .accessibilityLabel(L10n.text("更多中继操作"))
        }
        .padding(.vertical, 3)
    }

    private var detail: String {
        let source = candidate.source == .builtIn ? L10n.text("Velune 内置") : L10n.text("用户添加")
        return candidate.credentialConfigured ? L10n.text("{value}，令牌已保存", source) : source
    }

    private var status: String {
        guard candidate.enabled else { return L10n.text("未启用") }
        switch candidate.reachability {
        case .unknown: return L10n.text("已启用")
        case .connecting: return L10n.text("连接中")
        case .reachable: return L10n.text("可达")
        case .unavailable: return L10n.text("无法连接")
        case .authenticationDenied: return L10n.text("认证失败")
        }
    }

    private var statusColor: Color {
        candidate.enabled && (candidate.reachability == .unavailable || candidate.reachability == .authenticationDenied) ? .red : .secondary
    }
}

private struct RemoteNetworkAdvancedView: View {
    @ObservedObject var model: RemoteNetworkSettingsModel
    let endpoint: @Sendable () throws -> VeluneRemoteEndpoint
    let addCredential: () -> Void
    let editCredential: (String) -> Void
    let removeCredential: (String) -> Void

    var body: some View {
        List {
            if let state = model.network, let saved = state.saved {
                Section(L10n.text("应用")) {
                    LabeledContent(L10n.text("状态"), value: phaseText(state))
                    LabeledContent(L10n.text("配置修订"), value: String(saved.revision))
                    Toggle(L10n.text("Velune 内置中继"), isOn: Binding(
                        get: { saved.relay.builtIn },
                        set: { enabled in Task { await model.setBuiltIn(enabled, endpoint: endpoint) } }
                    ))
                    .disabled(model.busy || cannotDisableBuiltIn(saved))
                }
            }

            Section {
                ForEach(otherCredentials, id: \.url) { credential in
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(credential.url).lineLimit(2).textSelection(.enabled)
                            Text(L10n.text("令牌已保存")).font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Menu {
                            Button(L10n.text("更换令牌")) { editCredential(credential.url) }
                            Button(L10n.text("移除令牌"), role: .destructive) { removeCredential(credential.url) }
                        } label: {
                            Image(systemName: "ellipsis")
                                .frame(width: 28, height: 28)
                        }
                    }
                }
                Button {
                    addCredential()
                } label: {
                    Label(L10n.text("添加访问资格"), systemImage: "plus")
                }
                .disabled(model.busy)
            } header: {
                Text(L10n.text("其它中继的访问资格"))
            } footer: {
                Text(L10n.text("连接使用受限中继的设备时可能需要。令牌只保存在这台设备上，不随邀请发送。"))
            }

            Section(L10n.text("连接诊断")) {
                ForEach(Array((model.network?.facilities ?? []).enumerated()), id: \.offset) { _, facility in
                    LabeledContent {
                        Text(reachabilityText(facility.reachability))
                    } label: {
                        Text(facility.kind == .homeRelay ? L10n.text("中继") : L10n.text("地址查找"))
                        Text(facility.url)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                            .textSelection(.enabled)
                    }
                }
                Button(L10n.text("重新读取")) {
                    Task { await model.load(endpoint) }
                }
                .disabled(model.busy)
            }
        }
        .listStyle(.insetGrouped)
        .navigationTitle(L10n.text("高级设置"))
        .navigationBarTitleDisplayMode(.inline)
    }

    private var otherCredentials: [RelayCredentialSummary] {
        let candidates = Set(model.network?.relayCandidates.map { RemoteNetworkSettingsModel.urlKey($0.url) } ?? [])
        return model.network?.saved?.credentials.filter {
            $0.configured && !candidates.contains(RemoteNetworkSettingsModel.urlKey($0.url))
        } ?? []
    }

    private func cannotDisableBuiltIn(_ saved: NetworkSettingsSummary) -> Bool {
        saved.pathPolicy == .relayOnly && saved.relay.urls.isEmpty
    }

    private func phaseText(_ state: NetworkState) -> String {
        switch state.phase {
        case .unapplied: return L10n.text("尚未应用")
        case .applying: return L10n.text("正在应用")
        case .applied: return state.appliedRevision == state.saved?.revision ? L10n.text("已应用") : L10n.text("等待应用")
        case .failed: return L10n.text("应用失败，设置仍已保存")
        }
    }

    private func reachabilityText(_ reachability: FacilityReachability) -> String {
        switch reachability {
        case .unknown: return L10n.text("尚未取得结果")
        case .connecting: return L10n.text("正在连接")
        case .reachable: return L10n.text("可达")
        case .unavailable: return L10n.text("无法连接")
        case .authenticationDenied: return L10n.text("认证被拒绝")
        }
    }
}

private struct MobileAddRelaySheet: View {
    let existing: Set<String>
    let add: (String, String) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var url = ""
    @State private var token = ""

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField(L10n.text("服务器地址"), text: $url, prompt: Text("https://relay.example.com"))
                        .textContentType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    SecureField(L10n.text("访问令牌（可选）"), text: $token)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                } footer: {
                    Text(L10n.text("添加后立即应用。系统只在需要时使用它，令牌仅保存在这台设备上。"))
                }
                if let validation {
                    Section { Text(validation).foregroundStyle(.red) }
                }
            }
            .navigationTitle(L10n.text("添加中继"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(L10n.text("取消")) { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L10n.text("添加")) { add(url, token); dismiss() }.disabled(validation != nil)
                }
            }
        }
        .presentationDetents([.medium])
    }

    private var validation: String? {
        guard RemoteNetworkSettingsModel.validURL(url) else { return L10n.text("请输入 HTTP 或 HTTPS 服务器根地址。") }
        if existing.contains(RemoteNetworkSettingsModel.urlKey(url)) { return L10n.text("这台中继已经在列表中。") }
        if !token.isEmpty && !RemoteNetworkSettingsModel.validToken(token, for: url) {
            return L10n.text("令牌不能包含空格，且非本机地址需使用 HTTPS。")
        }
        return nil
    }
}

private struct MobileCredentialSheet: View {
    let url: String?
    let save: (String, String) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var enteredURL = ""
    @State private var token = ""

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    if let url {
                        LabeledContent(L10n.text("服务器"), value: url)
                    } else {
                        TextField(L10n.text("服务器地址"), text: $enteredURL, prompt: Text("https://relay.example.com"))
                            .textContentType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    }
                    SecureField(url == nil ? L10n.text("访问令牌") : L10n.text("新访问令牌"), text: $token)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                } footer: {
                    Text(url == nil
                         ? L10n.text("这份资格用于访问其它设备使用的受限中继，不会把该服务器加入本机候选。")
                         : L10n.text("已有令牌不会回显；保存后由新令牌替换。"))
                }
            }
            .navigationTitle(url == nil ? L10n.text("添加访问资格") : L10n.text("更换访问令牌"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(L10n.text("取消")) { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L10n.text("保存")) {
                        let value = url ?? enteredURL
                        save(value, token)
                        dismiss()
                    }
                    .disabled(!valid)
                }
            }
        }
        .presentationDetents([.medium])
    }

    private var valid: Bool {
        let value = url ?? enteredURL
        return RemoteNetworkSettingsModel.validURL(value) && RemoteNetworkSettingsModel.validToken(token, for: value)
    }
}
#endif
