import UIKit

struct ComposerExecutionLocation {
    struct Key: Hashable {
        enum Environment: Hashable { case registered(String), unresolvedAgent(String) }
        enum Directory: Hashable { case path(String?), nativeProject(String) }

        let peer: String
        let environment: Environment
        let directory: Directory
    }

    let key: Key
    let agent: HarnessChoice
    let project: WorkingDirectoryProject
    let device: String
    let current: Bool
    let enabled: Bool

    var detail: String {
        [agent.environment, project.directories.first ?? project.name, agent.name].joined(separator: L10n.text("，"))
    }
}

extension WorkspaceController {
    func executionLocations(for project: String, model: ConversationModel) -> [ComposerExecutionLocation] {
        var seen = Set<ComposerExecutionLocation.Key>()
        let editable = !model.busy && !model.composer.discardingDraft
        return newConversationDevices.flatMap { browser in
            let peer = browser.peer
            let previous = windowStore.lastProjectAgent(project, peer: peer)
            let connected = browser.isPreview || windowStore.directory.isConnected(peer)
            var agents = browser.enabledHarnesses
            let preferred = peer == model.peer ? model.runtimeID : previous
            if let first = agents.firstIndex(where: { $0.id == preferred }) {
                let preferredAgent = agents.remove(at: first)
                agents.insert(preferredAgent, at: 0)
            }
            return agents.compactMap { agent -> ComposerExecutionLocation? in
                guard let place = browser.project(project, for: agent.id) else { return nil }
                let environment = agent.environmentID.map(ComposerExecutionLocation.Key.Environment.registered)
                    ?? .unresolvedAgent(agent.id)
                let native = browser.runtimes.first { $0.id == agent.id }?.typeId == .cohub
                let key = ComposerExecutionLocation.Key(peer: peer, environment: environment,
                    directory: native ? .nativeProject(place.project) : .path(place.directories.first))
                guard seen.insert(key).inserted else { return nil }
                let current = peer == model.peer && agent.id == model.runtimeID && model.composer.projectAvailable
                return ComposerExecutionLocation(key: key, agent: agent, project: place,
                    device: windowStore.directory.deviceName(peer), current: current,
                    enabled: editable && connected && (!current || model.composer.targetWriteFailed)
                        && (peer != model.peer || model.composer.canChooseAgent))
            }
        }
    }

    func chooseExecutionLocation(_ location: ComposerExecutionLocation, project: String, for model: ConversationModel) {
        guard model.isNew, self.model === model, model.composer.destination.project == project,
              let selected = executionLocations(for: project, model: model).first(where: { $0.key == location.key && $0.enabled }) else { return }
        if model.peer == selected.key.peer {
            model.composer.chooseProject(key: selected.project.project, name: selected.project.name, awaitingAgent: false,
                                         resolvedAgent: selected.agent.id)
        } else {
            moveNewConversation(model, to: selected.key.peer, selecting: selected.project, agent: selected.agent.id)
        }
    }
}

@MainActor
final class ExecutionLocationPicker: UIViewController, UICollectionViewDelegate {
    private let list = WorkspacePanelList()
    private let locations: [ComposerExecutionLocation]
    private let choose: (ComposerExecutionLocation) -> Void

    init(locations: [ComposerExecutionLocation], choose: @escaping (ComposerExecutionLocation) -> Void) {
        self.locations = locations
        self.choose = choose
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = list
        list.delegate = self
        list.backgroundColor = .systemBackground
        list.accessibilityIdentifier = "executionLocationList"
        title = L10n.text("执行位置")
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        list.apply([.init(id: "locations", rows: locations.enumerated().map { index, location in
            .init(id: String(index), title: location.device, detail: location.detail,
                  symbol: location.current ? "checkmark" : "folder", enabled: location.enabled)
        })])
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        locations.indices.contains(indexPath.item) && locations[indexPath.item].enabled
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        guard self.collectionView(collectionView, shouldSelectItemAt: indexPath) else { return }
        let selected = locations[indexPath.item]
        dismiss(animated: true) { [choose] in choose(selected) }
    }
}
