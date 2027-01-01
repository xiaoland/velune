import Foundation

/// Only an incremental read can legitimately return no state. Writes must
/// acknowledge the exact input, target or binding before advancing its revision.
struct ComposerDirectory {
    let client: RemoteClient
    let peer: String

    func read(since revision: UInt64?) async throws -> ComposerInputState? {
        try await client.application(peer, operation: .conversationRead) {
            try $0.manageComposerInputs(operation: .read(sinceRevision: revision)).state
        }
    }

    func ensuringBinding(in state: ComposerInputState, for context: ComposerContextKey) async throws -> ComposerInputState {
        if state.bindings.contains(where: { $0.context == context }) { return state }
        return try await write(.ensure(context: context, inputId: UUID().uuidString.lowercased(),
                                       seed: .init(text: "", attachments: [])))
    }

    func save(_ content: ComposerInputContent, inputID: String, baseline: UInt64?) async throws -> ComposerInput {
        let state = try await write(.save(inputId: inputID, expectedRevision: baseline == 0 ? nil : baseline, content: content))
        guard let input = state.inputs.first(where: { $0.id == inputID }) else { throw MobileError.unavailable }
        return input
    }

    func save(_ choices: ComposerTargetChoices, in context: ComposerContextKey, baseline: UInt64?) async throws -> ComposerTarget {
        let state = try await write(.saveTarget(context: context, expectedRevision: baseline, choices: choices))
        guard let target = state.targets.first(where: { $0.context == context }) else { throw MobileError.unavailable }
        return target
    }

    func bind(_ id: String, in context: ComposerContextKey, baseline: UInt64?) async throws -> (state: ComposerInputState, binding: ComposerInputBinding) {
        let state = try await write(.bind(context: context, inputId: id, expectedRevision: baseline))
        guard let binding = state.bindings.first(where: { $0.context == context && $0.inputId == id })
        else { throw MobileError.unavailable }
        return (state, binding)
    }

    func selectDraft(_ id: String, in context: ComposerContextKey) async throws -> ComposerInputState {
        try await write(.selectDraft(context: context, inputId: id))
    }

    private func write(_ operation: ComposerInputOperation) async throws -> ComposerInputState {
        let update = try await client.application(peer, operation: .conversationWrite) {
            try $0.manageComposerInputs(operation: operation)
        }
        guard let state = update.state else { throw MobileError.unavailable }
        return state
    }
}
