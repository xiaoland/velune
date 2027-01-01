import Combine
import Foundation
import AppKit
import VeluneBindings

struct ConversationChoices: Codable, Equatable {
    var runtimeID: String?
    var choices: [String: TurnChoice] = [:]

    func choice(for runtimeID: String) -> TurnChoice { choices[runtimeID] ?? TurnChoice() }
}

/// An editor reads its pending choice. Only a confirmed write changes
/// the defaults used for new turns.
@MainActor
final class DeviceComposerChoices: ObservableObject {
    fileprivate var conversations: [String: ConversationChoices] = [:]
    fileprivate struct PendingRuntimeChoice {
        let id = UUID()
        let value: RuntimeComposerChoices
    }
    fileprivate var pending: [String: PendingRuntimeChoice] = [:]
    fileprivate var committed: [String: RuntimeComposerChoices] = [:]
    fileprivate var controllerChoices: [String: RuntimeComposerChoices] = [:]
    fileprivate let executionOrder = ComposerExecutionOrder()
    @Published fileprivate var revision = 0
}

extension DeviceStore {
    var composerExecutionOrder: ComposerExecutionOrder { defaultsState.executionOrder }
    var runtimeComposerChoices: [String: RuntimeComposerChoices] {
        if isPreview { return defaultsState.pending.mapValues(\.value) }
        return defaultsState.committed
    }
    func choices(of conversationID: String) -> ConversationChoices? { defaultsState.conversations[conversationID] }
    func runtimeChoiceForEditing(_ runtimeID: String) -> RuntimeComposerChoices? {
        defaultsState.pending[runtimeID]?.value ?? defaultsState.committed[runtimeID]
    }

    func applicationExecutionChoice(_ runtimeID: String) -> RuntimeComposerChoices? {
        guard let peerID else { return runtimeChoiceForEditing(runtimeID) }
        if let choice = defaultsState.controllerChoices[runtimeID] { return choice }
        guard !isPreview, MacNativePersistenceGate.isEnabled else { return nil }
        return UserDefaults.standard.data(forKey: executionChoiceKey(peerID, runtimeID)).flatMap {
            try? JSONDecoder().decode(RuntimeComposerChoices.self, from: $0)
        }
    }

    @discardableResult
    func recordApplicationExecution(_ choice: RuntimeComposerChoices, event: ComposerExecutionEvent) -> Bool {
        guard defaultsState.executionOrder.acceptApplication(event: event) else { return false }
        rememberApplicationExecution(choice)
        return true
    }

    private func rememberApplicationExecution(_ choice: RuntimeComposerChoices) {
        guard let peerID else { writeRuntimeComposerChoices(choice); return }
        let runtimeID = choice.runtimeId
        guard applicationExecutionChoice(runtimeID) != choice else { return }
        defaultsState.controllerChoices[runtimeID] = choice
        if !isPreview, MacNativePersistenceGate.isEnabled, let data = try? JSONEncoder().encode(choice) {
            UserDefaults.standard.set(data, forKey: executionChoiceKey(peerID, runtimeID))
        }
        defaultsState.revision += 1
    }

    private func executionChoiceKey(_ peer: String, _ runtime: String) -> String {
        "composer.lastChoice.\(peer).\(runtime)"
    }
    func setRuntimeComposerChoices(_ choices: RuntimeComposerChoices) {
        let event = beginComposerExecutionEvent(peerId: peerID, runtimeId: choices.runtimeId)
        guard defaultsState.executionOrder.acceptApplication(event: event) else { return }
        writeRuntimeComposerChoices(choices)
    }

    private func writeRuntimeComposerChoices(_ choices: RuntimeComposerChoices) {
        let runtimeID = choices.runtimeId
        guard runtimeChoiceForEditing(runtimeID) != choices else { return }
        let pending = DeviceComposerChoices.PendingRuntimeChoice(value: choices)
        if isPreview {
            defaultsState.pending[runtimeID] = pending
            defaultsState.revision += 1
            return
        }
        guard let transport else { return }
        defaultsState.pending[runtimeID] = pending
        performOnQueue { [weak self] in
            let result = Result { try transport.setRuntimeComposerChoices(choices) }
            DispatchQueue.main.async {
                guard let self else { return }
                if self.defaultsState.pending[runtimeID]?.id == pending.id {
                    self.defaultsState.pending.removeValue(forKey: runtimeID)
                }
                switch result {
                case .success:
                    self.defaultsState.committed[runtimeID] = choices.lastChosen == TurnChoice()
                        ? nil : choices
                    self.defaultsState.revision += 1
                case .failure(let error):
                    self.recordProblem(error, source: L10n.text("保存代理的选择"), presentWindow: false)
                    self.loadComposerChoices(transport)
                }
            }
        }
    }
    func defaultPermission(for runtimeID: String) -> AgentPermissionDefault? {
        guard let runtime = runtimeInstances.first(where: { $0.id == runtimeID }) else { return nil }
        return try? runtimeDefaultPermission(runtime: runtime)
    }
    func newConversationChoice(for runtimeID: String) throws -> NewConversationChoice {
        guard let runtime = runtimeInstances.first(where: { $0.id == runtimeID }) else { return .lastChosen }
        return try runtimeNewConversationChoice(runtime: runtime)
    }
    func loadComposerChoices(_ transport: Transport) {
        performOnQueue { [weak self] in
            let result = Result { try transport.composerChoices() }
            DispatchQueue.main.async {
                guard let self else { return }
                switch result {
                case .success(let value):
                    for intent in value.conversations where self.defaultsState.conversations[intent.conversationId] == nil {
                        self.defaultsState.conversations[intent.conversationId] = ConversationChoices(runtimeID: intent.runtimeId, choices: Dictionary(intent.choices.map { ($0.runtimeId, $0.choice) }) { $1 })
                    }
                    self.defaultsState.committed = Dictionary(value.runtimes.map { ($0.runtimeId, $0) }) { _, latest in latest }
                    self.defaultsState.revision += 1
                case .failure(let failure): self.recordProblem(failure, source: L10n.text("读取下一轮选择"), presentWindow: false)
                }
            }
        }
    }

    func forgetComposerChoices(for ids: Set<String>) {
        for id in ids { defaultsState.conversations[id] = nil }
    }

    var composerChoicesRevision: Int { defaultsState.revision }
}
