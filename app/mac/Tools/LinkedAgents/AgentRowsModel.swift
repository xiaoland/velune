import Foundation
import VeluneBindings

/// The host's agent rows for one conversation, read again when it announces a change.
@MainActor final class AgentRowsModel {
    private(set) var rows: AgentRows?
    var changed: (() -> Void)?
    private let store: ConversationStore
    private var requested = ""
    private var fetching = false
    private var stale = false
    private var feed: Task<Void, Never>?

    init(store: ConversationStore) {
        self.store = store
    }

    deinit { feed?.cancel() }

    func follow() {
        guard feed == nil else { return }
        let changes = store.device.dataChanges([.agentRows, .sessionInfo])
        feed = Task { [weak self] in
            for await _ in changes {
                guard !Task.isCancelled else { return }
                self?.fetch()
            }
        }
    }

    /// Reads when the conversation or its linked agents differ from the last read.
    func observe() {
        let key = ([store.loadedConversationID ?? ""]
            + store.subAgents.map { "\($0.id) \($0.title) \($0.failed)" }
            + store.collaborators.map { "\($0.id) \($0.title)" }
            + LinkedAgent.all(of: store).map { "\($0.isActive(in: store.device))" }).joined(separator: "\n")
        guard key != requested else { return }
        requested = key
        if rows?.conversationId != store.loadedConversationID { rows = nil }
        fetch()
    }

    /// Shows rows as the host answered them.
    func show(_ value: AgentRows) {
        guard value != rows else { return }
        rows = value
        changed?()
    }

    /// One read at a time; a change during it is followed by one more, not a queue.
    private func fetch() {
        guard !fetching else { stale = true; return }
        guard store.pendingConversationID == nil, let transport = store.device.transport,
              let runtime = store.projectionRuntimeID, let conversation = store.loadedConversationID,
              !LinkedAgent.all(of: store).isEmpty else { return }
        fetching = true
        DispatchQueue.global(qos: .utility).async { [weak self] in
            let value = try? transport.agentRows(runtimeID: runtime, conversationID: conversation)
            DispatchQueue.main.async {
                guard let self else { return }
                self.fetching = false
                if let value, self.store.loadedConversationID == value.conversationId { self.show(value) }
                if self.stale {
                    self.stale = false
                    self.fetch()
                }
            }
        }
    }
}
