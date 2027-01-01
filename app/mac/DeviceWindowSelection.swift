import Combine
import Foundation
import VeluneBindings

@MainActor final class DeviceWindowSelectionModel: ObservableObject {
    @Published var selectedPeerID: String? = nil
    @Published private(set) var peerDevices: [(id: String, name: String)] = []
    private let local: DeviceStore
    private let hub: DeviceHub?
    private var watches: Set<AnyCancellable> = []
    init(local: DeviceStore, hub: DeviceHub?) {
        self.local = local
        self.hub = hub
        hub?.$state.receive(on: RunLoop.main).sink { [weak self] _ in self?.updatePeers() }.store(in: &watches)
        updatePeers()
    }
    var activeStore: DeviceStore {
        guard let pid = selectedPeerID, let hub else { return local }
        return hub.store(for: pid)
    }
    var localDeviceName: String { DeviceHub.deviceName }
    static func resolvePeers(from contacts: [DeviceContact], localDeviceID: String?) -> [(id: String, name: String)] {
        var seen = Set<String>()
        return contacts.compactMap { contact in
            guard contact.hostsSessions, !contact.paused,
                  case .confirmed = contact.confirmation, contact.peerId != localDeviceID,
                  seen.insert(contact.peerId).inserted else { return nil }
            let name = contact.name.trimmingCharacters(in: .whitespacesAndNewlines)
            return (id: contact.peerId, name: name.isEmpty ? L10n.text("未命名设备") : name)
        }
    }

    static func needsPeerIdentifier(_ name: String, localName: String, peerNames: [String]) -> Bool {
        name == localName || peerNames.filter { $0 == name }.count > 1
    }

    private func updatePeers() {
        let peers = Self.resolvePeers(
            from: hub?.state?.contacts ?? [],
            localDeviceID: hub?.state?.deviceId
        )
        peerDevices = peers
        if let pid = selectedPeerID, !peers.contains(where: { $0.id == pid }) { selectedPeerID = nil }
    }
}
