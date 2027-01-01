import Foundation
import VeluneBindings

extension Transport {
    func saveProvider(gatewayID: String, provider: ProviderDraft, authenticationEdit: AuthenticationEdit, quotaAuthenticationEdit: QuotaAuthenticationEdit? = nil, editor: VeluneApplication? = nil) throws -> GatewayUpdate {
        try withApplication("saveProvider", .changesConfiguration, .configurationWrite, using: editor) { try $0.saveProvider(gatewayId: gatewayID, provider: provider, authenticationEdit: authenticationEdit, quotaAuthenticationEdit: quotaAuthenticationEdit) }
    }

    func deleteProvider(gatewayID: String, providerID: String) throws -> GatewayUpdate {
        try withApplication("deleteProvider", .changesConfiguration, .configurationWrite) {
            try $0.deleteProvider(gatewayId: gatewayID, providerId: providerID)
        }
    }

    func previewModelRoute(gatewayID: String, route: ModelRoute) throws -> [RouteDecision] {
        try withApplication("previewModelRoute", .reads, .read) {
            try $0.previewModelRoute(gatewayId: gatewayID, route: route)
        }
    }

    func saveModelRoute(gatewayID: String, route: ModelRoute, editor: VeluneApplication? = nil) throws -> GatewayUpdate {
        try withApplication("saveModelRoute", .changesConfiguration, .configurationWrite, using: editor) {
            try $0.saveModelRoute(gatewayId: gatewayID, route: route)
        }
    }

    func deleteModelRoute(gatewayID: String, recordKey: String) throws -> GatewayUpdate {
        try withApplication("deleteModelRoute", .changesConfiguration, .configurationWrite) {
            try $0.deleteModelRoute(gatewayId: gatewayID, routeRecordKey: recordKey)
        }
    }

    func composerQuota(_ request: ComposerQuotaRequest, refresh: Bool = false) throws -> [ComposerQuotaEntry] {
        try withApplication("composerQuota", .reads, .read) { application in
            try application.composerQuota(context: ComposerQuotaContext(runtimeId: request.runtimeID,
                selection: request.selection, conversationId: request.conversationID), refresh: refresh)
        }
    }

    func providerQuota(gatewayID: String, providerID: String, refresh: Bool) throws -> QuotaObservation {
        try withApplication(refresh ? "refreshProviderQuota" : "providerQuota", .reads, .read) { application in
            (refresh ? try application.refreshProviderQuota(gatewayId: gatewayID, providerId: providerID) : try application.providerQuota(gatewayId: gatewayID, providerId: providerID)).observation
        }
    }

    func providerAccount(gatewayID: String, providerID: String, refresh: Bool) throws -> ProviderAccountStatus {
        try withApplication("providerAccount", .reads, .read) { try $0.providerAccount(gatewayId: gatewayID, providerId: providerID, refresh: refresh) }
    }

    func providerAnalytics(refresh: Bool) throws -> ProviderAnalyticsReport {
        try withApplication("providerAnalytics", .reads, .read) { try $0.providerAnalytics(refresh: refresh) }
    }

    func providerBilling(gatewayID: String, providerID: String, refresh: Bool) throws -> ProviderBillingStatus {
        try withApplication("providerBilling", .reads, .read) { try $0.providerBilling(gatewayId: gatewayID, providerId: providerID, refresh: refresh) }
    }

    func saveProviderBilling(gatewayID: String, providerID: String, configuration: BillingConfiguration?, authenticationEdit: BillingAuthenticationEdit, confirmed: Bool) throws -> ProviderBillingStatus {
        try withApplication("saveProviderBilling", .changesConfiguration, .configurationWrite) { try $0.saveProviderBilling(gatewayId: gatewayID, providerId: providerID, configuration: configuration, authenticationEdit: authenticationEdit, confirmed: confirmed) }
    }

    func providerQuotaHistory(gatewayID: String, providerID: String, since: Date) throws -> [QuotaHistorySample] {
        try withApplication("providerQuotaHistory", .reads, .read) { application in
            try application.providerQuotaHistory(gatewayId: gatewayID, providerId: providerID, sinceMs: Int64(since.timeIntervalSince1970 * 1000)).points.map(BindingMapping.quotaObservation)
        }
    }

    func clearProviderQuotaHistory(gatewayID: String, providerID: String) throws {
        _ = try withApplication("clearProviderQuotaHistory", .writes, .write) { try $0.clearProviderQuotaHistory(gatewayId: gatewayID, providerId: providerID) }
    }

    func detachedRecoveryProblems() throws -> [DetachedRecoveryProblem] {
        try withApplication("listDetachedRecoveryProblems", .reads, .conversationRead) { try $0.listDetachedRecoveryProblems() }
    }

    func discardDetachedRecovery(_ id: String) throws {
        try withApplication("discardDetachedRecovery", .writes, .conversationWrite) { try $0.discardDetachedRecovery(recoveryId: id) }
    }

    func quotaAlerts(since: UInt64) throws -> QuotaAlerts {
        try withApplication("quotaAlerts", .reads, .read) { try $0.quotaAlerts(since: since) }
    }

    func readProviderAPIKey(gatewayID: String, providerID: String) throws -> String {
        try withApplication("readProviderAPIKey", .reads, .read) {
            try $0.readProviderApiKey(gatewayId: gatewayID, providerId: providerID)
        }
    }

    func saveTemplate(_ value: ModelTemplate) throws -> [VeluneBindings.ModelTemplate] {
        try withApplication("saveModelTemplate", .changesConfiguration, .configurationWrite) {
            try $0.saveModelTemplate(template: value)
        }
    }

    func subscriptionModels(_ source: SubscriptionModelSource) throws -> [VeluneBindings.SubscriptionModel] {
        try withApplication("listSubscriptionModels", .reads, .read) { try $0.listSubscriptionModels(source: source) }
    }

    func publicModelCatalog() throws -> [VeluneBindings.CatalogModel] {
        try withApplication("fetchPublicModelCatalog", .reads, .read) { try $0.fetchPublicModelCatalog() }
    }

    func deleteTemplate(id: String) throws -> [VeluneBindings.ModelTemplate] {
        try withApplication("deleteModelTemplate", .changesConfiguration, .configurationWrite) {
            try $0.deleteModelTemplate(id: id)
        }
    }

    func providerImportPreview(gatewayID: String, runtimeID: String) throws -> VeluneBindings.ProviderImportPreview {
        try withApplication("providerImportPreview", .reads, .configurationRead) {
            try $0.previewProviderImport(gatewayId: gatewayID, runtimeId: runtimeID)
        }
    }

    func providerImportApply(gatewayID: String, runtimeID: String, previewToken: String,
                             selections: [ImportSelection], replaceExisting: Bool) throws -> ImportResult {
        try withApplication("providerImportApply", .changesConfiguration, .configurationWrite) {
            try $0.applyProviderImport(gatewayId: gatewayID, runtimeId: runtimeID, previewToken: previewToken,
                                       selections: selections, replaceExisting: replaceExisting)
        }
    }

    func authenticationInspect(gatewayID: String, providerID: String) throws -> VeluneBindings.AuthenticationMetadata {
        try withApplication("authenticationInspect", .reads, .read) {
            try $0.authenticationInspect(gatewayId: gatewayID, providerId: providerID)
        }
    }

    func authenticationStart(gatewayID: String, providerID: String) throws -> AuthenticationProgress {
        try withApplication("authenticationStart", .writes, .write) {
            try $0.authenticationStart(gatewayId: gatewayID, providerId: providerID)
        }
    }

    func authenticationPoll() throws -> AuthenticationProgress {
        try withApplication("authenticationPoll", .reads, .read) { try $0.authenticationPoll() }
    }

    func authenticationReply(promptID: String, value: String) throws -> AuthenticationProgress {
        try withApplication("authenticationReply", .writes, .write) {
            try $0.authenticationReply(promptId: promptID, value: value)
        }
    }

    func authenticationCancel() throws -> AuthenticationProgress {
        try withApplication("authenticationCancel", .writes, .write) { try $0.authenticationCancel() }
    }

    func authenticationLogout(gatewayID: String, providerID: String) throws -> GatewayUpdate {
        try withApplication("authenticationLogout", .changesConfiguration, .configurationWrite) {
            try $0.authenticationLogout(gatewayId: gatewayID, providerId: providerID)
        }
    }
}
