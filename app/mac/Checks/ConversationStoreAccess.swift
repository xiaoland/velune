#if VELUNE_DEV_CHECKS
import Foundation
import VeluneBindings

extension ConversationStore {
    static func modelAutoCompactionCheckTab(device: DeviceStore, next: NextTurn, options: [AcpConfigOption]? = nil) -> ConversationTab {
        let store = ConversationStore(device: device)
        store.snapshot = ConversationSnapshot(conversation: Conversation(id: "synthetic-compaction-menu",
            title: L10n.text("合成模型菜单"), updatedAtUnixMs: nil, runtimeID: next.runtimeId, cwd: nil, canRename: false, canDelete: false),
            contextRuntimeID: next.runtimeId, modelRecordKey: nil, runState: .idle, messages: [],
            actions: ConversationActions(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true))
        store.publishNextTurn(next)
        store.updateSessionOptions(options)
        return ConversationTab(activeStore: store)
    }
}

extension ConversationStore.CheckAccess {
    func holdQueueEdit(_ busy: Bool) {
        store.requests.simulate(.replaceQueued, pending: busy)
    }
    var offListConversations: [Conversation] {
        get { store.offListConversations }
        nonmutating set { store.offListConversations = newValue }
    }
    var pendingConversationID: String? {
        get { store.pendingConversationID }
        nonmutating set { store.readingConversationID = newValue }
    }
    var unopenedConversationID: String? {
        get { store.unopenedConversationID }
        nonmutating set { store.unopenedConversationID = newValue }
    }
    var openingNeedsRetry: Bool { store.openingNeedsRetry }
    var openingRetry: PollBackoff { store.openingRetry }
    var deferredSelection: (id: String, runtimeID: String, move: ConversationStore.NavigationMove)? {
        get { store.deferredSelection }
        nonmutating set { store.deferredSelection = newValue }
    }
    var isDraft: Bool {
        get { store.isDraft }
        nonmutating set { store.isDraft = newValue }
    }
    var snapshot: ConversationSnapshot? { store.snapshot }
    var pollPending: Bool { store.projection.pollPending }
    var needsResync: Bool {
        get { store.projection.needsResync }
        nonmutating set { store.projection.needsResync = newValue }
    }
    var projectionEpoch: UInt64 { store.projection.epoch }
    var payloadQueue: DispatchQueue { store.projection.payloadQueue }
    var payloadPending: Bool {
        get { store.projection.payloadPending }
        nonmutating set { store.projection.payloadPending = newValue }
    }
    var payloadDemand: Set<String> {
        get { store.projection.payloadDemand }
        nonmutating set { store.projection.payloadDemand = newValue }
    }
    var loadedPayloads: [String: DeliveredMessage] {
        get { store.projection.loadedPayloads }
        nonmutating set { store.projection.loadedPayloads = newValue }
    }
    var composerTargetRequest: ComposerTargetRequest? { store.composerTargetRequest }
    var composerTargetRequestID: UUID? { store.targetPreparation.requestID }
    var modelCatalogs: [String: RuntimeModelCatalog] {
        var catalogs = store.modelCatalogs.statesForCheck
        for runtime in store.device.runtimeInstances where runtime.typeId == .cohub {
            catalogs[runtime.id] = store.modelCatalog(for: runtime.id)
        }
        return catalogs
    }
    var hasPendingModelCatalogReads: Bool {
        store.modelCatalogs.hasPendingReadsForCheck || store.device.cohubModelCatalogs.hasPendingReadsForCheck
    }
    func clearModelCatalogs() {
        store.modelCatalogs.invalidateAll()
        store.device.cohubModelCatalogs.invalidateAll()
    }
    func seedModelCatalog(_ catalog: RuntimeModelCatalog?, runtimeID: String) {
        let target = store.modelCatalogTarget(for: runtimeID)
        store.catalogOwner(for: runtimeID).seedForCheck(catalog, runtimeID: runtimeID, target: target)
    }
    var outgoing: OutgoingSubmissions { store.outgoing }
    var isLoading: Bool {
        get { !store.pendingOperations.isEmpty }
        nonmutating set { store.requests.simulate(.refresh, pending: newValue) }
    }
    var stopRequested: Bool {
        get { store.stopRequested }
        nonmutating set { store.stopRequested = newValue }
    }
    var interactionDrafts: [ConversationStore.InteractionDraftKey: RuntimeInteractionDraft] { store.interactions.interactionDrafts }
    var interactionReplyFailures: [ConversationStore.InteractionDraftKey: String] {
        get { store.interactions.interactionReplyFailures }
        nonmutating set { store.interactions.interactionReplyFailures = newValue }
    }
    var interactionReplyInFlight: (key: ConversationStore.InteractionDraftKey, title: String, attempt: UUID, interaction: RuntimeInteraction)? {
        get { store.interactions.interactionReplyInFlight }
        nonmutating set { store.interactions.interactionReplyInFlight = newValue }
    }
    var replyAttempt: UUID? {
        get { store.interactions.replyAttempt }
        nonmutating set { store.interactions.replyAttempt = newValue }
    }

    func requestComposerTarget() {
        store.requestComposerTarget()
    }

    func refreshNextTurn() {
        store.refreshNextTurn()
    }

    func preparePreviewComposerTarget(_ request: ComposerTargetRequest) {
        store.preparePreviewComposerTarget(request)
    }

    func reloadProjection(_ read: @escaping () throws -> SnapshotResult?) {
        store.reloadProjection(read)
    }

    func noteOpeningFailure(_ error: Error) {
        store.noteOpeningFailure(error)
    }

    func takeOpeningRetry() -> String? {
        store.takeOpeningRetry()
    }

    func abandonLinkedConversationLookup() {
        store.abandonLinkedConversationLookup()
    }

    func finishLinkedConversationLookup(_ result: Result<ListedConversation?, Error>, id: String, move: ConversationStore.NavigationMove, request: UUID) {
        store.finishLinkedConversationLookup(result, id: id, move: move, request: request)
    }

    func finishConversationLoading() {
        store.finishConversationLoading()
    }

    func settleSubmission(_ id: String, result: Result<SnapshotResult, Error>, conversationID: String) -> MessageSubmission.Outcome {
        store.settleSubmission(id, result: result, conversationID: conversationID)
    }

    func finishInteractionReply(_ result: Result<SnapshotResult, Error>, interaction: RuntimeInteraction,
        key: ConversationStore.InteractionDraftKey, scope: ConversationStore.ProjectionScope, attempt: UUID) {
        guard store.interactions.finish(attempt: attempt) else { return }
        store.applyInteractionReply(result, interaction: interaction, key: key, scope: scope)
    }

    func resetProjection() {
        store.resetProjection()
    }

    func apply(_ value: ConversationSnapshot?, preserveSelection: Bool = false, coreDelivery: Bool = true) {
        store.apply(value, preserveSelection: preserveSelection, coreDelivery: coreDelivery)
    }

    func publishCreatedIdentity(_ created: SnapshotResult, ticket: ConversationStore.SendProjectionTicket, previous: String) {
        store.publishCreatedIdentity(created, ticket: ticket, previous: previous)
    }

    func projectionScope(destination: String? = nil) -> ConversationStore.ProjectionScope {
        store.projectionScope(destination: destination)
    }

    func baseIsCurrent(_ scope: ConversationStore.ProjectionScope) -> Bool {
        store.baseIsCurrent(scope)
    }

    @discardableResult
    func installProjection(_ incoming: ConversationSnapshot?, scope: ConversationStore.ProjectionScope, preserveSelection: Bool = false) -> Bool {
        store.installProjection(incoming, scope: scope, preserveSelection: preserveSelection)
    }

    func applySnapshotResult(_ value: SnapshotResult, scope: ConversationStore.ProjectionScope) {
        store.applySnapshotResult(value, scope: scope)
    }

    func pollProjection() {
        store.pollProjection()
    }

    func consumePolledSnapshot(_ polled: ConversationStore.PolledSnapshot, scope: ConversationStore.ProjectionScope) {
        store.consumePolledSnapshot(polled, scope: scope)
    }

    func consumePayloads(_ result: Result<[DeliveredMessage], Error>, scope: ConversationStore.ProjectionScope, stamps: [String: UInt64]) {
        store.consumePayloads(result, scope: scope, stamps: stamps)
    }

    func enqueueSnapshot(_ operation: @escaping () throws -> SnapshotResult, scope: ConversationStore.ProjectionScope,
        consumeReceipt: ((Result<SnapshotResult, Error>) -> Void)? = nil,
        onFailure: ((Error) -> Void)? = nil, completion: @escaping (SnapshotResult) -> Void = { _ in }) {
        store.enqueueSnapshot(.check, operation, scope: scope, consumeReceipt: consumeReceipt, onFailure: onFailure, completion: completion)
    }

    func enqueue<T: Sendable>(_ operation: @escaping () throws -> T, consumeReceipt: ((Result<T, Error>) -> Void)? = nil, onFailure: ((Error) -> Void)? = nil, reportsFailure: Bool = true, apply: @escaping (T) -> Void) {
        store.enqueue(.check, operation, consumeReceipt: consumeReceipt, onFailure: onFailure, reportsFailure: reportsFailure, apply: apply)
    }
}
#endif
