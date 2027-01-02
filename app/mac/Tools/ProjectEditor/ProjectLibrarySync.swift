import Combine
import Foundation
import VeluneBindings

@MainActor final class ProjectLibrarySync {
    private weak var hub: DeviceHub?
    private var tasks: [String: Task<Bool, Never>] = [:]
    private var pending: Set<String> = []
    private var tail: Task<Bool, Never>?
    let catalogChanged = PassthroughSubject<Void, Never>()

    init(hub: DeviceHub) {
        self.hub = hub
    }

    func sync(peerID: String) {
        pending.insert(peerID)
        _ = task(for: peerID)
    }

    func syncAll(except excludedPeerID: String? = nil) {
        guard let hub, let state = hub.state else { return }
        for contact in state.contacts where contact.hostsSessions && !contact.paused {
            guard contact.peerId != excludedPeerID, case .confirmed = contact.confirmation,
                  hub.controller(contact.peerId)?.phase == .connected else { continue }
            sync(peerID: contact.peerId)
        }
    }

    @discardableResult
    func synchronize(peerID: String) async -> Bool {
        pending.insert(peerID)
        return await task(for: peerID).value
    }

    private func task(for peerID: String) -> Task<Bool, Never> {
        if let running = tasks[peerID] { return running }
        let previous = tail
        let task = Task { [weak self] in
            _ = await previous?.value
            guard let self else { return false }
            var result: Bool
            repeat {
                pending.remove(peerID)
                result = await perform(peerID: peerID)
            } while pending.contains(peerID)
            tasks[peerID] = nil
            return result
        }
        tasks[peerID] = task
        tail = task
        return task
    }

    func localChanged(except peerID: String? = nil) {
        catalogChanged.send()
        syncAll(except: peerID)
    }

    private func perform(peerID: String) async -> Bool {
        guard let hub, let local = hub.localStore,
              hub.controller(peerID)?.phase == .connected else { return false }
        let peer = hub.store(for: peerID)
        let activity = "project-library-sync-\(peerID)"
        let work = await ProblemWork.beginAsync(transport: local.transport)
        do {
            let outgoing = try await local.projectChanges().state
            let exchanged = try await peer.projectChanges(merging: outgoing).state
            if outgoing != exchanged {
                let merged = try await local.projectChanges(merging: exchanged)
                if merged.changed { localChanged(except: peerID) }
                // A local edit can arrive while the exchange is in flight.
                if merged.state != exchanged { pending.insert(peerID) }
            }
            local.clearActivityProblem(activity, work: work)
            return true
        } catch {
            if hub.controller(peerID)?.phase == .connected {
                local.recordProblem(error, source: L10n.text("同步项目资料库"), activityKey: activity, presentWindow: false, work: work)
            }
            return false
        }
    }
}
