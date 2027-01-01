import Combine
import Foundation
#if canImport(VeluneBindings)
import VeluneBindings
#endif

@MainActor final class RemoteNetworkSettingsModel: ObservableObject {
    @Published private(set) var network: NetworkState?
    @Published private(set) var failure: String?
    @Published private(set) var busy = false

    private struct SavedButUnapplied: Error { let state: NetworkState }
    private enum CredentialChange {
        case none
        case set(url: String, token: String)
        case remove(url: String)
    }

    nonisolated static func urlKey(_ value: String) -> String {
        let value = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard var url = URLComponents(string: value) else { return value }
        url.scheme = url.scheme?.lowercased()
        url.host = url.host?.lowercased()
        if (url.scheme == "https" && url.port == 443) || (url.scheme == "http" && url.port == 80) { url.port = nil }
        if url.path.isEmpty { url.path = "/" }
        return url.string ?? value
    }

    nonisolated static func validURL(_ value: String) -> Bool {
        let value = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.contains(where: \.isWhitespace), let url = URLComponents(string: value),
              ["http", "https"].contains(url.scheme?.lowercased() ?? ""), let host = url.host, !host.isEmpty,
              url.user == nil, url.password == nil, url.query == nil, url.fragment == nil,
              url.path.isEmpty || url.path == "/" else { return false }
        return url.url != nil
    }

    nonisolated static func validToken(_ token: String, for value: String) -> Bool {
        guard !token.isEmpty, token.utf8.count <= 8192,
              token.utf8.allSatisfy({ $0 >= 33 && $0 <= 126 }),
              let url = URLComponents(string: urlKey(value)) else { return false }
        let host = url.host?.trimmingCharacters(in: CharacterSet(charactersIn: "[]")) ?? ""
        let octets = host.split(separator: ".", omittingEmptySubsequences: false).compactMap { Int($0) }
        let loopback = host == "::1" || (octets.count == 4 && octets[0] == 127 && octets.allSatisfy { (0...255).contains($0) })
        return url.scheme == "https" || loopback
    }

    #if os(iOS)
    private var operation = 0

    func observe(_ endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint) async {
        if network == nil { await load(endpoint) }
        while !Task.isCancelled {
            if let observer = try? endpoint().observeState() {
                await withTaskCancellationHandler {
                    while !Task.isCancelled {
                        let result = await Task.detached { Result { try observer.nextChange() } }.value
                        guard !Task.isCancelled, case .success(let state) = result else { return }
                        receive(state.network)
                    }
                } onCancel: { observer.cancel() }
            }
            do { try await Task.sleep(for: .seconds(1)) } catch { return }
        }
    }
    #endif

    func receive(_ state: NetworkState) {
        if let revision = network?.saved?.revision, (state.saved?.revision ?? 0) < revision { return }
        if network != state { network = state }
    }

    func load(_ endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint) async {
        await perform { try endpoint().readNetworkState() } success: { state in
            guard state.saved != nil else {
                self.failure = L10n.text("本机连接设置尚未就绪，请稍后重试。")
                return
            }
            self.receive(state)
        }
    }

    func addRelay(_ value: String, token: String, endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint) async {
        guard let saved = network?.saved else { return }
        let url = Self.urlKey(value)
        var relay = saved.relay
        relay.urls.append(url)
        await apply(relay: relay, credential: token.isEmpty ? .none : .set(url: url, token: token), endpoint: endpoint)
    }

    func removeRelay(_ value: String, endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint) async {
        guard let saved = network?.saved else { return }
        let url = Self.urlKey(value)
        var relay = saved.relay
        relay.urls.removeAll { Self.urlKey($0) == url }
        await apply(relay: relay, credential: .none, endpoint: endpoint)
    }

    func setBuiltIn(_ enabled: Bool, endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint) async {
        guard let saved = network?.saved else { return }
        var relay = saved.relay
        relay.builtIn = enabled
        await apply(relay: relay, credential: .none, endpoint: endpoint)
    }

    func setCredential(for value: String, token: String, endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint) async {
        guard let saved = network?.saved else { return }
        let url = Self.urlKey(value)
        await apply(relay: saved.relay, credential: .set(url: url, token: token), endpoint: endpoint)
    }

    func removeCredential(for value: String, endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint) async {
        guard let saved = network?.saved else { return }
        await apply(relay: saved.relay, credential: .remove(url: Self.urlKey(value)), endpoint: endpoint)
    }

    func retry(_ endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint) async {
        await perform { try endpoint().retryNetwork() } success: { self.receive($0) }
    }

    private func apply(
        relay: RelayConfig,
        credential change: CredentialChange,
        endpoint: @escaping @Sendable () throws -> VeluneRemoteEndpoint
    ) async {
        guard let saved = network?.saved else { return }
        var edits = saved.credentials.filter(\.configured).map {
            RelayCredentialEdit(url: Self.urlKey($0.url), credential: .keep)
        }
        switch change {
        case .none: break
        case .set(let url, let token):
            edits.removeAll { Self.urlKey($0.url) == url }
            edits.append(RelayCredentialEdit(url: url, credential: .set(value: token)))
        case .remove(let url):
            edits.removeAll { Self.urlKey($0.url) == url }
        }
        let credentialEdits = edits
        let expectedCredentialURLs = Set(edits.map { Self.urlKey($0.url) })
        await perform {
            do {
                return try endpoint().applyRelaySettings(
                    expectedRevision: saved.revision,
                    relay: relay,
                    credentials: credentialEdits
                )
            } catch {
                switch error {
                case BindingError.Diagnostic(_, "configuration_conflict", "remote", _, _, _, _):
                    throw error
                default: break
                }
                if let state = try? endpoint().readNetworkState(), let current = state.saved,
                   state.phase == .failed, current.revision > saved.revision, current.relay == relay,
                   Set(current.credentials.filter(\.configured).map { Self.urlKey($0.url) }) == expectedCredentialURLs {
                    throw SavedButUnapplied(state: state)
                }
                throw error
            }
        } success: { self.receive($0) }
    }

    private func perform(_ work: @escaping @Sendable () throws -> NetworkState, success: (NetworkState) -> Void) async {
        guard !busy else { return }
        busy = true
        failure = nil
        #if os(iOS)
        operation += 1
        #endif
        let result = await Task.detached { Result { try work() } }.value
        switch result {
        case .success(let state): success(state)
        case .failure(let saved as SavedButUnapplied):
            receive(saved.state)
            failure = L10n.text("设置已保存，但应用失败。可以重试，设备是否连通仍以设备列表为准。")
        case .failure(let error):
            failure = L10n.text("操作未完成。{value}", ClientTelemetry.message(error))
        }
        busy = false
    }
}

#if VELUNE_DEV_CHECKS || DEBUG
extension RemoteNetworkSettingsModel {
    func installForCheck(_ state: NetworkState) { network = state }
}
#endif
