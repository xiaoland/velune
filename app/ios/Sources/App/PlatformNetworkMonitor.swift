import Foundation
import Network

func platformNetworkSnapshot(_ path: NWPath, sequence networkSequence: UInt64) -> PlatformNetworkSnapshot {
    var names = Set<String>()
    let interfaces = path.availableInterfaces.filter { names.insert($0.name).inserted }
    let networks = interfaces.map { interface in
        PlatformNetwork(id: interface.name, wifi: interface.type == .wifi,
            cellular: interface.type == .cellular, ethernet: interface.type == .wiredEthernet,
            vpn: interface.type == .other, internet: path.status == .satisfied,
            validated: path.status == .satisfied, interfaceName: interface.name, addresses: [], dnsServers: [])
    }
    return PlatformNetworkSnapshot(sequence: networkSequence,
        elapsedRealtimeMs: UInt64(ProcessInfo.processInfo.systemUptime * 1000),
        reason: path.status == .satisfied ? .available : .lost,
        defaultNetworkId: path.status == .satisfied ? interfaces.first(where: { path.usesInterfaceType($0.type) })?.name : nil, networks: networks)
}
