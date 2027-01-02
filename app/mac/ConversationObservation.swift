import AppKit
import Combine
import VeluneBindings

@MainActor final class ConversationObservation {
    private weak var device: DeviceStore?
    private var subscriptions: Set<AnyCancellable> = []
    init(device: DeviceStore) {
        self.device = device
        let center = NotificationCenter.default
        for name in [NSWindow.didChangeOcclusionStateNotification, NSWindow.didMiniaturizeNotification,
                     NSWindow.didDeminiaturizeNotification, NSWindow.willCloseNotification,
                     NSApplication.didHideNotification, NSApplication.didUnhideNotification] {
            center.publisher(for: name).receive(on: DispatchQueue.main).sink { [weak self] _ in
                DispatchQueue.main.async { self?.refresh() }
            }.store(in: &subscriptions)
        }
        NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.activeSpaceDidChangeNotification)
            .receive(on: DispatchQueue.main).sink { [weak self] _ in self?.refresh() }.store(in: &subscriptions)
        Publishers.Merge(center.publisher(for: NSApplication.didBecomeActiveNotification),
                         center.publisher(for: NSWindow.didBecomeKeyNotification))
            .receive(on: DispatchQueue.main).sink { [weak self] _ in
                guard let store = ConversationWindowModel.readForegroundStore, store.device === self?.device else { return }
                WorkspaceWindows.shared.commandTarget?.visibleConversation?.reading.table.observeDisplayedRead()
            }.store(in: &subscriptions)
    }
    func refresh() {
        guard let device, !device.isShuttingDown, let transport = device.transport else { return }
        transport.observeConversations(Self.visibleConversations(transport: transport))
    }
    static func visibleConversations(transport: Transport) -> [ObservedConversation] {
        var result: [ObservedConversation] = []
        for model in ConversationWindowModel.liveWindows {
            for tab in model.conversationTabs {
                let store = tab.store
                guard store.device.transport === transport, !store.isUnsentConversation,
                      ConversationWindowModel.isConversationStoreVisible(store),
                      let runtime = store.projectionRuntimeID, let conversation = store.loadedConversationID else { continue }
                let item = ObservedConversation(runtimeId: runtime, conversationId: conversation)
                if !result.contains(item) { result.append(item) }
            }
        }
        return result.sorted {
            $0.runtimeId == $1.runtimeId ? $0.conversationId < $1.conversationId : $0.runtimeId < $1.runtimeId
        }
    }
}
