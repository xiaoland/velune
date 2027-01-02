import Combine
import Foundation
import VeluneBindings

@MainActor
final class DeviceConversationActivity: ObservableObject {
    private weak var device: DeviceStore?
    private let startNotifier: () -> Void
    private let refreshList: () -> Void
    private let forwardActivity: (ConversationActivity) -> Void

    init(device: DeviceStore, startNotifier: @escaping () -> Void, refreshList: @escaping () -> Void,
         forwardActivity: @escaping (ConversationActivity) -> Void) {
        self.device = device
        self.startNotifier = startNotifier
        self.refreshList = refreshList
        self.forwardActivity = forwardActivity
    }

    func retryPoll() { activePollBackoff.succeeded() }

    @Published private(set) var sideChats: [String: SideChatActivity] = [:]
    @Published private(set) var runningConversationIDs: Set<String> = []
    @Published private(set) var idleSubmissionBusyIDs: Set<String> = []
    @Published private(set) var waitingConversationIDs: Set<String> = []
    @Published private(set) var resumableConversations: [String: String] = [:]
    @Published private(set) var facts: [String: ConversationActivityFact] = [:]
    private var observedStops: [String: ConversationActivityFact] = [:]
    @Published private(set) var stoppingSubAgentIDs: Set<String> = []
    @Published private(set) var stoppingConversationIDs: Set<String> = []
    private var unlistedElsewhereIDs: Set<String> = []
    private var activePollPending = false
    private var activePollBackoff = PollBackoff()
    private var activityCursor: UInt64 = 0
    private var pollAgain = false

    func poll() {
        // A second change notification can arrive while the previous read is in flight.
        if activePollPending { pollAgain = true; return }
        guard let device, device.started, !device.isPreview, !device.isShuttingDown, activePollBackoff.ready, let transport = device.transport else { return }
        startNotifier()
        activePollPending = true
        let since = activityCursor
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            ProblemWork.run(transport: transport) {
                let result = Result { try transport.conversationActivity(since: since) }
                ProblemWork.complete {
                    guard let self, let device = self.device else { return }
                    self.activePollPending = false
                    guard !device.isShuttingDown else { return }
                    defer {
                        if self.pollAgain {
                            self.pollAgain = false
                            self.poll()
                        }
                    }
                    switch result {
                    case .success(let activity):
                        self.activePollBackoff.succeeded()
                        device.clearActivityProblem("active-conversations")
                        self.applyConversationActivity(activity)
                    case .failure(let failure):
                        self.activePollBackoff.failed()
                        device.recordProblem(failure, source: L10n.text("读取运行状态"), activityKey: "active-conversations")
                    }
                }
            }
        }
    }
    func applyConversationActivity(_ activity: ConversationActivity) {
        guard let device else { return }
        activityCursor = activity.cursor
        let sides = Dictionary(activity.sideChats.map { ($0.parentConversationId, $0) }, uniquingKeysWith: { first, _ in first })
        if sides != sideChats {
            for (parent, old) in sideChats where sides[parent]?.sideChatId != old.sideChatId {
                ConversationWindowModel.dismissSideChat(old.sideChatId, on: device)
            }
            sideChats = sides
        }
        let active = activity.sessions
        let inputBusy = Set(active.filter { $0.blocksIdleSubmission }.map(\.conversationId))
        if idleSubmissionBusyIDs != inputBusy { idleSubmissionBusyIDs = inputBusy }
        let running = Set(active.filter { $0.running }.map(\.conversationId))
        if runningConversationIDs != running { runningConversationIDs = running }
        let waiting = Set(active.filter { $0.needsAttention }.map(\.conversationId))
        if waitingConversationIDs != waiting { waitingConversationIDs = waiting }
        let nextFacts = Dictionary(active.map { ($0.conversationId, $0) }, uniquingKeysWith: { first, _ in first })
        if facts != nextFacts { facts = nextFacts }
        observedStops = nextFacts.filter { $0.value.stopTarget != nil }
        let resumable = Dictionary(active.filter { $0.resumable }.map { ($0.conversationId, $0.contextRuntimeId) }, uniquingKeysWith: { first, _ in first })
        if resumableConversations != resumable { resumableConversations = resumable }
        let subAgents = Set(active.filter { $0.parentConversationId != nil }.map(\.conversationId))
        let unlisted = running.subtracting(subAgents).filter { id in !device.conversations.contains { $0.id == id } }
        if !device.isPreview, !activity.finished.isEmpty || !unlisted.isSubset(of: unlistedElsewhereIDs) { refreshList() }
        unlistedElsewhereIDs = unlisted
        forwardActivity(activity)
    }
    func observedStop(_ id: String) -> ConversationActivityFact? {
        guard !stoppingConversationIDs.contains(id), device?.isShuttingDown == false else { return nil }
        return observedStops[id]
    }

    func observedActivity(_ id: String) -> ConversationActivityFact? {
        guard device?.isShuttingDown == false else { return nil }
        return facts[id]
    }

    func stopObserved(_ candidates: [ConversationActivityFact]) {
        guard let device, !device.isPreview, !device.isShuttingDown, let transport = device.transport else { return }
        let targets = candidates.compactMap { item -> (id: String, runtime: String, stop: String)? in
            guard let stop = item.stopTarget, let current = observedStop(item.conversationId),
                  current.stopTarget == stop, current.contextRuntimeId == item.contextRuntimeId else { return nil }
            return (item.conversationId, item.contextRuntimeId, stop)
        }
        guard !targets.isEmpty else { return }
        stoppingConversationIDs.formUnion(targets.map(\.id))
        device.performOnQueue { [weak self] in
            let failures = targets.compactMap { target -> (id: String, failure: Error)? in
                do {
                    _ = try transport.cancelObserved(runtimeID: target.runtime, conversationID: target.id, stopTarget: target.stop)
                    return nil
                } catch {
                    return (target.id, error)
                }
            }
            ProblemWork.complete {
                guard let self, let device = self.device else { return }
                self.stoppingConversationIDs.subtract(targets.map(\.id))
                for target in targets {
                    let key = "stop-observed:\(target.runtime.utf8.count):\(target.runtime):\(target.id)"
                    if let failure = failures.first(where: { $0.id == target.id })?.failure {
                        device.recordProblem(failure, source: L10n.text("停止会话"), activityKey: key, presentWindow: true, conversationID: target.id)
                    } else { device.clearActivityProblem(key) }
                }
                self.poll()
            }
        }
    }

    func stopSubAgents(of id: String) {
        guard let device, !device.isPreview, !device.isShuttingDown, let transport = device.transport,
              let fact = facts[id], fact.canStopBackground, stoppingSubAgentIDs.insert(id).inserted else { return }
        let runtimeID = fact.contextRuntimeId
        device.performOnQueue { [weak self] in
            let result = Result { try transport.stopSubAgents(runtimeID: runtimeID, conversationID: id) }
            ProblemWork.complete {
                guard let self, let device = self.device else { return }
                self.stoppingSubAgentIDs.remove(id)
                let key = "stop-background:\(runtimeID.utf8.count):\(runtimeID):\(id)"
                switch result {
                case .success: device.clearActivityProblem(key)
                case .failure(let failure): device.recordProblem(failure, source: L10n.text("停止全部后台工作"), activityKey: key, presentWindow: true, conversationID: id)
                }
                self.poll()
            }
        }
    }
}
