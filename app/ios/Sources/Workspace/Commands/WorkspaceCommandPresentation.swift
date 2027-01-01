import UIKit
import Combine

@MainActor
final class WorkspaceCommandPresentation: NSObject, UIAdaptivePresentationControllerDelegate {
    private enum Route: Equatable {
        case palette(PaletteMode)
        case shortcutHelp
        case devices
        case settings(WorkspaceCommand)
    }

    private weak var host: WorkspaceViewController?
    private let controller: WorkspaceController
    private var subscriptions = Set<AnyCancellable>()
    private weak var sheet: UIViewController?
    private var presentedRoute: Route?
    private var reflectingSidebar = false
    private var dismissing = false

    init(host: WorkspaceViewController) {
        self.host = host
        controller = host.controller
        super.init()
        controller.$palette.combineLatest(controller.$shortcutHelp, controller.$managingDevices, controller.$settingsDestination)
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.updateSheet() }
            .store(in: &subscriptions)
        controller.$sidebarVisible.removeDuplicates().dropFirst().sink { [weak self] visible in
            guard let self, !self.reflectingSidebar, let host = self.host else { return }
            if visible { host.show(.primary) }
            else if host.isCollapsed, host.traitCollection.userInterfaceIdiom == .pad { host.show(.secondary) }
            else { host.hide(.primary) }
        }.store(in: &subscriptions)
        controller.$searchFocusRequest.dropFirst().receive(on: DispatchQueue.main).sink { [weak host] _ in
            host?.focusListSearch()
        }.store(in: &subscriptions)
    }

    func reflectSidebarVisibility(_ visible: Bool) {
        guard visible != controller.sidebarVisible else { return }
        reflectingSidebar = true
        controller.sidebarVisible = visible
        reflectingSidebar = false
    }

    private var route: Route? {
        if let mode = controller.palette { return .palette(mode) }
        if controller.shortcutHelp { return .shortcutHelp }
        if let destination = controller.settingsDestination { return .settings(destination) }
        if controller.managingDevices { return .devices }
        return nil
    }

    private func updateSheet() {
        guard let host, !dismissing else { return }
        let route = route
        if let sheet {
            if route == presentedRoute { return }
            dismiss(sheet)
            return
        }
        guard host.presentedViewController == nil, let route else { return }
        let close: () -> Void = { [weak self] in self?.close(nil) }
        let next: UIViewController
        let size: CGSize
        switch route {
        case .palette(let mode):
            next = PaletteViewController(mode: mode, workspace: controller) { [weak self] action in
                self?.close(action)
            }
            size = CGSize(width: 560, height: 440)
        case .shortcutHelp:
            next = UINavigationController(rootViewController: ShortcutHelpViewController(close: close))
            size = CGSize(width: 560, height: 600)
        case .devices:
            next = UINavigationController(rootViewController: DevicesViewController(windowStore: controller.windowStore, close: close))
            size = CGSize(width: 620, height: 650)
        case .settings(let destination):
            next = SettingsViewController(windowStore: controller.windowStore, destination: destination, browsers: controller.lists, close: close)
            size = CGSize(width: 940, height: 700)
        }
        next.modalPresentationStyle = .formSheet
        next.preferredContentSize = size
        sheet = next
        presentedRoute = route
        next.presentationController?.delegate = self
        host.present(next, animated: true)
    }

    private func close(_ action: (() -> Void)?) {
        guard let sheet, !dismissing else { return }
        controller.palette = nil
        controller.shortcutHelp = false
        controller.managingDevices = false
        controller.settingsDestination = nil
        dismiss(sheet, then: action)
    }

    private func dismiss(_ sheet: UIViewController, then action: (() -> Void)? = nil) {
        dismissing = true
        sheet.dismiss(animated: true) { [weak self] in
            self?.sheet = nil
            self?.presentedRoute = nil
            self?.dismissing = false
            action?()
            self?.updateSheet()
            self?.controller.objectWillChange.send()
        }
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        sheet = nil
        presentedRoute = nil
        controller.palette = nil
        controller.shortcutHelp = false
        controller.managingDevices = false
        controller.settingsDestination = nil
    }
}
