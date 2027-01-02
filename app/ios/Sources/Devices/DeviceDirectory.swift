import Combine
import UIKit

@MainActor
final class DeviceDirectory: ObservableObject {
    let executionOrder = ComposerExecutionOrder()
    let executionConfirmations = ComposerExecutionConfirmations()
    @Published var state: RemoteServiceSnapshot?
    private var activeWindows = Set<String>()
    private var polling: Task<Void, Never>?

    func activity(window: String, active: Bool) {
        if active { activeWindows.insert(window) } else { activeWindows.remove(window) }
        if activeWindows.isEmpty { polling?.cancel(); polling = nil }
        else if polling == nil {
            polling = Task { [weak self] in await self?.follow() }
        }
    }
    private func follow() async {
        await ProblemStore.shared.reload()
        var retry = 250
        while !Task.isCancelled {
            var work = await ProblemStore.shared.begin()
            do {
                try await RemoteService.shared.start(name: UIDevice.current.name)
                let observer = try await RemoteService.shared.service { $0.observeState() }
                try await withTaskCancellationHandler {
                    while !Task.isCancelled {
                        let snapshot = try await withCheckedThrowingContinuation { continuation in
                            DispatchQueue.global(qos: .utility).async {
                                continuation.resume(with: Result { try observer.nextChange() })
                            }
                        }
                        guard !Task.isCancelled else { return }
                        if snapshot != state { state = snapshot }
                        ProblemStore.shared.recover(key: "device-connection", work: work)
                        retry = 250
                        work = await ProblemStore.shared.begin()
                    }
                } onCancel: { observer.cancel() }
            } catch {
                guard !Task.isCancelled else { return }
                ProblemStore.shared.record(error, source: "设备连接", work: work, key: "device-connection")
                do { try await Task.sleep(for: .milliseconds(retry)) } catch { return }
                retry = min(retry * 2, 4_000)
            }
        }
    }
    func refresh() async {
        let work = await ProblemStore.shared.begin()
        do {
            try await RemoteService.shared.start(name: UIDevice.current.name)
            let next = try await RemoteService.shared.service { try $0.readState() }
            if next != state { state = next }
            ProblemStore.shared.recover(key: "device-connection", work: work)
        } catch { ProblemStore.shared.record(error, source: "设备连接", work: work, key: "device-connection") }
    }
}

/// Shared device facts are independent of the selected tab and window filter.
extension DeviceDirectory {
    var trustedMembers: [DeviceMember] { state?.members ?? [] }
    var telemetryTargets: [DeviceMember] {
        let paused = Set(state?.contacts.filter(\.paused).map(\.peerId) ?? [])
        return trustedMembers.filter { !paused.contains($0.peerId) }
    }
    func trustedName(_ peer: String) -> String {
        guard let member = trustedMembers.first(where: { $0.peerId == peer }) else { return deviceName(peer) }
        if member.name.isEmpty { return peer }
        guard trustedMembers.contains(where: { $0.peerId != peer && $0.name == member.name }) else { return member.name }
        return L10n.text("{0}（{1}）", member.name, String(peer.prefix(8)))
    }

    var peers: [DeviceContact] {
        var seen = Set<String>()
        return state?.contacts.filter { contact in
            guard contact.hostsSessions, !contact.paused, case .confirmed = contact.confirmation else { return false }
            return seen.insert(contact.peerId).inserted
        } ?? []
    }
    func configuredDeviceName(_ peer: String) -> String {
        if peer == "preview" { return "开发 Mac" }
        return state?.contacts.first { $0.peerId == peer }.map(Self.baseName) ?? L10n.text("设备")
    }

    func duplicateDeviceIdentifier(_ peer: String) -> String? {
        let name = configuredDeviceName(peer)
        return peers.filter { Self.baseName($0) == name }.count > 1 ? String(peer.prefix(8)) : nil
    }

    func deviceName(_ peer: String) -> String {
        let name = configuredDeviceName(peer)
        guard let identifier = duplicateDeviceIdentifier(peer) else { return name }
        return L10n.text("{0}（{1}）", name, identifier)
    }
    private static func baseName(_ contact: DeviceContact) -> String {
        let trimmed = contact.name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? contact.peerId : trimmed
    }

    func defersActions(for model: ConversationModel) -> Bool {
        guard !model.isNew, let id = model.snapshot?.conversation.id, let state,
              let contact = state.contacts.first(where: { $0.peerId == model.peer }),
              contact.hostsSessions, !contact.paused, case .confirmed = contact.confirmation,
              state.controllers.first(where: { $0.peerId == model.peer })?.phase != .blocked else { return false }
        return !isConnected(model.peer) || state.outbox.contains {
            $0.peerId == model.peer && $0.conversationId == id && !$0.needsAttention
        }
    }
    func isConnected(_ peer: String) -> Bool {
        state?.contacts.first(where: { $0.peerId == peer })?.paused != true
            && state?.controllers.first(where: { $0.peerId == peer })?.phase == .connected
    }
    func status(_ peer: String) -> String {
        if state?.contacts.first(where: { $0.peerId == peer })?.paused == true { return L10n.text("已停用") }
        guard let controller = state?.controllers.first(where: { $0.peerId == peer }) else { return L10n.text("未连接") }
        switch controller.phase {
        case .connected: return L10n.text("已连接")
        case .connecting, .discovering, .recovering: return L10n.text("连接中")
        case .blocked: return controller.errorDetail.map(L10n.diagnostic) ?? L10n.text("连接失败")
        case .disconnected, .suspended: return L10n.text("未连接")
        }
    }
}
