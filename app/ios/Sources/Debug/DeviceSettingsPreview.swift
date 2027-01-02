#if DEBUG
import SwiftUI

@MainActor
struct DeviceSettingsPreview: UIViewControllerRepresentable {
    enum Page { case devices, connection }

    let page: Page
    private let windowStore: WindowStore
    private let networkSettings: RemoteNetworkSettingsModel

    init(page: Page) {
        self.page = page
        let network = RemoteNetworkSettingsModel()
        network.installForCheck(Self.networkState)
        networkSettings = network

        let directory = DeviceDirectory()
        directory.state = Self.serviceState
        windowStore = WindowStore(
            route: WindowRoute(id: "device-settings-preview"),
            directory: directory,
            defaults: UserDefaults(suiteName: "app.velune.preview.device-settings")!
        )
    }

    func makeUIViewController(context: Context) -> UINavigationController {
        let pageController: UIViewController
        switch page {
        case .devices:
            pageController = DevicesViewController(windowStore: windowStore, network: networkSettings, live: false, endpoint: { throw MobileError.unavailable })
        case .connection:
            pageController = RemoteNetworkSettingsViewController(model: networkSettings, endpoint: { throw MobileError.unavailable })
        }
        return UINavigationController(rootViewController: pageController)
    }
    func updateUIViewController(_ controller: UINavigationController, context: Context) {}

    private static let networkState = NetworkState(
        saved: NetworkSettingsSummary(
            revision: 1,
            relay: RelayConfig(builtIn: true, urls: ["https://relay.example.com/"]),
            discovery: .developmentPublic,
            localDiscovery: true,
            pathPolicy: .automatic,
            bindAddresses: [],
            requestTimeoutMs: 10_000,
            credentials: [RelayCredentialSummary(url: "https://relay.example.com/", configured: true)],
            withdrawnLookupUrls: []
        ),
        phase: .applied,
        appliedRevision: 1,
        generation: 1,
        errorCode: nil,
        facilities: [
            FacilityStatus(kind: .homeRelay, url: "https://relay.example.com/", reachability: .reachable)
        ],
        relayCandidates: [
            RelayCandidateStatus(url: "https://use1-1.relay.n0.iroh.link/", source: .builtIn, enabled: true, credentialConfigured: false, reachability: .unknown),
            RelayCandidateStatus(url: "https://usw1-1.relay.n0.iroh.link/", source: .builtIn, enabled: true, credentialConfigured: false, reachability: .unknown),
            RelayCandidateStatus(url: "https://euc1-1.relay.n0.iroh.link/", source: .builtIn, enabled: true, credentialConfigured: false, reachability: .unknown),
            RelayCandidateStatus(url: "https://aps1-1.relay.n0.iroh.link/", source: .builtIn, enabled: true, credentialConfigured: false, reachability: .unknown),
            RelayCandidateStatus(url: "https://relay.example.com/", source: .added, enabled: true, credentialConfigured: true, reachability: .reachable)
        ]
    )

    static let serviceState: RemoteServiceSnapshot = {
        let locator = DeviceLocator(relayUrls: ["https://relay.example.com/"], directAddresses: [], lookupUrls: [])
        let contacts = [
            DeviceContact(peerId: "preview-mac", name: "工作室 Mac mini", locator: locator, confirmation: .confirmed(attemptId: "pair-mac"), paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
            DeviceContact(peerId: "preview-windows", name: "Windows PC", locator: locator, confirmation: .confirmed(attemptId: "pair-windows"), paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
            DeviceContact(peerId: "preview-laptop", name: "MacBook Air", locator: locator, confirmation: .confirmed(attemptId: "pair-laptop"),
                          paused: !ProcessInfo.processInfo.arguments.contains("--preview-library"), locatorSource: .authenticatedPeer, hostsSessions: true)
        ]
        let controllers = ["preview-mac", "preview-windows"].map {
            ControllerStatus(peerId: $0, phase: .connected, selected: true, foreground: true, paused: false, intentRevision: 1, connectionEpoch: 1, viaDeviceIds: [], errorCode: nil, errorDetail: nil)
        }
        return RemoteServiceSnapshot(
            version: 1,
            deviceId: "preview-phone",
            controlIngress: true, portForwardIngress: false, portForwards: [],
            descriptor: nil,
            contacts: contacts,
            members: contacts.map { DeviceMember(peerId: $0.peerId, name: $0.name, canExecute: true) }
                + [DeviceMember(peerId: "preview-tablet", name: "iPad", canExecute: false)],
            incomingPairings: [],
            outgoingPairings: [],
            pending: [], outbox: [],
            controllers: controllers,
            network: networkState,
            mcpGateway: McpGatewayState(config: nil, revision: 0, identityRevision: 0, authorization: McpGatewayAuthorization(
                sessionShare: false, sessionControl: false, deviceConfiguration: false
            )),
            resetNotice: nil
        )
    }()
}
#endif
