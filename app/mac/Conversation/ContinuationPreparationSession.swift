import Foundation
import Combine
import VeluneBindings

@MainActor final class ContinuationPreparationSession: ObservableObject, Identifiable {
    enum Phase: Equatable { case checking, ready, queueing, sending, failed, closed }
    let id = UUID()
    enum Input {
        case draft(ComposerModel, choice: TurnChoice, ignoreDailyLimit: Bool = false)
        case retry(queuedMessageID: String)
    }

    let plan: ContinuationPlan
    private let submitted: ComposerModel.CapturedDraft?
    var input: ComposerModel? { submitted?.model }
    var text: String { submitted?.draft.text ?? "" }
    var attachments: [URL] { submitted?.draft.attachments ?? [] }
    private weak var source: ConversationStore?
    private let operations: ContinuationPreparationOperations
    private let send: (ContinuationPreparationSession) -> Void
    private let finish: (UUID) -> Void
    private let receivedQueue: (SnapshotResult) -> Void
    private var submissionAccepted: Bool
    private var submissionOwnedByCore = false
    var matchesCapturedInput: Bool { submitted?.isCurrent != false }
    private var requirementsRequestID: String?
    private var queueAfterRequirements = false
    private var hasConfirmed = false
    private var summaryChoiceEdited = false
    private var closed = false
    @Published private(set) var phase: Phase = .checking
    @Published private(set) var failure: String?
    @Published private(set) var isPresented = false
    @Published private(set) var summaryChoice = TurnChoice()
    @Published private(set) var summaryBasis: NextTurnInput?
    @Published private(set) var summaryObservation: VeluneBindings.RuntimeModelCatalog?
    private var modelChanges: Task<Void, Never>?
    @Published private(set) var defaultModelIssue: String?

    init(source: ConversationStore, origin: ContinuationOrigin, target: NextTurn, input: Input,
         operations: ContinuationPreparationOperations,
         send: @escaping (ContinuationPreparationSession) -> Void,
         finish: @escaping (UUID) -> Void,
         receivedQueue: @escaping (SnapshotResult) -> Void = { _ in }) {
        self.source = source
        self.operations = operations
        self.send = send
        self.finish = finish
        self.receivedQueue = receivedQueue
        let message: ContinuationPlan.Message
        switch input {
        case .draft(let model, let choice, let ignoreDailyLimit):
            let captured = model.captureDraft()
            var turn = source.composedTurn(text: captured.draft.text.trimmingCharacters(in: .whitespacesAndNewlines),
                                           attachments: captured.draft.attachments.map(\.path), runtimeID: target.runtimeId,
                                           choice: choice)
            turn.ignoreDailyLimit = ignoreDailyLimit
            message = .draft(turn: turn, choice: choice, submissionID: composerSubmissionId(nonce: UUID().uuidString.lowercased()))
            submitted = captured
            submissionAccepted = false
        case .retry(let id):
            message = .retry(queuedMessageID: id)
            submitted = nil
            submissionAccepted = true
        }
        plan = ContinuationPlan(origin: origin, target: target, message: message)
    }

    var next: NextTurn? {
        guard var basis = summaryBasis else { return nil }
        basis.kept = summaryChoice
        return resolveObservedNextTurn(input: basis, observation: summaryObservation)
    }
    var targetName: String { source?.device.runtimeInstances.first { $0.id == plan.target.runtimeId }?.name ?? L10n.text("目标代理") }
    var modelTitle: String {
        if summaryChoice.model == nil, defaultModelIssue != nil { return L10n.text("请选择摘要模型") }
        if summaryChoice.model == nil { return next?.modelName.map { L10n.text("{value}（默认速度）", $0) } ?? L10n.text("源模型（默认速度）") }
        if next?.chosenModelUnavailable == true { return L10n.text("所选摘要模型不可用") }
        return next?.modelName ?? L10n.text("已选模型，尚未确认")
    }
    /// Encrypted history can only be summarized by the source thread's own provider.
    var summaryProviderName: String? {
        summaryBasis?.turnSettings.lazy.compactMap { item -> String? in
            guard case .native(let id?, _)? = item.modelSelection else { return nil }
            return id == "openai" ? L10n.text("OpenAI（Codex 登录账户）") : id
        }.first
    }
    var summaryEffortTitle: String {
        if let effort = summaryChoice.effort, next?.chosenEffortUnavailable == true { return L10n.text("{value}（不可用）", effort) }
        return next?.effectiveEffort ?? L10n.text("选择推理强度")
    }
    var modelIssue: String? {
        if summaryChoice.model == nil, let defaultModelIssue { return defaultModelIssue }
        if next?.chosenModelUnavailable == true { return L10n.text("所选摘要模型不可用，请重新选择。") }
        if next?.chosenEffortUnavailable == true { return L10n.text("所选推理强度不可用，请重新选择。") }
        return nil
    }
    var isWorking: Bool { [.checking, .sending, .queueing].contains(phase) }
    var canChoose: Bool { !closed && !isWorking && summaryBasis != nil }
    var canProceed: Bool {
        let valid = submitted == nil || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty
        return !closed && !isWorking && valid && (summaryBasis == nil || modelIssue == nil)
    }
    var primaryTitle: String {
        switch phase {
        case .checking: L10n.text("正在确认…")
        case .queueing: L10n.text("正在加入队列…")
        case .sending: L10n.text("正在发送…")
        case .failed where summaryBasis == nil: L10n.text("重新检查")
        default: L10n.text("压缩并继续")
        }
    }
    var controlTitle: String {
        switch phase {
        case .checking: L10n.text("取消准备")
        case .sending: L10n.text("取消发送")
        case .queueing: L10n.text("正在加入队列…")
        case .failed: L10n.text("未能继续发送…")
        default: modelIssue == nil ? L10n.text("需要压缩上下文…") : L10n.text("需要更新压缩设置…")
        }
    }
    func performControlAction(show: () -> Void) {
        switch phase {
        case .checking, .sending: cancel()
        case .queueing: break
        default: show()
        }
    }
    var feeNotice: String { L10n.text("压缩上下文会新增一次来源模型调用。") }
    var status: String? {
        switch phase {
        case .checking: L10n.text("正在确认接续方式…")
        case .queueing: L10n.text("正在接收排队消息，受理后将在会话中继续压缩。")
        case .sending: L10n.text("正在发送消息…")
        default: nil
        }
    }
    func show() { if !closed { isPresented = true } }
    func hide() { isPresented = false }
    func choose(_ change: TurnChoiceChange) {
        guard canChoose, var next else { return }
        next.choice = summaryChoice
        guard let update = changeNextTurn(next: next, runtimeChoices: nil, change: change) else { return }
        summaryChoiceEdited = true; summaryChoice = update.choice
    }
    var modelCaption: String? { RuntimeModelCatalog(summaryObservation).caption }
    func refreshModels() {
        guard let source, let basis = summaryBasis else { return }
        source.reloadModelCatalog(runtimeID: basis.runtimeId)
    }
    private func watchModels() {
        guard modelChanges == nil, let source else { return }
        let changes = source.device.dataChanges([.runtimeModels])
        modelChanges = Task { [weak self] in
            for await _ in changes {
                guard let self, !closed else { return }
                guard let requestID = requirementsRequestID else { continue }
                perform({ [operations, plan] in try operations.requirements(plan, requestID) }) { [weak self] result in
                    guard let self, !closed, case .success(.summary(let basis, let observation, let issue)) = result else { return }
                    summaryBasis = basis; summaryObservation = observation; defaultModelIssue = issue
                }
            }
        }
    }
    deinit { modelChanges?.cancel() }

    private var sourceStillMatches: Bool {
        guard let source, !source.isShuttingDown else { return false }
        return ContinuationOrigin(source) == plan.origin
    }
    private func perform<T: Sendable>(_ operation: @escaping @Sendable () throws -> T,
                                     then: @escaping @MainActor (Result<T, Error>) -> Void) {
        let transport = source?.transport
        DispatchQueue.global(qos: .userInitiated).async {
            ProblemWork.run(transport: transport) {
                let result = Result { try operation() }
                ProblemWork.complete { then(result) }
            }
        }
    }
    func start() {
        guard !closed, phase == .checking else { return }
        let requestID = requirementsRequestID
        perform({ [operations, plan] in try operations.requirements(plan, requestID) }) { [self] result in
            guard !closed else { return }
            guard sourceStillMatches else { close(); return }
            switch result {
            case .success(.checking(let id)):
                requirementsRequestID = id
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [self] in start() }
            case .success(.ready):
                queueAfterRequirements = false; requirementsRequestID = nil
                isPresented = false; phase = .sending; send(self)
            case .success(.summary(let basis, let observation, let issue)):
                summaryBasis = basis; summaryObservation = observation; defaultModelIssue = issue
                watchModels()
                let effort: String? = if case .draft(_, let choice, _) = plan.message { choice.effort } else { nil }
                // A native model name does not prove the target uses the source thread's account.
                if !summaryChoiceEdited, let selected = plan.target.model, case .managed = selected,
                   let candidate = runtimeModelEntry(selection: selected, models: observation.lastGood?.models ?? []) {
                    var candidateInput = basis
                    candidateInput.kept = TurnChoice(model: candidate.selection, effort: effort)
                    let resolved = resolveObservedNextTurn(input: candidateInput, observation: observation)
                    if !resolved.chosenEffortUnavailable {
                        summaryChoice.model = candidate.selection; summaryChoice.effort = effort
                    }
                }
                let confirmed = queueAfterRequirements; queueAfterRequirements = false
                failure = nil; phase = .ready
                if !hasConfirmed { isPresented = true }
                if confirmed, modelIssue == nil { acceptQueue() }
            case .success(.failed(let detail)): fail(TransportError.rejected(detail))
            case .failure(let error): fail(error)
            }
        }
    }
    func proceed() {
        guard canProceed else { return }
        guard sourceStillMatches else { close(); return }
        failure = nil; isPresented = false; requirementsRequestID = nil
        queueAfterRequirements = summaryBasis != nil
        if queueAfterRequirements { hasConfirmed = true }
        phase = .checking; start()
    }
    private func acceptQueue() {
        guard modelIssue == nil else { return }
        var request = plan
        var registration: (@Sendable () throws -> Void)?
        var submissionID: String?
        let inputs = source?.device.composerInputs
        if let submitted, case .draft(let turn, let choice, _) = plan.message {
            guard submitted.isCurrent else { close(); return }
            let id = composerSubmissionId(nonce: UUID().uuidString.lowercased())
            if let prepare = inputs?.prepareSubmission(id, model: submitted.model, in: plan.origin.conversationID) {
                registration = prepare
                submissionID = id
                submissionOwnedByCore = true
                request = .init(origin: plan.origin, target: plan.target, message: .draft(turn: turn, choice: choice, submissionID: id))
            }
        }
        phase = .queueing
        let summary = SummarySelection(model: identifyRuntimeModel(selection: summaryChoice.model, models: summaryObservation?.lastGood?.models ?? []), effort: summaryChoice.effort)
        perform({ [operations, request, registration] in
            try registration?()
            return try operations.queue(request, summary)
        }) { [self] result in
            if let submissionID {
                let work = ProblemWork.current
                inputs?.observeSubmission(submissionID) { [weak source = source, weak device = source?.device] receipt in
                    guard let device, case .failure(let error) = result else { return }
                    switch receipt.status {
                    case .accepted:
                        device.clearActivityProblem("submission:\(submissionID)", work: work)
                        source?.requestProjectionResync()
                    case .notSent: device.recordProblem(error, source: L10n.text("发送消息"), activityKey: "submission:\(submissionID)", presentWindow: false, work: work)
                    case .unknown:
                        device.recordProblem(error, source: L10n.text("发送结果未知"), activityKey: "submission:\(submissionID)", presentWindow: false, work: work)
                    case .registered, .dispatching: break
                    }
                }
                if case .failure(let error) = result {
                    source?.device.recordProblem(error, source: L10n.text("发送结果未知"), activityKey: "submission:\(submissionID)", presentWindow: false, work: work)
                    close()
                    return
                }
            }
            switch result {
            case .success(let accepted):
                consumeAcceptedInput()
                if let accepted { receivedQueue(accepted) }
                source?.noteVisible()
                close()
            case .failure(let error): fail(error)
            }
        }
    }
    private func preserveCapturedInput() {
        guard let submitted, !submissionOwnedByCore, !submissionAccepted, !submitted.isCurrent,
              case .draft(_, _, let id) = plan.message else { return }
        submissionOwnedByCore = true
        source?.device.composerInputs.settleUnsent(id, input: submitted.model.id, draft: submitted.draft,
                                                 in: plan.origin.conversationID)
    }
    private func consumeAcceptedInput() {
        guard let submitted, !submissionAccepted else { return }
        if !submissionOwnedByCore { submitted.clearIfUnchanged() }
        submissionAccepted = true
    }
    func beganQueueing() { phase = .queueing }
    func handedOffSubmission() { submissionOwnedByCore = true }
    func finishSubmission(_ outcome: MessageSubmission.Outcome) {
        switch outcome {
        case .accepted: accepted()
        case .interrupted(_, .cancelled), .interrupted(_, .receiptPending): close()
        case .interrupted(_, .deliveryUnknown(let error)):
            submissionAccepted = true
            failure = error.localizedDescription
            close()
        case .interrupted(_, let reason): fail(reason.error)
        }
    }
    func accepted() { consumeAcceptedInput(); close() }
    func sendFailed(_ error: Error) { fail(error) }
    private func fail(_ error: Error) {
        queueAfterRequirements = false; preserveCapturedInput()
        guard !closed else { return }
        failure = AppProblem.failure(error).localizedDetail; phase = .failed
        if !hasConfirmed { isPresented = true }
    }
    func cancel() {
        guard !closed, phase != .queueing else { return }
        if phase == .sending { source?.cancel(); return }
        close()
    }
    func close() {
        modelChanges?.cancel(); modelChanges = nil
        guard !closed else { return }
        preserveCapturedInput(); closed = true; queueAfterRequirements = false; isPresented = false
        phase = .closed; finish(id)
    }
}
