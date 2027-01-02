import Combine
import Foundation
import VeluneBindings

struct ProviderQuotaBinding: Equatable, Sendable {
    let gatewayID: String
    let providerID: String
    let generations: ProviderAuthenticationGenerations?
    let authentication: ProviderAuthenticationDescription
    let quotaAuthentication: QuotaAuthenticationDescription
    let quotaSource: ProviderQuotaSource
    let endpoint: String
    let backend: ExecutionBackend

    init(gatewayID: String, provider: ProviderSummary) {
        self.gatewayID = gatewayID
        providerID = provider.id
        generations = provider.authenticationGenerations
        authentication = provider.authentication
        quotaAuthentication = provider.quotaAuthentication
        quotaSource = provider.quotaSource
        endpoint = provider.endpoint
        backend = provider.executionBackend
    }
}

@MainActor
final class DeviceQuotaStore: ObservableObject {
    private struct Observation {
        let binding: ProviderQuotaBinding
        let value: QuotaObservation
    }

    private struct ProviderRead {
        let binding: ProviderQuotaBinding
        let token: UUID
        let refreshing: Bool
    }

    struct ComposerResult {
        let entries: [ComposerQuotaEntry]
        let failure: String?
    }

    private final class ComposerReading {
        let request: ComposerQuotaRequest
        var result: ComposerResult?
        var pending: UUID?

        init(request: ComposerQuotaRequest) { self.request = request }
    }

    private weak var device: DeviceStore?
    private let composer = NSMapTable<ConversationStore, ComposerReading>(keyOptions: [.weakMemory, .objectPointerPersonality], valueOptions: .strongMemory)

    init(device: DeviceStore) { self.device = device }

    @Published private var observations: [String: Observation] = [:]
    private struct ManualRefresh {
        var pending: Set<String>
        var succeeded = true
    }

    private var manualRefreshes: [[String]: ManualRefresh] = [:]
    private var refreshFeedback: [[String]: ReloadFeedback] = [:]
    @Published private(set) var refreshFailures: [String: String] = [:]

    func refreshButton(_ title: String, providers: [String]) -> ToolButton {
        let ids = Set(providers).sorted()
        let feedback = refreshFeedback[ids] ?? ReloadFeedback()
        refreshFeedback[ids] = feedback
        let button = ToolButton(title) { [weak self] in self?.refreshManually(ids, feedback: feedback) }
        button.observeFeedback(feedback)
        return button
    }

    private func refreshManually(_ ids: [String], feedback: ReloadFeedback) {
        guard let device, !device.isShuttingDown, device.transport != nil, feedback.phase != .reading,
              !ids.isEmpty, ids.allSatisfy({ binding(for: $0, in: device.gateway) != nil }),
              !ids.contains(where: isRefreshing) else { return }
        manualRefreshes[ids] = ManualRefresh(pending: Set(ids))
        for id in ids { refreshFailures[id] = nil }
        feedback.begin()
        read(ids, refresh: true)
    }

    func isRefreshing(_ id: String) -> Bool {
        manualRefreshes.values.contains { $0.pending.contains(id) } || quotaReadsPending[id]?.refreshing == true
            || providerQuotas[id]?.refreshing == true
    }

    private func settleRefresh(_ id: String, observation: QuotaObservation? = nil, failure: String? = nil) {
        // A returned observation already carries its localized diagnostic into every quota view.
        // Keep separate feedback only when the refresh itself couldn't return an observation.
        if observation != nil, refreshFailures[id] != nil { refreshFailures[id] = nil }
        for key in Array(manualRefreshes.keys) {
            guard var refresh = manualRefreshes[key], refresh.pending.remove(id) != nil else { continue }
            refresh.succeeded = refresh.succeeded && failure == nil && observation?.problem == nil
            if let failure { refreshFailures[id] = failure }
            if refresh.pending.isEmpty {
                manualRefreshes[key] = nil
                refreshFeedback[key]?.finish(succeeded: refresh.succeeded)
            } else {
                manualRefreshes[key] = refresh
            }
        }
    }

    private var interestedProviders: Set<String> = []
    private var quotaReadsQueued: Set<String> = []
    private var quotaReadsPending: [String: ProviderRead] = [:]
    private var quotaAlertBackoff = PollBackoff()
    private var quotaAlertPollPending = false
    private var quotaAlertUpdatePending = false
    private var quotaAlertCursor: UInt64 = 0
    private var lastQuotaAlertPoll = Date.distantPast
#if VELUNE_DEV_CHECKS
    var readForCheck: ((String, Bool, @escaping (Result<QuotaObservation, Error>) -> Void) -> Void)?
#endif

    var providerQuotas: [String: QuotaObservation] {
        guard let gateway = device?.gateway else { return [:] }
        return observations.compactMapValues { observation in
            binding(for: observation.binding.providerID, in: gateway) == observation.binding ? observation.value : nil
        }
    }

    private func binding(for id: String, in gateway: GatewaySummary) -> ProviderQuotaBinding? {
        gateway.providers.first { $0.id == id }.map { ProviderQuotaBinding(gatewayID: gateway.id, provider: $0) }
    }

    func gatewayChanged(from previous: GatewaySummary, to current: GatewaySummary) {
        let changed = interestedProviders.filter { binding(for: $0, in: previous) != binding(for: $0, in: current) }
        for id in changed {
            settleRefresh(id, failure: TransportError.unavailable.localizedDescription)
            observations[id] = nil
            quotaReadsPending[id] = nil
            quotaReadsQueued.remove(id)
            interestedProviders.remove(id)
        }
        // A route can introduce a daily cap on an already visible account. Refresh the
        // observation without treating the change as a new login or losing its history.
        let changedRules = interestedProviders.filter { id in
            func windows(_ gateway: GatewaySummary) -> Set<String> {
                let defaults = gateway.providers.first { $0.id == id }?.quotaLimits ?? []
                let overrides = gateway.routes.flatMap { $0.quotaLimits[id] ?? [] }
                return Set((defaults + overrides).compactMap { $0.dailyPercent == nil ? nil : $0.windowId })
            }
            return windows(previous) != windows(current)
        }
        read(Array(changed.union(changedRules)))
    }

    func retryAlerts() { quotaAlertBackoff.succeeded() }

    func read(_ providerIDs: [String], refresh: Bool = false) {
        guard let device, !device.isShuttingDown else { return }
        let gateway = device.gateway
        let bindings = providerIDs.compactMap { id -> ProviderQuotaBinding? in
            guard let binding = binding(for: id, in: gateway) else { return nil }
            if let pending = quotaReadsPending[id], pending.binding == binding {
                if !refresh { quotaReadsQueued.insert(id) }
                guard refresh && !pending.refreshing else { return nil }
            }
            return binding
        }
        guard !bindings.isEmpty else { return }
        let token = UUID()
        #if VELUNE_DEV_CHECKS
        if let readForCheck {
            start(bindings, token: token, refresh: refresh)
            for binding in bindings {
                readForCheck(binding.providerID, refresh) { [weak self] result in
                    self?.accept([(binding, result)], token: token)
                }
            }
            return
        }
        #endif
        guard !device.isPreview, let transport = device.transport else { return }
        start(bindings, token: token, refresh: refresh)
        device.performOnQueue { [weak self] in
            let results = bindings.map { binding in
                (binding, Result {
                    try transport.providerQuota(gatewayID: binding.gatewayID, providerID: binding.providerID, refresh: refresh)
                })
            }
            ProblemWork.complete { self?.accept(results, token: token) }
        }
    }

    private func start(_ bindings: [ProviderQuotaBinding], token: UUID, refresh: Bool) {
        for binding in bindings {
            interestedProviders.insert(binding.providerID)
            quotaReadsPending[binding.providerID] = ProviderRead(binding: binding, token: token, refreshing: refresh)
        }
    }

    private func accept(_ results: [(ProviderQuotaBinding, Result<QuotaObservation, Error>)], token: UUID) {
        guard let device, !device.isShuttingDown else { return }
        var readAgain: [String] = []
        for (expected, result) in results {
            let id = expected.providerID
            guard let pending = quotaReadsPending[id], pending.token == token, pending.binding == expected,
                  binding(for: id, in: device.gateway) == expected else { continue }
            quotaReadsPending[id] = nil
            if quotaReadsQueued.remove(id) != nil { readAgain.append(id) }
            switch result {
            case .success(let quota):
                observations[id] = Observation(binding: expected, value: quota)
                device.clearActivityProblem("quota:\(expected.gatewayID.utf8.count):\(expected.gatewayID):\(id)")
                if !quota.refreshing { settleRefresh(id, observation: quota) }
            case .failure(let failure):
                device.recordProblem(failure, source: L10n.text("读取额度"), activityKey: "quota:\(expected.gatewayID.utf8.count):\(expected.gatewayID):\(id)")
                settleRefresh(id, failure: L10n.diagnostic(failure.localizedDescription))
            }
        }
        if !readAgain.isEmpty { read(readAgain) }
    }

    func composerBinding(runtimeID: String) -> ComposerQuotaBinding? {
        guard let device else { return nil }
        let gatewayID = device.runtimeInstances.first(where: { $0.id == runtimeID })?.gatewayId ?? device.gateway.id
        let providers = device.gatewayForQuota(gatewayID)?.providers ?? []
        return ComposerQuotaBinding(gatewayID: gatewayID, providers: providers.map { ProviderQuotaBinding(gatewayID: gatewayID, provider: $0) })
    }

    func composerResult(_ request: ComposerQuotaRequest, for owner: ConversationStore) -> ComposerResult? {
        guard composerTargetMatches(request, owner: owner), let reading = composer.object(forKey: owner),
              reading.request == request else { return nil }
        return reading.result
    }

    private func composerTargetMatches(_ request: ComposerQuotaRequest, owner: ConversationStore) -> Bool {
        guard let device, device === owner.device, !device.isShuttingDown else { return false }
        return request.conversationID == (owner.isDraft ? nil : owner.snapshot?.conversation.id)
            && request.recordedQuota == owner.recordedQuotaFacts
            && request.binding == composerBinding(runtimeID: request.runtimeID)
            && request.configurationRevision == device.configurationRevision
            && request.providerReportRevision == device.providerReportRevision
    }

    func beginComposerRead(_ request: ComposerQuotaRequest, for owner: ConversationStore) -> UUID? {
        guard composerTargetMatches(request, owner: owner) else { return nil }
        let token = UUID()
        let reading: ComposerReading
        if let previous = composer.object(forKey: owner), previous.request == request { reading = previous }
        else { reading = ComposerReading(request: request) }
        reading.pending = token
        composer.setObject(reading, forKey: owner)
        return token
    }

    func finishComposerRead(_ result: Result<[ComposerQuotaEntry], Error>, request: ComposerQuotaRequest,
                            token: UUID, for owner: ConversationStore) {
        guard composerTargetMatches(request, owner: owner), let reading = composer.object(forKey: owner),
              reading.request == request, reading.pending == token else { return }
        let observation: ComposerResult
        switch result {
        case .success(let entries): observation = ComposerResult(entries: entries, failure: nil)
        case .failure(let error):
            observation = ComposerResult(entries: reading.result?.entries ?? [], failure: error.localizedDescription)
        }
        reading.pending = nil
        owner.objectWillChange.send()
        reading.result = observation
    }

    func observeComposer(_ request: ComposerQuotaRequest, for owner: ConversationStore, refresh: Bool, transport: Transport, feedback: ReloadFeedback? = nil) async {
        guard let device else { return }
        var changes = device.dataChanges([.providerQuota, .providerAccount]).makeAsyncIterator()
        var refreshNextRead = refresh
        var manualFeedback = feedback
        defer { manualFeedback?.finish(succeeded: false) }
        while !Task.isCancelled, let token = beginComposerRead(request, for: owner) {
            let refresh = refreshNextRead
            refreshNextRead = false
            let result: Result<[ComposerQuotaEntry], Error> = await withCheckedContinuation { continuation in
                owner.performOnQueue { continuation.resume(returning: Result { try transport.composerQuota(request, refresh: refresh) }) }
            }
            guard !Task.isCancelled else { return }
            finishComposerRead(result, request: request, token: token, for: owner)
            if let feedback = manualFeedback {
                switch result {
                case .success(let entries) where entries.contains(where: { $0.observation.refreshing }): break
                case .success(let entries):
                    feedback.finish(succeeded: !entries.contains { !$0.isRecorded && $0.observation.problem != nil })
                    manualFeedback = nil
                case .failure:
                    feedback.finish(succeeded: false)
                    manualFeedback = nil
                }
            }
            guard composerTargetMatches(request, owner: owner), await changes.next() != nil else { return }
        }
    }

    func pollAlerts(pushed: Bool, notify: @escaping (QuotaAlert) -> Void) {
        guard let device, !device.isPreview, !device.isShuttingDown, let transport = device.transport else { return }
        if quotaAlertPollPending {
            quotaAlertUpdatePending = quotaAlertUpdatePending || pushed
            return
        }
        guard pushed || (quotaAlertBackoff.ready && Date().timeIntervalSince(lastQuotaAlertPoll) >= 3) else { return }
        quotaAlertPollPending = true
        lastQuotaAlertPoll = Date()
        let since = quotaAlertCursor
        device.performOnQueue { [weak self] in
            let result = Result { try transport.quotaAlerts(since: since) }
            ProblemWork.complete {
                guard let self, let device = self.device else { return }
                self.quotaAlertPollPending = false
                switch result {
                case .success(let alerts):
                    self.quotaAlertBackoff.succeeded()
                    device.clearActivityProblem("quota-alerts")
                    self.quotaAlertCursor = alerts.cursor
                    for alert in alerts.alerts { notify(alert) }
                case .failure(let failure):
                    self.quotaAlertBackoff.failed()
                    device.recordProblem(failure, source: L10n.text("读取额度提醒"), activityKey: "quota-alerts")
                }
                if self.quotaAlertUpdatePending {
                    self.quotaAlertUpdatePending = false
                    self.pollAlerts(pushed: true, notify: notify)
                }
            }
        }
    }
}
