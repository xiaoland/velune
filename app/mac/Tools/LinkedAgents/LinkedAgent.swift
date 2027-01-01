import VeluneBindings

struct LinkedAgent: Identifiable, Equatable {
    enum Relation: Equatable {
        case parent
        case subAgent
        case collaborator
    }
    let id: String
    let title: String
    let relation: Relation
    var isChild: Bool { relation == .subAgent }

    @MainActor func isActive(in device: DeviceStore) -> Bool {
        device.isConversationRunning(id) || device.waitingConversationIDs.contains(id)
    }

    @MainActor static func all(of store: ConversationStore) -> [LinkedAgent] {
        guard store.pendingConversationID == nil else { return [] }
        var found: [LinkedAgent] = []
        if let parent = store.loadedParentConversationID {
            found.append(LinkedAgent(id: parent, title: store.conversation(id: parent)?.title ?? L10n.text("父会话"), relation: .parent))
        }
        found += store.subAgents.map { LinkedAgent(id: $0.id, title: $0.title, relation: .subAgent) }
        found += store.collaborators.map {
            LinkedAgent(id: $0.id, title: $0.title.isEmpty ? store.conversation(id: $0.id)?.title ?? L10n.text("未命名会话") : $0.title, relation: .collaborator)
        }
        var seen = Set<String>()
        return found.filter { seen.insert($0.id).inserted }
    }

    @MainActor static func summary(of store: ConversationStore) -> String {
        let agents = all(of: store)
        var parts: [String] = []
        let subAgents = agents.filter(\.isChild)
        if !subAgents.isEmpty {
            let running = subAgents.filter { store.device.isConversationRunning($0.id) }.count
            parts.append(running > 0 ? L10n.text("{0} 个子代理，{1} 个正在运行", subAgents.count, running) : L10n.text("{value} 个子代理", subAgents.count))
        }
        let collaborators = agents.filter { $0.relation == .collaborator }
        if !collaborators.isEmpty {
            let running = collaborators.filter { store.device.isConversationRunning($0.id) }.count
            parts.append(running > 0 ? L10n.text("{0} 个协作会话，{1} 个正在运行", collaborators.count, running) : L10n.text("{value} 个协作会话", collaborators.count))
        }
        if agents.contains(where: { $0.relation == .parent }) { parts.insert(L10n.text("由父会话启动"), at: 0) }
        return parts.isEmpty ? L10n.text("没有协作 Agent") : parts.joined(separator: L10n.text("；"))
    }
}
