import VeluneBindings

extension ConversationStore {
    func quotaRequest(next: NextTurn?) -> ComposerQuotaRequest {
        let runtimeID = next?.runtimeId ?? ""
        return ComposerQuotaRequest(runtimeID: runtimeID, selection: next?.model,
            conversationID: isDraft ? nil : snapshot?.conversation.id, conversationCursor: snapshot?.cursor,
            binding: device.quotaStore.composerBinding(runtimeID: runtimeID),
            configurationRevision: device.configurationRevision, providerReportRevision: device.providerReportRevision)
    }

    func quotaEntries(for request: ComposerQuotaRequest) -> [ComposerQuotaEntry] {
        device.quotaStore.composerResult(request, for: self)?.entries ?? []
    }

    func quotaError(for request: ComposerQuotaRequest) -> String? {
        device.quotaStore.composerResult(request, for: self)?.failure
    }

    func observeComposerQuota(_ request: ComposerQuotaRequest, refresh: Bool = false, feedback: ReloadFeedback? = nil) async {
        guard loadedParentConversationID == nil, !isPreview, !isShuttingDown,
              !request.runtimeID.isEmpty, let transport else { feedback?.finish(succeeded: false); return }
        await device.quotaStore.observeComposer(request, for: self, refresh: refresh, transport: transport, feedback: feedback)
    }
}
