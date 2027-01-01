#if DEBUG
import SwiftUI
import VisionKit
import AVFoundation

@MainActor
struct DevicesView: View {
    @ObservedObject var windowStore: WindowStore
    @Environment(\.dismiss) private var dismiss
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @StateObject private var networkSettings: RemoteNetworkSettingsModel
    private let observesNetwork: Bool
    private let lists: DeviceLists?
    @State private var adding = false
    @State private var forgetting: DeviceContact?
    @State private var revoking: DeviceMember?

    init(windowStore: WindowStore, lists: DeviceLists? = nil) {
        self.windowStore = windowStore
        self.lists = lists
        _networkSettings = StateObject(wrappedValue: RemoteNetworkSettingsModel())
        observesNetwork = true
    }

    init(windowStore: WindowStore, networkSettings: RemoteNetworkSettingsModel, observesNetwork: Bool) {
        self.windowStore = windowStore
        self.lists = nil
        _networkSettings = StateObject(wrappedValue: networkSettings)
        self.observesNetwork = observesNetwork
    }

    var body: some View {
        NavigationStack {
            List {
                LocalPairingSection(windowStore: windowStore)
                Section(L10n.text("信任组")) {
                    ForEach(windowStore.directory.trustedMembers, id: \.peerId) { member in
                        memberRow(member)
                    }
                    Button(L10n.text("添加设备")) { adding = true }.disabled(windowStore.directory.state == nil)
                }
                if let lists {
                    DeviceExecutableSettings(lists: lists)
                }
                Section(L10n.text("连接")) {
                    NavigationLink {
                        RemoteNetworkSettingsView(
                            model: networkSettings,
                            endpoint: { try RemoteService.shared.resources.endpoint() }
                        )
                    } label: {
                        Label {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(L10n.text("自动连接"))
                                Text(connectionSummary).font(.caption).foregroundStyle(.secondary)
                            }
                        } icon: {
                            Image(systemName: connectionSymbol).foregroundStyle(.secondary)
                        }
                    }
                }
                Section {
                    Picker(selection: Binding(get: { L10n.language }, set: { L10n.select($0) })) {
                        ForEach(InterfaceLanguage.allCases, id: \.self) { language in
                            Text(language.title).tag(language)
                        }
                    } label: {
                        Label(L10n.text("界面语言"), systemImage: "globe")
                    }
                    NavigationLink(L10n.text("遥测")) {
                        TelemetrySettingsView(directory: windowStore.directory, coordinator: { try RemoteService.shared.resources.telemetry() }, remote: { try RemoteService.shared.resources.endpoint() })
                            .navigationTitle(L10n.text("遥测"))
                    }
                    NavigationLink(L10n.text("关于与开源许可")) { AboutView() }
                }
            }
            .listStyle(.insetGrouped)
            .contentMargins(.horizontal, horizontalSizeClass == .regular ? 40 : 0)
            .navigationTitle(L10n.text("设备"))
            .toolbar {
                ProblemsButton()
                Button { adding = true } label: { Label(L10n.text("添加设备"), systemImage: "plus") }.disabled(windowStore.directory.state == nil)
            }
            .refreshable { await windowStore.directory.refresh() }
            .sheet(isPresented: $adding) { AddDeviceView(windowStore: windowStore) }
            .confirmationDialog(L10n.text("在本机撤销对「{value}」的信任？", revoking.map { windowStore.directory.trustedName($0.peerId) } ?? ""),
                                isPresented: Binding(get: { revoking != nil }, set: { if !$0 { revoking = nil } }),
                                titleVisibility: .visible, presenting: revoking) { member in
                Button(L10n.text("撤销信任"), role: .destructive) {
                    windowStore.perform { try await $0.revoke(member.peerId) }
                }
            } message: { _ in Text(L10n.text("这台设备将无法再控制本机。其他设备之间的信任关系不变。")) }
            .confirmationDialog(L10n.text("移除这台设备？"), isPresented: Binding(get: { forgetting != nil }, set: { if !$0 { forgetting = nil } }), titleVisibility: .visible) {
                Button(L10n.text("移除"), role: .destructive) {
                    if let contact = forgetting { windowStore.perform { try await $0.forget(contact.peerId) } }
                    forgetting = nil
                }
            } message: { Text(L10n.text("将移除本机记录并在本机撤销信任。其他设备之间的信任关系不变。")) }
            .task {
                guard observesNetwork else { return }
                await networkSettings.observe { try RemoteService.shared.resources.endpoint() }
            }
        }
    }

    private func memberRow(_ member: DeviceMember) -> some View {
        let name = windowStore.directory.trustedName(member.peerId)
        let contact = windowStore.directory.state?.contacts.first { $0.peerId == member.peerId }
        return HStack(spacing: 12) {
            if let contact, case .confirmed = contact.confirmation, contact.hostsSessions {
                Button { windowStore.filter = contact.peerId; dismiss() } label: {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(name)
                        Text(windowStore.directory.status(member.peerId)).font(.caption).foregroundStyle(.secondary)
                        if let summary = requestSummary(member.peerId) {
                            Text(summary).font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
                .buttonStyle(.plain)
                .disabled(contact.paused)
            } else {
                Text(name)
            }
            Spacer()
            if let contact, case .confirmed = contact.confirmation {
                Toggle(L10n.text("启用 {value}", name), isOn: Binding(get: { !contact.paused }, set: { enabled in
                    windowStore.perform { client in
                        try await client.service { try $0.setDeviceEnabled(peerId: contact.peerId, enabled: enabled) }
                    }
                })).labelsHidden()
            }
            Menu {
                Button(L10n.text("在本机撤销信任…"), role: .destructive) { revoking = member }
                if let contact { Button(L10n.text("移除"), role: .destructive) { forgetting = contact } }
            } label: { Image(systemName: "ellipsis.circle") }
            .accessibilityLabel(L10n.text("更多设备操作，{value}", name))
        }
        .padding(.vertical, 6)
        .swipeActions {
            if let contact { Button(L10n.text("移除"), role: .destructive) { forgetting = contact } }
            else { Button(L10n.text("撤销信任"), role: .destructive) { revoking = member } }
        }
    }

    private var connectionSummary: String {
        guard let network = networkSettings.network else { return L10n.text("优先直连，需要时自动选择中继") }
        if network.phase == .failed { return L10n.text("设置需要处理") }
        let enabled = network.relayCandidates.filter(\.enabled)
        if enabled.isEmpty { return L10n.text("优先直连，目前未启用中继") }
        if enabled.contains(where: { $0.reachability == .reachable }) { return L10n.text("自动连接，中继可达") }
        return L10n.text("自动连接，{value} 台中继已启用", String(enabled.count))
    }

    private var connectionSymbol: String {
        networkSettings.network?.phase == .failed ? "exclamationmark.triangle" : "network"
    }

    private func requestSummary(_ peer: String) -> String? {
        let requests = windowStore.directory.state?.pending.filter { $0.peerId == peer } ?? []
        let completed = requests.filter { $0.status == .completed }.count
        let failed = requests.filter { $0.status == .businessFailed }.count
        let unresolved = requests.count - completed - failed
        let parts = [
            completed > 0 ? L10n.text("恢复确认 {value} 项已完成", String(completed)) : nil,
            failed > 0 ? L10n.text("恢复确认 {value} 项失败", String(failed)) : nil,
            unresolved > 0 ? L10n.text("{value} 项待确认", String(unresolved)) : nil,
        ].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: L10n.text("，"))
    }
}

private struct LocalPairingSection: View {
    @ObservedObject var windowStore: WindowStore
    @State private var invitation: BindingRemoteInvitation?
    @State private var copied = false
    @State private var busy = false
    @State private var failure: String?

    private var incoming: [PairingStatus] {
        windowStore.directory.state?.incomingPairings.filter { $0.phase == .awaitingApproval } ?? []
    }

    var body: some View {
        Section(L10n.text("本机")) {
            let enabled = windowStore.directory.state?.controlIngress == true
            Toggle(L10n.text("允许其他设备控制本机"), isOn: Binding(get: { enabled }, set: { value in
                run { try $0.setControlIngress(enabled: value); return nil }
            }))
            if enabled {
                Text(trustExplanation).font(.callout).foregroundStyle(.secondary)
                ForEach(incoming, id: \.attemptId) { pairing in
                    Text(L10n.text("「{value}」请求配对", pairing.name))
                    if let code = pairing.verificationCode {
                        Text("\(code.prefix(4)) \(code.suffix(4))").font(.title.monospaced()).textSelection(.enabled)
                    }
                    HStack {
                        Button(L10n.text("核对一致，允许")) {
                            run { _ = try $0.approvePairing(attemptId: pairing.attemptId, expectedPeerId: pairing.peerId); return nil }
                        }.disabled(pairing.verificationCode?.isEmpty != false)
                        Spacer()
                        Button(L10n.text("拒绝"), role: .destructive) {
                            run { _ = try $0.rejectPairing(attemptId: pairing.attemptId, expectedPeerId: pairing.peerId); return nil }
                        }
                    }.buttonStyle(.borderless)
                }
                if let invitation {
                    HStack {
                        Button(copied ? L10n.text("已复制") : L10n.text("复制邀请")) {
                            UIPasteboard.general.string = invitation.encoded
                            copied = true
                        }
                        Spacer()
                        ShareLink(L10n.text("分享邀请"), item: invitation.encoded)
                    }.buttonStyle(.borderless)
                    Button(L10n.text("完成")) { self.invitation = nil }
                }
            } else {
                Text(L10n.text("关闭后，其他设备无法控制本机，也无法与本机配对。")).font(.callout).foregroundStyle(.secondary)
            }
            if invitation == nil && incoming.isEmpty {
                Button(L10n.text("生成邀请")) {
                    copied = false
                    run { try $0.createInvitation(lifetimeSeconds: 300) }
                }.disabled(!enabled)
            }
            if let failure { FailureView(text: failure) }
        }
        .disabled(busy || windowStore.directory.state == nil)
        .onChange(of: windowStore.directory.state?.controlIngress) { _, enabled in if enabled != true { invitation = nil } }
        .onChange(of: incoming) { _, pairings in if !pairings.isEmpty { invitation = nil } }
        .task(id: invitation?.encoded) {
            guard let invitation else { return }
            let remaining = TimeInterval(invitation.expiresAtUnixSeconds) - Date().timeIntervalSince1970
            do { try await Task.sleep(for: .seconds(max(0, remaining))) } catch { return }
            self.invitation = nil
        }
    }

    private func run(_ action: @escaping (VeluneRemoteEndpoint) throws -> BindingRemoteInvitation?) {
        busy = true
        failure = nil
        Task {
            defer { busy = false }
            do {
                let created = try await windowStore.client.service(action)
                await windowStore.directory.refresh()
                invitation = incoming.isEmpty && windowStore.directory.state?.controlIngress == true ? created : nil
            } catch { failure = mobileError(error) }
        }
    }
}

private struct AddDeviceView: View {
    @ObservedObject var windowStore: WindowStore
    @Environment(\.dismiss) private var dismiss
    @State private var offer = ""
    @State private var decoded: BindingPairingOfferInfo?
    @State private var pairingPeer: String?
    @State private var failure: String?
    @State private var busy = false
    @State private var scanning = false
    private var pairing: PairingStatus? { windowStore.directory.state?.outgoingPairings.first { $0.peerId == pairingPeer } }
    var body: some View {
        NavigationStack {
            Form {
                if let failure { FailureView(text: failure) }
                if let pairing {
                    Section(pairing.name) {
                        if let code = pairing.verificationCode {
                            Text("\(code.prefix(4)) \(code.suffix(4))").font(.largeTitle.monospaced()).textSelection(.enabled)
                            Text(L10n.text("核对两端数字，并在发出邀请的设备上允许配对。"))
                        }
                        Text(pairingStatus(pairing.phase))
                        if pairing.phase == .rejected || pairing.phase == .expired || pairing.phase == .disconnected {
                            Button(L10n.text("重新输入邀请")) { pairingPeer = nil; decoded = nil }
                        }
                    }
                } else {
                    Section {
                        TextField(L10n.text("粘贴设备邀请"), text: $offer, axis: .vertical).lineLimit(3...6).textInputAutocapitalization(.never).autocorrectionDisabled()
                            .onChange(of: offer) { _, _ in decoded = nil }
                        PasteButton(payloadType: String.self) { offer = $0.first ?? "" }
                        Button(L10n.text("扫描二维码"), systemImage: "qrcode.viewfinder") {
                            Task {
                                if await AVCaptureDevice.requestAccess(for: .video), DataScannerViewController.isSupported, DataScannerViewController.isAvailable { scanning = true }
                                else { failure = L10n.text("无法使用相机，请在系统设置允许相机访问，或粘贴邀请。") }
                            }
                        }
                        Text(L10n.text("如果对方使用需要认证的中继，请先在本机“连接设置”添加对应访问令牌；邀请不包含中继令牌。"))
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    if let decoded {
                        Section(L10n.text("连接设备")) {
                            Text(decoded.name)
                            Text(trustExplanation)
                            Button(L10n.text("连接")) { begin() }.disabled(busy)
                        }
                    } else {
                        Button(L10n.text("读取邀请")) {
                            do { decoded = try decodeRemoteOffer(encoded: offer.trimmingCharacters(in: .whitespacesAndNewlines)); failure = nil }
                            catch { failure = mobileError(error) }
                        }.disabled(offer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }
            }.navigationTitle(L10n.text("添加设备")).toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(L10n.text("取消")) {
                    if let pairingPeer { windowStore.perform { client in _ = try await client.service { try $0.cancelPairing(peerId: pairingPeer) } } }
                    dismiss()
                } }
            }
            .interactiveDismissDisabled(pairingPeer != nil)
            .sheet(isPresented: $scanning) {
                NavigationStack {
                    QRScanner { offer = $0; scanning = false }.ignoresSafeArea(edges: .bottom)
                        .navigationTitle(L10n.text("扫描邀请")).toolbar { Button(L10n.text("取消")) { scanning = false } }
                }
            }
            .onChange(of: pairing?.phase) { _, phase in
                if phase == .granted { dismiss() }
            }
        }
    }
    private func begin() {
        busy = true
        let encoded = offer.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            defer { busy = false }
            do {
                let pairing = try await windowStore.client.service { try $0.beginPairing(encoded: encoded) }
                pairingPeer = pairing.peerId; offer = ""; decoded = nil
                await windowStore.directory.refresh()
            } catch { failure = mobileError(error) }
        }
    }
    private func pairingStatus(_ phase: PairingPhase) -> String {
        switch phase {
        case .awaitingReady: return L10n.text("正在连接")
        case .awaitingApproval: return L10n.text("等待来源设备允许")
        case .granted: return L10n.text("已配对")
        case .rejected: return L10n.text("对方已拒绝")
        case .expired: return L10n.text("邀请已过期")
        case .disconnected: return L10n.text("连接已断开")
        }
    }
}

private struct QRScanner: UIViewControllerRepresentable {
    let found: (String) -> Void
    func makeCoordinator() -> Coordinator { Coordinator(found: found) }
    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], qualityLevel: .balanced, recognizesMultipleItems: false, isGuidanceEnabled: true, isHighlightingEnabled: true)
        scanner.delegate = context.coordinator
        do { try scanner.startScanning() } catch { context.coordinator.error = mobileError(error) }
        return scanner
    }
    func updateUIViewController(_ controller: DataScannerViewController, context: Context) {
        if let error = context.coordinator.error {
            let alert = UIAlertController(title: L10n.text("无法扫描"), message: error, preferredStyle: .alert)
            alert.addAction(UIAlertAction(title: L10n.text("关闭"), style: .default))
            controller.present(alert, animated: true)
            context.coordinator.error = nil
        }
    }
    static func dismantleUIViewController(_ controller: DataScannerViewController, coordinator: Coordinator) { controller.stopScanning() }
    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let found: (String) -> Void
        var finished = false
        var error: String?
        init(found: @escaping (String) -> Void) { self.found = found }
        func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
            guard !finished else { return }
            for item in addedItems {
                if case .barcode(let code) = item, let value = code.payloadStringValue { finished = true; dataScanner.stopScanning(); found(value); return }
            }
        }
    }
}

private struct AboutView: View {
    @State private var licenses = ""
    @State private var projectLicense = ""
    private var version: String {
        Bundle.main.infoDictionary?["VeluneDisplayVersion"] as? String
            ?? Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String
            ?? ""
    }
    private var sourceArchiveURL: URL? {
        let tag = "v\(version)"
        return URL(string: "https://github.com/xiaoland/velune/releases/download/\(tag)/velune-\(tag)-source.tar.gz")
    }
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text("Velune \(version)").font(.title2)
                Text(L10n.text("iPad 与 iPhone 版"))
                Text(L10n.text("Velune 按 GNU AGPL-3.0-only 发布。对应源码归档可从 GitHub 获取。"))
                if let sourceArchiveURL {
                    Link(L10n.text("下载此版本对应源码"), destination: sourceArchiveURL)
                }
                Text(projectLicense).font(.caption).textSelection(.enabled)
                Text(licenses).font(.caption).textSelection(.enabled)
            }.padding()
        }.navigationTitle(L10n.text("关于与开源许可")).task {
            do {
                guard let licenseURL = Bundle.main.url(forResource: "project-license", withExtension: "txt") else { throw CocoaError(.fileNoSuchFile) }
                projectLicense = try String(contentsOf: licenseURL, encoding: .utf8)
                guard let url = Bundle.main.url(forResource: "rust-licenses", withExtension: "txt") else { throw CocoaError(.fileNoSuchFile) }
                licenses = try String(contentsOf: url, encoding: .utf8)
                if let swift = Bundle.main.url(forResource: "swift-licenses", withExtension: "txt") { licenses += "\n\n" + (try String(contentsOf: swift, encoding: .utf8)) }
            } catch { projectLicense = mobileError(error) }
        }
    }
}
#endif
