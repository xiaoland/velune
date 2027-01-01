import Combine
import Foundation
import AppKit
import VeluneBindings

@MainActor final class PublicModelCatalog: ObservableObject {
    typealias Read = (@escaping (Result<[CatalogModel], Error>) -> Void) -> Void

    @Published private(set) var models: [CatalogModel]?
    @Published private(set) var reading = false
    @Published private(set) var failure: String?

    func load(using read: Read) {
        guard !reading else { return }
        reading = true
        failure = nil
        read { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let models): self.models = models
            case .failure(let error): failure = L10n.diagnostic(error.localizedDescription)
            }
            reading = false
        }
    }
}

extension DeviceStore {
    func saveProvider(_ value: ProviderDraft, authenticationEdit: AuthenticationEdit, quotaAuthenticationEdit: QuotaAuthenticationEdit? = nil, editor: VeluneApplication? = nil, gatewayID: String? = nil, allowDuringAuthentication: Bool = false, onFailure: ((Error) -> Void)? = nil, onSaved: (() -> Void)? = nil) {
        guard allowDuringAuthentication || !authenticationRunning else {
            let error = TransportError.rejected(L10n.text("请先完成登录"))
            if let onFailure { onFailure(error) }
            else { recordProblem(error, source: L10n.text(Operation.saveProvider.rawValue)) }
            return
        }
        if isPreview {
#if VELUNE_DEV_CHECKS
            if let previewProviderSaveForCheck {
                previewProviderSaveForCheck(value) { [weak self] result in
                    switch result {
                    case .success: self?.savePreviewProvider(value); onSaved?()
                    case .failure(let error): onFailure?(error)
                    }
                }
                return
            }
#endif
            savePreviewProvider(value)
            onSaved?()
            return
        }
        let targetGateway = gatewayID ?? gateway.id
        request(.saveProvider, failures: onFailure == nil ? .present : .caller,
                { try $0.saveProvider(gatewayID: targetGateway, provider: value, authenticationEdit: authenticationEdit, quotaAuthenticationEdit: quotaAuthenticationEdit, editor: editor) }) { [weak self] result in
            switch result {
            case .success(let data): self?.applyGatewayUpdate(data); onSaved?()
            case .failure(let error): onFailure?(error)
            }
        }
    }
    func readProviderQuotas(_ providerIDs: [String], refresh: Bool = false) {
        quotaStore.read(providerIDs, refresh: refresh)
    }

    func setProviderEnabled(_ provider: ProviderSummary, _ enabled: Bool) {
        var draft = provider.configurationDraft
        draft.enabled = enabled
        saveProvider(draft, authenticationEdit: .keep, allowDuringAuthentication: true)
    }
    func readQuotaHistory(_ providerID: String, since: Date, completion: @escaping (Result<[QuotaHistorySample], Error>) -> Void) {
        if isPreview { return completion(.success([])) }
        let gatewayID = gateway.id
        runRequest({ try $0.providerQuotaHistory(gatewayID: gatewayID, providerID: providerID, since: since) }, completion: completion)
    }

    func clearQuotaHistory(_ providerID: String, completion: @escaping (Result<Void, Error>) -> Void) {
        if isPreview { return completion(.success(())) }
        let gatewayID = gateway.id
        request(.clearQuotas, { try $0.clearProviderQuotaHistory(gatewayID: gatewayID, providerID: providerID) }, completion: completion)
    }

    func readProviderAPIKey(_ providerID: String, completion: @escaping (Result<String, Error>) -> Void) {
        if isPreview { return completion(.failure(TransportError.rejected(L10n.text("预览不会读取 API key")))) }
        let gatewayID = gateway.id
        request(.readAPIKey, { try $0.readProviderAPIKey(gatewayID: gatewayID, providerID: providerID) }, completion: completion)
    }

    func readProviderAccount(_ providerID: String, refresh: Bool, completion: @escaping (Result<ProviderAccountStatus, Error>) -> Void) {
        if isPreview { return completion(.failure(TransportError.rejected(L10n.text("预览不读取账户；请在已配置的执行设备上查询。")))) }
        let gatewayID = gateway.id
        runRequest({ try $0.providerAccount(gatewayID: gatewayID, providerID: providerID, refresh: refresh) }, completion: completion)
    }

    func readProviderAnalytics(refresh: Bool, completion: @escaping (Result<ProviderAnalyticsReport, Error>) -> Void) {
        if isPreview { return completion(.failure(TransportError.rejected(L10n.text("预览不查询提供商报告；请在已配置的执行设备上查询。")))) }
        runRequest({ try $0.providerAnalytics(refresh: refresh) }, completion: completion)
    }

    func readProviderBilling(_ providerID: String, refresh: Bool, completion: @escaping (Result<ProviderBillingStatus, Error>) -> Void) {
        if isPreview { return completion(.failure(TransportError.rejected(L10n.text("预览不读取组织账单；请在已配置的执行设备上查询。")))) }
        let gatewayID = gateway.id
        runRequest({ try $0.providerBilling(gatewayID: gatewayID, providerID: providerID, refresh: refresh) }, completion: completion)
    }

    func saveProviderBilling(_ providerID: String, configuration: BillingConfiguration?, authenticationEdit: BillingAuthenticationEdit, confirmed: Bool, completion: @escaping (Result<ProviderBillingStatus, Error>) -> Void) {
        if isPreview { return completion(.failure(TransportError.rejected(L10n.text("预览不保存组织查询凭据。")))) }
        let gatewayID = gateway.id
        runRequest({
            try $0.saveProviderBilling(gatewayID: gatewayID, providerID: providerID, configuration: configuration,
                                       authenticationEdit: authenticationEdit, confirmed: confirmed)
        }, completion: completion)
    }

    func readSubscriptionModels(_ source: SubscriptionModelSource, completion: @escaping (Result<[VeluneBindings.SubscriptionModel], Error>) -> Void) {
        request(.subscriptionModels, failures: .recordOnly, { try $0.subscriptionModels(source) }, completion: completion)
    }

    func fetchPublicModelCatalog(completion: @escaping (Result<[CatalogModel], Error>) -> Void) {
        if isPreview { return completion(.failure(TransportError.rejected(L10n.text("公开目录暂不可用。")))) }
        request(.publicModels, failures: .recordOnly, { try $0.publicModelCatalog() }) { result in
            completion(result.map { models in
                models.map {
                    CatalogModel(sourceProviderID: $0.sourceProviderId, sourceProviderName: $0.sourceProviderName,
                                 modelID: $0.modelId, name: $0.name, contextWindow: $0.contextWindow,
                                 maxOutputTokens: $0.maxOutputTokens, reasoningLevels: $0.reasoningLevels)
                }
            })
        }
    }

    struct ProviderImportPlan: Sendable {
        let gatewayID: String
        let preview: ProviderImportPreview
        enum Conflicts { case keepExisting, replaceExisting }
    }

    func previewProviderImport(runtimeID: String, completion: @escaping (Result<ProviderImportPlan, Error>) -> Void) {
        guard !isPreview, !authenticationRunning else {
            return completion(.failure(TransportError.rejected(L10n.text("请先完成登录，再读取提供商配置。"))))
        }
        let gatewayID = gateway.id
        request(.previewImport, failures: .recordOnly, {
            try $0.providerImportPreview(gatewayID: gatewayID, runtimeID: runtimeID)
        }) { result in
            completion(result.map { ProviderImportPlan(gatewayID: gatewayID, preview: $0) })
        }
    }

    func applyProviderImport(_ plan: ProviderImportPlan, selections: [ImportSelection], conflicts: ProviderImportPlan.Conflicts,
                             completion: @escaping (Result<Void, Error>) -> Void) {
        guard !isPreview, !authenticationRunning else {
            return completion(.failure(TransportError.rejected(L10n.text("请先完成登录，再导入提供商配置。"))))
        }
        guard gateway.id == plan.gatewayID else {
            return completion(.failure(TransportError.rejected(L10n.text("网关已更改，请重新读取配置。"))))
        }
        request(.applyImport, failures: .recordOnly, {
            try $0.providerImportApply(gatewayID: plan.gatewayID, runtimeID: plan.preview.runtimeId,
                                       previewToken: plan.preview.token, selections: selections, replaceExisting: conflicts == .replaceExisting)
        }) { [self] result in
            completion(result.map { data in
                if gateway.id == plan.gatewayID, let saved = data.gateways.first(where: { $0.id == plan.gatewayID }) {
                    acceptGateway(saved)
                }
                refreshAfterConfigurationChange()
            })
        }
    }

    func saveModelRoute(_ value: ModelRoute, editor: VeluneApplication? = nil, allowDuringAuthentication: Bool = false, onFailure: ((Error) -> Void)? = nil, onSaved: (() -> Void)? = nil) {
        guard allowDuringAuthentication || !authenticationRunning else {
            let error = TransportError.rejected(L10n.text("请先完成登录"))
            recordProblem(error, source: L10n.text("保存模型路由"))
            onFailure?(error)
            return
        }
        if isPreview {
            var saved = value
            if saved.recordKey.isEmpty { saved.recordKey = UUID().uuidString }
            editPreviewGateway { gateway in
                gateway.routes.removeAll { $0.recordKey == saved.recordKey }
                gateway.routes.append(saved)
            }
            onSaved?()
            return
        }
        let gatewayID = gateway.id
        request(.saveRoute, { try $0.saveModelRoute(gatewayID: gatewayID, route: value, editor: editor) }) { [weak self] receipt in
            switch receipt {
            case .success(let data):
                self?.applyGatewayUpdate(data)
                onSaved?()
            case .failure(let error):
                onFailure?(error)
            }
        }
    }
    func setModelRouteEnabled(_ route: ModelRoute, _ enabled: Bool) {
        var draft = route
        draft.enabled = enabled
        saveModelRoute(draft, allowDuringAuthentication: true)
    }

    func deleteModelRoute(_ recordKey: String) {
        if isPreview { return editPreviewGateway { $0.routes.removeAll { $0.recordKey == recordKey } } }
        let gatewayID = gateway.id
        enqueue(.deleteRoute, { try $0.deleteModelRoute(gatewayID: gatewayID, recordKey: recordKey) }) { [weak self] in self?.applyGatewayUpdate($0) }
    }
    func deleteProvider(id: String) {
        if isPreview { return editPreviewGateway { $0.providers.removeAll { $0.id == id } } }
        let gatewayID = gateway.id
        enqueue(.deleteProvider, { try $0.deleteProvider(gatewayID: gatewayID, providerID: id) }) { [weak self] in self?.applyGatewayUpdate($0) }
    }
}
