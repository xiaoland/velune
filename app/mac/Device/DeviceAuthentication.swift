import Combine
import Foundation
import AppKit
import VeluneBindings

extension DeviceStore {
    func startAuthentication(_ providerID: String) {
        guard !isPreview else { presentOperationNotice(L10n.text("预览不会启动认证")); return }
        let gatewayID = gateway.id
        enqueue(.startLogin, { try $0.authenticationStart(gatewayID: gatewayID, providerID: providerID) }) { [weak self] data in
            self?.authentication.present(data, gatewayID: gatewayID, providerID: providerID)
        }
    }
    func answerAuthentication(id: String, value: String) {
        enqueue(.answerLogin, { try $0.authenticationReply(promptID: id, value: value) }) { [weak self] in self?.authentication.applyAnswer($0) }
    }
    func cancelAuthentication() {
        enqueue(.cancelLogin, { try $0.authenticationCancel() }) { [weak self] in self?.authentication.applyAuthentication($0) }
    }
    func inspectAuthentication(_ providerID: String) {
        guard !isPreview else { presentOperationNotice(L10n.text("预览不会检查登录")); return }
        let gatewayID = gateway.id
        enqueue(.inspectLogin, { _ = try $0.authenticationInspect(gatewayID: gatewayID, providerID: providerID); return try $0.list() }) { [weak self] in
            guard let self else { return }
            self.problemLog.reconcileListProblems($0)
            self.clearActivityProblem("configuration-list")
            self.applyList($0)
            if let provider = self.providers.first(where: { $0.id == providerID }), !provider.composition.usesACPSubscription {
                self.readProviderQuotas([providerID], refresh: true)
            }
        }
    }
    func logoutAuthentication(_ providerID: String) {
        guard !isPreview else { presentOperationNotice(L10n.text("预览不会退出登录")); return }
        let gatewayID = gateway.id
        enqueue(.logout, { try $0.authenticationLogout(gatewayID: gatewayID, providerID: providerID) }) { [weak self] in
            self?.applyGatewayUpdate($0)
        }
    }
    // MARK: - Runtime authentication

    func inspectRuntimeAuthentication(_ runtimeID: String, completion: @escaping (Result<RuntimeAuthenticationStatus, Error>) -> Void) {
        runRequest({ try $0.runtimeAuthenticationInspect(runtimeID: runtimeID) }, completion: completion)
    }

    func startRuntimeAuthentication(_ runtimeID: String, completion: @escaping (Result<RuntimeAuthenticationProgress, Error>) -> Void) {
        guard !isPreview else {
            return completion(.failure(TransportError.rejected(L10n.text("预览不会启动代理登录"))))
        }
        request(.runtimeLogin, failures: .recordOnly, { try $0.runtimeAuthenticationStart(runtimeID: runtimeID) }) { [self] result in
            applyAuthenticationProgress(result)
            completion(result)
        }
    }

    func pollRuntimeAuthentication(_ runtimeID: String) async throws -> RuntimeAuthenticationProgress {
        let result: Result<RuntimeAuthenticationProgress, Error> = await withCheckedContinuation { continuation in
            runRequest({ try $0.runtimeAuthenticationPoll(runtimeID: runtimeID) }) { continuation.resume(returning: $0) }
        }
        applyAuthenticationProgress(result)
        return try result.get()
    }

    private func applyAuthenticationProgress(_ result: Result<RuntimeAuthenticationProgress, Error>) {
        guard case .success(let progress) = result, progress.completed, progress.authenticated else { return }
        authenticationChanged()
    }

    func cancelRuntimeAuthentication(_ runtimeID: String, completion: @escaping (Result<Void, Error>) -> Void) {
        runRequest({ try $0.runtimeAuthenticationCancel(runtimeID: runtimeID) }, completion: completion)
    }

    func logoutRuntimeAuthentication(_ runtimeID: String, completion: @escaping (Result<RuntimeAuthenticationStatus, Error>) -> Void) {
        guard !isPreview else {
            return completion(.failure(TransportError.rejected(L10n.text("预览不会退出代理登录"))))
        }
        request(.runtimeLogout, failures: .recordOnly, { try $0.runtimeAuthenticationLogout(runtimeID: runtimeID) }) { [self] result in
            if case .success = result {
                authenticationChanged()
            }
            completion(result)
        }
    }
}
