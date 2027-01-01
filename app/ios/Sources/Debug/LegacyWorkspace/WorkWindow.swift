#if DEBUG
import SwiftUI

struct WorkWindow: View {
    @StateObject private var windowStore: WindowStore
    @Environment(\.scenePhase) private var phase
    @Environment(\.openWindow) private var openWindow
    @Environment(\.supportsMultipleWindows) private var multipleWindows
    @State private var showingProblems = false
    @State private var pendingURL: URL?
    init(route: WindowRoute, directory: DeviceDirectory) {
        _windowStore = StateObject(wrappedValue: WindowStore(route: route, directory: directory))
    }
    var body: some View {
        Group {
            if windowStore.directory.state == nil {
                NavigationStack {
                    ProgressView(L10n.text("连接设备…"))
                        .toolbar { ProblemsButton() }
                }
            } else if windowStore.directory.peers.isEmpty { DevicesView(windowStore: windowStore) }
            else { WorkspaceView(windowStore: windowStore, pendingURL: $pendingURL) }
        }
        .sheet(isPresented: $showingProblems) { ProblemsView() }
        .onChange(of: phase, initial: true) { _, value in windowStore.setActive(value == .active) }
        .onChange(of: windowStore.directory.peers.map(\.peerId)) { _, _ in windowStore.setActive(phase == .active) }
        .onOpenURL { url in
            guard url.scheme?.lowercased() == "agents" else { return }
            pendingURL = url
        }
    }
}
#endif
