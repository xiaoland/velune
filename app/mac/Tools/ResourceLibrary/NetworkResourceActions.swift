import AppKit
import VeluneBindings

extension NetworkResources {
    /// Send saved content, never an editor draft. Each node commits its own
    /// bindings and checks the native files again before a confirmed overwrite.
    func enable(_ rows: [NetworkBinding], overwrite: Bool = false, in window: NSWindow?) {
        for batch in Dictionary(grouping: rows, by: { $0.agent.key.peer }).values {
            guard let first = batch.first else { continue }
            let targets = batch.map { TemplateApplyTarget(runtimeId: $0.agent.key.id, overwrite: overwrite) }
            let library = first.target.library
            let done: ([TemplateApplyReport]) -> Void = { [weak self, weak window] reports in
                Self.report(reports, on: first.target)
                let conflicts = reports.compactMap { report -> (NetworkBinding, [String])? in
                    guard case .conflict(let unmanaged, let drifted) = report.outcome,
                          let binding = batch.first(where: { $0.agent.key.id == report.runtimeId }) else { return nil }
                    return (binding, unmanaged + drifted)
                }
                guard !conflicts.isEmpty else { return }
                let names = conflicts.map {
                    L10n.text("{0}：{1}", $0.0.agent.title, $0.1.joined(separator: L10n.text("、")))
                }.joined(separator: "\n")
                ToolUI.confirm(in: window, title: L10n.text("覆盖已有原生内容？"), detail: names,
                               action: L10n.text("覆盖"), destructive: true) { [weak self, weak window] in
                    // Other targets in the batch may have just created a
                    // linked copy. Retry only the explicitly confirmed rows.
                    guard let self, let item = resources.first(where: { $0.key == first.resource.key }) else { return }
                    let confirmed = Set(conflicts.map { $0.0.agent.key })
                    let retry = bindings(item).filter { confirmed.contains($0.agent.key) }
                    enable(retry, overwrite: true, in: window)
                }
            }
            if let id = first.copy?.id, !first.needsUpdate {
                library.run({ try $0.applyResourceTemplate(id, targets: targets) }, done: done)
            } else {
                distribute(first.resource, to: first.target, version: first.copy?.version, targets: targets, done: done)
            }
        }
    }

    private func distribute(_ resource: NetworkResource, to target: LibraryNode, version: String?,
                            targets: [TemplateApplyTarget], done: @escaping ([TemplateApplyReport]) -> Void) {
        guard let source = resource.owner.store.transport, let nodeID = resource.owner.node.id,
              resource.item.origin == nil, !resource.item.isVeluneMCP else {
            target.library.failure = L10n.text("请先连接资源的来源节点。")
            return
        }
        let id = resource.item.id
        target.library.run({ transport in
            let saved = try source.readResourceTemplate(id)
            return try transport.distributeResourceTemplate(from: nodeID, template: saved,
                                                              expected: version, targets: targets)
        }) { result in done(result.reports) }
    }

    /// Save is authoritative on the publishing node. Already connected copies
    /// are notified after it commits. A stale/offline copy remains retryable.
    func publish(_ key: LibraryResourceKey) {
        guard let resource = resources.first(where: { $0.key == key }) else { return }
        for (target, copy) in linkedNodes(for: key) where target.issue == nil {
            distribute(resource, to: target, version: copy.version, targets: []) { reports in
                Self.report(reports, on: target)
            }
        }
    }

    private static func report(_ reports: [TemplateApplyReport], on node: LibraryNode) {
        let failures = reports.compactMap { report -> String? in
            guard let detail = report.incompleteDetail else { return nil }
            let name = node.catalog.runtimes.first { $0.runtimeId == report.runtimeId }?.name ?? report.runtimeId
            return L10n.text("{0}：{1}", name, detail)
        }
        if !failures.isEmpty { node.library.failure = failures.joined(separator: "\n") }
    }

    func resolve(_ row: NetworkBinding, _ resolution: ResourceBindingResolution) {
        let library = row.target.library
        guard let id = row.copy?.id, !library.isWorking else { return }
        let runtimeID = row.agent.key.id
        library.run({ try $0.resolveResourceBinding(runtimeID: runtimeID, templateID: id, resolution: resolution) }) { [self] receipt in
            Self.report([receipt.target] + receipt.synchronization, on: row.target)
            if receipt.savedTemplate != nil {
                publish(row.resource.key)
                if !library.isDirty(.resource(id)) {
                    library.forget(.resource(id))
                    library.open(.resource(id))
                }
            }
        }
    }

    // A distributed copy has its own template ID and its own rules. Use exactly
    // the distribution links used by deletion, never a match on the name.
    func ruleImpacts(for resource: NetworkResource) -> [RemovalImpact] {
        let targets = [(resource.owner, resource.item)] + linkedNodes(for: resource.key)
        return targets.flatMap { node, item in
            node.catalog.rules.compactMap { rule in
                let key = RelatedEditorID(kind: .rule, peer: node.peer, id: rule.id)
                let name = targets.count == 1 ? rule.name : L10n.text("{0}（{1}）", rule.name, node.name)
                return RemovalImpact(key: key, name: name, members: rule.templateIds, removing: [item.id])
            }
        }
    }

    @discardableResult
    func confirmDeletion(_ resource: NetworkResource, in window: NSWindow?, navigator: ResourceLibraryNavigator) -> RemovalReviewPanel? {
        guard let window else { return nil }
        let library = resource.owner.library
        let id = resource.item.id
        return RemovalReviewPanel(in: window, title: L10n.text("删除“{value}”？", resource.item.name),
                                  detail: L10n.text("各代理会保留已有原生内容，并停止从资源库同步。"),
                                  action: L10n.text("删除"), subject: .rules, editorSize: AssemblyRuleEditor.sheetSize,
                                  observing: self, impacts: { [self] in ruleImpacts(for: resource) }, unavailable: { [self] in
            guard let source = node(resource.owner.peer), source.library === library,
                  source.catalog.summaries.contains(where: { $0.id == id }) else { return L10n.text("资源已不存在。") }
            for target in [source] + linkedNodes(for: resource.key).map(\.0) {
                if let failure = target.library.readFailure { return failure }
                if target.library.isWorking || target.library.isRefreshing { return L10n.text("正在处理资源。") }
            }
            return nil
        }, editor: { [self] key, dismiss in
            guard let target = node(key.peer), let rule = target.catalog.rules.first(where: { $0.id == key.id }) else { return nil }
            let model = target.library.makeRuleEditor()
            return AssemblyRuleEditor(source: target, model: model, rule: rule, preselect: nil, seed: nil, linked: true, dismiss: dismiss)
        }) { [self, weak navigator] _ in
            let linked = linkedNodes(for: resource.key)
            library.run({ try $0.deleteResourceTemplate(id) }, done: { [weak navigator] _ in
                library.forget(.resource(id))
                if navigator?.owner == resource.owner.peer && navigator?.selection == .resource(id) {
                    navigator?.selection = nil
                }
                for (node, copy) in linked {
                    let copyID = copy.id
                    node.library.run({ try $0.deleteResourceTemplate(copyID) }) { node.library.forget(.resource(copyID)) }
                }
            })
        }
    }
}
