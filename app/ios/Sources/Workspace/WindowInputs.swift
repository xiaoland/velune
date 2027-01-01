import Foundation

/// Only the saved record uses historical string keys. Live models and tab
/// ownership use ConversationTarget, with one new-conversation input per peer.
@MainActor
struct WindowInputs {
    private var composers: [String: ComposerState]
    private var drafts: [String: ConversationTarget]

    init(_ record: WindowRecord) {
        composers = record.composers
        drafts = record.drafts
    }

    func restore(_ model: ConversationModel) {
        let target = model.target
        if let saved = composers[target.storageKey] { model.restore(saved) }
        guard target.conversation == nil else { return }
        model.composer.legacyInputs = drafts.compactMap { key, old in
            guard old.conversation == nil, key.hasPrefix(target.peer + "/"), key != target.storageKey,
                  let saved = composers[key], saved.sharedInput == nil, !saved.text.isEmpty else { return nil }
            return LegacyComposerEntry(id: key, content: .init(text: saved.text, attachments: []),
                                       target: saved.legacyTarget ?? saved.legacyChoices(defaultRuntime: old.runtime))
        }.sorted { $0.id < $1.id }
    }

    mutating func remember(_ model: ConversationModel) {
        let target = model.currentTarget
        composers[target.storageKey] = model.composerState
        if target.conversation == nil {
            let empty = model.composer.draft.isEmpty && model.composer.inputAttachments.isEmpty
            drafts[target.storageKey] = empty ? nil : target
        }
    }

    mutating func remove(_ target: ConversationTarget) {
        composers[target.storageKey] = nil
        drafts[target.storageKey] = nil
    }

    func record(filter: String?, layout: WorkspaceLayout) -> WindowRecord {
        WindowRecord(peer: filter, selected: layout.focusedTab?.target, composers: composers, drafts: drafts, workspace: layout)
    }

    /// Carry the current input and exclusively owned history. Shared history
    /// keeps its editable input in the source and copies only the reading position.
    func recordForMove(_ tab: WorkspaceTab, filter: String?, detached: Set<ConversationTarget>,
                       models: [ConversationTarget: ConversationModel]) -> WindowRecord {
        var record = WindowRecord(peer: filter, selected: tab.target, workspace: WorkspaceLayout(tab: tab))
        for target in tab.targets {
            let key = target.storageKey
            if detached.contains(target) { record.drafts[key] = drafts[key] }
            guard let state = models[target]?.composerState ?? composers[key] else { continue }
            record.composers[key] = target == tab.target || detached.contains(target)
                ? state : ComposerState(following: state.following, offset: state.offset)
        }
        return record
    }
}

extension WorkspaceTab {
    var targets: Set<ConversationTarget> { Set([target] + back + forward) }
}
