import AppKit
import VeluneBindings

/// Match the record keys pruned by GatewayConfig::prune_routes. Different
/// accounts (or variants of a model) may expose the same provider model ID.
extension DeviceStore {
    func routeImpacts(removing keys: Set<String>) -> [RemovalImpact] {
        guard !keys.isEmpty else { return [] }
        var removed = keys
        var count = 0
        while count != removed.count {
            count = removed.count
            for route in gateway.routes where Set(route.members).isSubset(of: removed) { removed.insert(route.recordKey) }
        }
        return gateway.routes.compactMap { route in
            let key = RelatedEditorID(kind: .route(gateway: gateway.id), peer: peerID, id: route.recordKey)
            return RemovalImpact(key: key, name: route.name, members: route.members, removing: removed)
        }
    }
}

extension RemovalReviewPanel {
    static func routes(in parent: NSWindow, title: String, detail: String, action: String, store: DeviceStore,
                       providerID: String?, application: VeluneApplication? = nil,
                       impacts: @escaping () -> [RemovalImpact], confirm: @escaping ([RemovalImpact]) -> Void) -> RemovalReviewPanel {
        let gateway = store.gateway.id
        return RemovalReviewPanel(in: parent, title: title, detail: detail, action: action, subject: .routes,
                                  editorSize: ModelRouteEditorController.sheetSize, observing: store, impacts: impacts,
                                  unavailable: {
            if store.gateway.id != gateway || (providerID != nil && !store.providers.contains { $0.id == providerID }) {
                return L10n.text("提供商或其网关已删除，请刷新配置。")
            }
            if store.isUpdatingRoutes || store.isUpdatingProviders { return L10n.text("正在处理配置。") }
            return nil
        }, editor: { key, dismiss in
            guard store.gateway.id == gateway, let route = store.gateway.routes.first(where: { $0.recordKey == key.id }) else { return nil }
            // A remote editor advances its own revision only on writes through that editor.
            return ModelRouteEditorController(store: store, route: route, application: application, dismiss: dismiss)
        }, confirm: confirm)
    }
}

extension ProviderEditorController {
    func removedKeys(excluding id: UUID? = nil) -> Set<String> {
        guard let providerID, let current = store.providers.first(where: { $0.id == providerID }) else { return [] }
        return Set(current.models.map(\.recordKey)).subtracting(models.filter { $0.id != id }.map(\.recordKey))
    }

    /// A second model can empty the same route. Before committing, also cover
    /// routes added or edited after their models were removed from the draft.
    func reviewChangesBeforeSave(signingIn: Bool) -> Bool {
        let keys = removedKeys()
        guard !keys.isEmpty else { return false }
        let current = { [store, reviewedRemovals] in
            store.routeImpacts(removing: keys).filter {
                !reviewedRemovals.contains($0) || RelatedEditorWindows.shared.window(for: $0.key) != nil
            }
        }
        guard !current().isEmpty else { return false }
        guard let window = view.window else { return true }
        removalReview = .routes(in: window, title: L10n.text("保存提供商？"),
                                detail: L10n.text("上次确认后，受影响的路由有变化。"), action: L10n.text("保存"),
                                store: store, providerID: providerID, application: editApplication, impacts: current) { [weak self] impacts in
            guard let self else { return }
            reviewedRemovals.formUnion(impacts)
            commit(signingIn: signingIn)
        }
        return true
    }
}
