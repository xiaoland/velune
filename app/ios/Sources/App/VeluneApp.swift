import SwiftUI
import UIKit

@main
struct VeluneApp: App {
    @UIApplicationDelegateAdaptor(SceneLifecycle.self) private var lifecycle
    @StateObject private var directory = DeviceDirectory()
    init() {
        #if DEBUG
        if MarkdownLabMode.requested == nil { Acceptance.start() }
        #endif
    }
    var body: some Scene {
        WindowGroup("Velune", id: "workspace", for: WindowRoute.self) { $route in
            #if DEBUG
            if let mode = MarkdownLabMode.requested {
                MarkdownLabHost(mode: mode)
            } else if ProcessInfo.processInfo.arguments.contains("--preview-side-chat") ||
                        ProcessInfo.processInfo.arguments.contains("--preview-composer") {
                SideChatListPreview()
            } else if ProcessInfo.processInfo.arguments.contains("--preview-account-quota") {
                ComposerQuotaPreview()
            } else if ProcessInfo.processInfo.arguments.contains("--preview-devices") {
                DeviceSettingsPreview(page: .devices)
            } else if ProcessInfo.processInfo.arguments.contains("--preview-connection") {
                DeviceSettingsPreview(page: .connection)
            } else if ProcessInfo.processInfo.arguments.contains("--preview") {
                PreviewWorkspace()
            } else if ProcessInfo.processInfo.arguments.contains("--legacy-ui") {
                WorkWindow(route: route, directory: directory)
            } else {
                UIKitWindow(route: route, directory: directory)
            }
            #else
            UIKitWindow(route: route, directory: directory)
            #endif
        } defaultValue: { WindowRoute() }
        .environment(\.locale, L10n.language == .system ? .autoupdatingCurrent : Locale(identifier: L10n.language.rawValue))
        .commands { WorkspaceCommands() }
    }
}

@MainActor
final class SceneLifecycle: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication, didDiscardSceneSessions sceneSessions: Set<UISceneSession>) {
        for session in sceneSessions { WindowStore.discardScene(session.persistentIdentifier) }
    }
}

/// A window's UIKit interface inside the scene SwiftUI provides.
private struct UIKitWindow: View {
    let route: WindowRoute
    let directory: DeviceDirectory
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismissWindow) private var dismissWindow
    @Environment(\.supportsMultipleWindows) private var multipleWindows
    @StateObject private var commands = WorkspaceCommandTarget()
    @State private var pendingURL: URL?
    var body: some View {
        WorkspaceHost(route: route, directory: directory, pendingURL: $pendingURL, language: L10n.language,
                      openWindow: { [openWindow] in openWindow(id: "workspace", value: $0) },
                      dismissWindow: { [dismissWindow] in dismissWindow() },
                      supportsMultipleWindows: multipleWindows, workspaceChanged: commands.setWorkspace)
            .focusedSceneObject(commands)
            .ignoresSafeArea()
            .onOpenURL { url in if url.scheme?.lowercased() == "agents" { pendingURL = url } }
    }
}
