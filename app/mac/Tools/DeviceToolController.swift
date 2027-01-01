import AppKit

@MainActor final class DeviceToolController: NSViewController, AuxiliaryToolbarSource {
    private let devices: DeviceWindowSelectionModel
    private let make: (DeviceStore) -> NSViewController
    private var content: NSViewController?
    private weak var source: DeviceStore?
    private var observation: ToolObservation?
    private let body = NSView()
    private weak var deviceBar: NSStackView?
    private weak var toolbar: AuxiliaryToolToolbar?
    private var peerIDs: [String?] = []
    var unsavedSchedule: ScheduledTasksWindowController? {
        guard let tasks = content as? ScheduledTasksWindowController, tasks.hasUnsavedChanges else { return nil }
        return tasks
    }
    private lazy var picker = ToolPicker([], selected: -1) { [weak self] index in self?.chooseDevice(index) }

    func selectDevice(_ peer: String?) {
        _ = view
        guard peerIDs.contains(peer), unsavedSchedule == nil else { return }
        devices.selectedPeerID = peer
        refresh()
    }

    private func chooseDevice(_ index: Int) {
        guard peerIDs.indices.contains(index) else { return }
        let peer = peerIDs[index]
        guard peer == nil || devices.peerDevices.contains(where: { $0.id == peer }) else {
            refresh()
            return
        }
        guard peer != source?.peerID else { return }
        if let tasks = unsavedSchedule {
            picker.selectItem(at: peerIDs.firstIndex(of: source?.peerID) ?? 0)
            tasks.discardIfNeeded { [weak self, weak tasks] in
                guard let self, peer == nil || devices.peerDevices.contains(where: { $0.id == peer }) else { return }
                tasks?.select(nil)
                devices.selectedPeerID = peer
            }
        } else {
            devices.selectedPeerID = peer
        }
    }

    init(local: DeviceStore, hub: DeviceHub?, make: @escaping (DeviceStore) -> NSViewController) {
        devices = DeviceWindowSelectionModel(local: local, hub: hub)
        self.make = make
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        picker.setAccessibilityLabel(L10n.text("切换设备"))
        let bar = ToolUI.row(ToolUI.label(L10n.text("设备"), secondary: true), picker, NSView())
        bar.edgeInsets = NSEdgeInsets(top: 10, left: 10, bottom: 0, right: 10)
        deviceBar = bar
        let stack = ToolUI.column([bar, body], spacing: 0)
        ToolUI.pin(stack, in: view)
        ToolUI.width(body, in: stack)
        ToolUI.width(bar, in: stack)
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(devices)
        observation = changes
        refresh()
    }

    func attachToolbar(_ toolbar: AuxiliaryToolToolbar) {
        self.toolbar = toolbar
        updateToolbar(toolbar)
    }

    func toolbarControls() -> [AuxiliaryToolToolbar.Control] {
        _ = view
        deviceBar?.isHidden = true
        let device: [AuxiliaryToolToolbar.Control] = peerIDs.count < 2 ? [] : [.init("device", L10n.text("切换设备"), picker)]
        return device + ((content as? AuxiliaryToolbarSource)?.toolbarControls() ?? [])
    }

    var leadingToolbarItems: [NSToolbarItem.Identifier] {
        (content as? AuxiliaryToolbarSource)?.leadingToolbarItems ?? []
    }

    private func updateToolbar(_ toolbar: AuxiliaryToolToolbar) {
        toolbar.replace(with: toolbarControls(), leadingItems: leadingToolbarItems)
    }

    private func refresh() {
        var peers = devices.peerDevices
        // The device model falls back to local when a peer disappears. Keep a dirty editor on its own device.
        let editingPeer = unsavedSchedule == nil ? nil : source?.peerID
        if let editingPeer {
            if !peers.contains(where: { $0.id == editingPeer }) {
                peers.append((editingPeer, L10n.text("设备 {value}（不可用）", editingPeer.prefix(8))))
            } else if devices.selectedPeerID != editingPeer {
                devices.selectedPeerID = editingPeer
            }
        }
        let local = devices.localDeviceName
        let names = peers.map(\.name)
        peerIDs = [nil] + peers.map { $0.id }
        picker.replace([local] + peers.map {
            DeviceWindowSelectionModel.needsPeerIdentifier($0.name, localName: local, peerNames: names)
                ? L10n.text("{0}（{1}）", $0.name, $0.id.prefix(8)) : $0.name
        }, selected: peerIDs.firstIndex(of: editingPeer ?? devices.selectedPeerID) ?? 0)

        deviceBar?.isHidden = peers.isEmpty || toolbar != nil
        let active = devices.activeStore
        if editingPeer == nil, active !== source {
            source = active
            content?.removeFromParent()
            let next = make(active)
            content = next
            addChild(next)
            ToolUI.replace(body, with: next.view)
        }
        if let toolbar { updateToolbar(toolbar) }
    }
}
