import Foundation

import VeluneBindings

enum BindingMapping {
    static func conversation(_ value: ConversationSummary) -> Conversation {
        let title = value.title == .untitled ? L10n.text("未命名会话") : value.title.displayText()
        var mapped = Conversation(id: value.id, title: title, updatedAtUnixMs: value.updatedAtUnixMs, createdAtUnixMs: value.createdAtUnixMs,
                     runtimeID: value.runtimeId, cwd: value.cwd, canRename: value.canRename, canDelete: value.canDelete,
                     parentConversationID: value.parentConversationId, nativeReadState: value.nativeReadState, contentVersion: value.contentVersion,
                     forkParentID: value.forkParentId, initiator: value.initiator)
        mapped.nativeID = mapped.resolvedNativeID
        return mapped
    }

    static func listed(_ value: ListedConversation) -> Conversation {
        var mapped = conversation(value.conversation)
        if !value.nativeId.isEmpty { mapped.nativeID = value.nativeId }
        mapped.positions = value.positions
        mapped.pinned = value.pinned; mapped.unread = value.unread; mapped.status = value.status
        mapped.worktreeLabel = value.worktreeLabel
        mapped.worktreeBranch = value.worktreeBranch
        mapped.agentsURI = value.agentsUri
        mapped.agentURIUnavailable = value.agentUriUnavailable
        mapped.archived = value.archived; mapped.project = value.project; mapped.moved = value.moved; mapped.failed = value.failed; mapped.group = value.group
        mapped.sourceGroups = value.group.map { [$0] } ?? []
        return mapped
    }

    static func snapshot(_ value: DeliveredSnapshot) -> ConversationSnapshot {
        var mapped = snapshotHeader(value)
        mapped.messages = value.messages
        return mapped
    }

    static func snapshotHeader(_ value: DeliveredSnapshot) -> ConversationSnapshot {
        var mapped = conversation(value.conversation)
        mapped.agentsURI = value.agentsUri
        mapped.agentURIUnavailable = value.agentUriUnavailable
        return ConversationSnapshot(cursor: value.cursor, olderCursor: value.olderCursor, conversation: mapped, contextRuntimeID: value.contextRuntimeId,
                             modelRecordKey: value.modelRecordKey, runState: value.runState, stopTarget: value.stopTarget,
                             messages: [], transcriptTurns: value.transcriptTurns, usage: value.usage, transcriptItems: value.transcriptItems, transcriptOutline: value.transcriptOutline,
                             transcriptMessageIdentities: value.transcriptMessageIdentities, messageIdentityConfirmations: value.messageIdentityConfirmations,
                             pendingInteractions: value.pendingInteractions, actions: value.actions, followUp: value.followUp,
                             subAgents: value.subAgents,
                             collaborators: value.collaborators)
    }

    static func quotaObservation(_ value: QuotaHistoryPoint) -> QuotaHistorySample {
        var values: [QuotaMetric: Double] = [:]
        for window in value.windows { values[.window(id: window.id, modelIDs: window.modelIds)] = window.usedPercent }
        for balance in value.balances { values[.balance(id: balance.id, unit: balance.unit)] = balance.amount }
        return QuotaHistorySample(observedAt: Date(timeIntervalSince1970: Double(value.observedAtMs) / 1000), available: value.available, values: values)
    }
}
