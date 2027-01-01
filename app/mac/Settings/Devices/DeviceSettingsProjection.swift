import Foundation
import VeluneBindings

struct DeviceSettingsItem: Identifiable, Equatable {
    let id: String
    let name: String
    let status: String
    let identifier: String?
    let enabled: Bool?
    let canExecute: Bool
    var canOpen: Bool { canExecute && enabled == true }
    let canCancel: Bool
    let trusted: Bool
    let canForget: Bool

    var displayName: String {
        identifier.map { L10n.text("{0}（{1}）", name, $0) } ?? name
    }
}

@MainActor enum DeviceSettingsProjection {
    static func trustedTargets(in state: RemoteServiceSnapshot) -> [(id: String, name: String)] {
        let paused = Set(state.contacts.filter(\.paused).map(\.peerId))
        var seen = Set([state.deviceId])
        let targets = state.members.filter { !paused.contains($0.peerId) && seen.insert($0.peerId).inserted }
        let names = targets.map { normalizedName($0.name) }
        return zip(targets, names).map { member, name in
            let needsID = DeviceWindowSelectionModel.needsPeerIdentifier(name, localName: state.descriptor?.name ?? "", peerNames: names)
            return (member.peerId, needsID ? L10n.text("{0}（{1}）", name, member.peerId.prefix(8)) : name)
        }
    }

    private static func normalizedName(_ value: String) -> String {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? L10n.text("未命名设备") : trimmed
    }

    static func items(contacts: [DeviceContact], members: [DeviceMember], localName: String, controlIngress: Bool,
                      status: (String) -> String, requestSummary: (String) -> String?) -> [DeviceSettingsItem] {
        let contactByPeer = Dictionary(contacts.map { ($0.peerId, $0) }, uniquingKeysWith: { first, _ in first })
        let memberByPeer = Dictionary(members.map { ($0.peerId, $0) }, uniquingKeysWith: { first, _ in first })
        var peers = contacts.map(\.peerId)
        peers.append(contentsOf: members.lazy.map(\.peerId).filter { !contactByPeer.keys.contains($0) })
        var seen = Set<String>()
        peers = peers.filter { seen.insert($0).inserted }
        let names = peers.map { peer -> String in
            normalizedName(contactByPeer[peer]?.name ?? memberByPeer[peer]?.name ?? "")
        }
        let counts = Dictionary(names.map { ($0, 1) }, uniquingKeysWith: +)
        return zip(peers, names).map { peer, name in
            let contact = contactByPeer[peer]
            let member = memberByPeer[peer]
            let confirmed = contact.map { if case .confirmed = $0.confirmation { return true }; return false } ?? false
            let baseStatus: String
            if let contact, !confirmed || contact.hostsSessions || (contact.paused && member != nil) {
                baseStatus = status(peer)
            } else if member != nil && !controlIngress {
                baseStatus = L10n.text("已信任，本机远程控制已关闭")
            } else if let member {
                switch member.canExecute {
                case false: baseStatus = L10n.text("可控制这台 Mac 并中转连接")
                case true: baseStatus = L10n.text("可控制这台 Mac")
                case nil: baseStatus = L10n.text("可控制这台 Mac，正在同步设备能力")
                }
            } else {
                baseStatus = L10n.text("信任已撤销")
            }
            let detail = requestSummary(peer).map { baseStatus + L10n.text("，") + $0 } ?? baseStatus
            let identifier = name == localName || (counts[name] ?? 0) > 1 ? String(peer.prefix(8)) : nil
            return DeviceSettingsItem(
                id: peer, name: name, status: detail, identifier: identifier,
                enabled: confirmed && member != nil ? contact.map { !$0.paused } : nil,
                canExecute: confirmed && contact?.hostsSessions == true,
                canCancel: contact != nil && !confirmed,
                trusted: member != nil,
                canForget: contact != nil
            )
        }
    }
}
