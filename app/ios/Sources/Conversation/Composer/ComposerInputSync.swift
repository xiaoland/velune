import Foundation

/// Content and binding have independent revisions. An input typed before the
/// initial read can adopt the observed binding revision. A restored draft must
/// keep its original baseline or it could replace another device's input.
struct ComposerInputSync {
    private(set) var input: ComposerInput?
    private(set) var directoryRevision: UInt64?
    private(set) var bindingRevision: UInt64?
    private(set) var pendingBinding = false
    private(set) var bindingBaseline: UInt64?
    private(set) var pendingContent = false
    private(set) var contentBaseline: UInt64?
    private var restored = false
    private var generation: UInt64 = 0
    var currentGeneration: UInt64 { generation }

    init() {}

    init(restoring state: ComposerState) {
        restored = true
        directoryRevision = state.composerDirectoryRevision
        bindingRevision = state.composerBindingRevision
        bindingBaseline = state.composerBindingBaseline
        guard state.composerSchema == 2 else { return }
        input = state.sharedInput
        pendingContent = state.composerPending ?? false
        pendingBinding = state.composerUnbound ?? false
        contentBaseline = state.composerBaseline
    }

    func save(into state: inout ComposerState, content: ComposerInputContent) {
        state.sharedInput = input
        state.sharedInput?.content = content
        state.composerPending = pendingContent
        state.composerBaseline = contentBaseline
        state.composerUnbound = pendingBinding
        state.composerDirectoryRevision = directoryRevision
        state.composerBindingRevision = bindingRevision
        state.composerBindingBaseline = bindingBaseline
    }

    func submission(_ content: ComposerInputContent) -> SubmittedInput? {
        input.map { .init(id: $0.id, generation: generation, content: content) }
    }

    mutating func edit(_ content: ComposerInputContent) {
        generation &+= 1
        if !pendingContent { contentBaseline = input?.revision }
        pendingContent = true
        if input == nil {
            replace(with: .init(id: UUID().uuidString.lowercased(), revision: 0, content: content), needsBinding: true)
        }
    }

    mutating func beginSubmission() {
        generation &+= 1
        pendingContent = false
        contentBaseline = nil
    }

    mutating func replace(with value: ComposerInput, needsBinding: Bool) {
        input = value
        pendingBinding = needsBinding
        bindingBaseline = needsBinding ? bindingRevision : nil
    }

    mutating func saved(_ saved: ComposerInput, sent: ComposerInputContent, current: ComposerInputContent) {
        guard input?.id == saved.id else { return }
        input = saved
        pendingContent = current != sent
        contentBaseline = pendingContent ? (saved.content == sent ? saved.revision : contentBaseline) : nil
    }

    mutating func bound(_ binding: ComposerInputBinding) {
        bindingRevision = binding.revision
        pendingBinding = false
        bindingBaseline = nil
    }

    mutating func observe(_ state: ComposerInputState, in context: ComposerContextKey) -> ComposerInput? {
        directoryRevision = state.revision
        let binding = state.bindings.first { $0.context == context }
        bindingRevision = binding?.revision
        if pendingBinding, let binding, binding.inputId == input?.id {
            bound(binding)
        } else if pendingBinding, !restored, input?.revision == 0 {
            bindingBaseline = binding?.revision
        }
        guard !pendingContent, !pendingBinding, let binding else { return nil }
        return state.inputs.first { $0.id == binding.inputId }
    }

    func creation(in state: ComposerInputState, owner: String) -> ComposerCreation? {
        guard let input else { return nil }
        return state.creations.first { creation in
            guard creation.inputId == input.id, creation.ownerId == owner,
                  creation.revision > (directoryRevision ?? 0) else { return false }
            let target = ComposerContextKey.conversation(ownerId: owner, conversationId: creation.conversationId)
            return state.bindings.contains { $0.inputId == input.id && $0.context == target }
        }
    }
}
