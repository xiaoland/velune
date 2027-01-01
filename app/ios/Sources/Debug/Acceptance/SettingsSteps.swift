#if DEBUG
import UIKit

extension Acceptance {
    static func checkPairing(_ step: Step, windowStore: WindowStore?) async {
        guard let windowStore, let peer = step.name, !peer.isEmpty, let code = step.text, !code.isEmpty else {
            return log("pair-check: missing device, peer or code")
        }
        do {
            let state = try await windowStore.client.service { try $0.readState() }
            let matches = state.outgoingPairings.contains { $0.peerId == peer && $0.verificationCode == code }
            log("pair-check match=\(matches)")
        } catch { log("pair-check failed \(error)") }
    }

    static func handleProblem(_ step: Step, root: RootViewController?, controller: WorkspaceController?) {
        guard let page = root?.acceptancePages.last?.page as? DeviceProblemsViewController else {
            return log("problem: no visible problems page")
        }
        let peer = controller?.windowStore.filter
        switch (step.name, step.text) {
        case ("open-source", let source?):
            let id = page.acceptanceProblemRow(source: source, peer: peer)
            if let id { page.select(id) }
            log("problem open \(source) found=\(id != nil)")
        case ("recover", let label?):
            let id = page.acceptanceRecoveryRow(label: L10n.text(label), peer: peer)
            if let id { page.select(id) }
            log("problem recover \(label) available=\(id != nil)")
        case ("close", _):
            controller?.settingsDestination = nil
            controller?.problems = false
        default: log("problem: missing action or selection")
        }
    }

    static func pair(_ step: Step, windowStore: WindowStore?) async {
        guard let windowStore, let invite = step.text else { return log("pair: no device store") }
        do {
            let pairing = try await windowStore.client.service { try $0.beginPairing(encoded: invite) }
            log("pair began peer=\(pairing.peerId.prefix(8))")
        } catch { log("pair failed \(error)") }
    }

    static func filterByPeer(_ step: Step, windowStore: WindowStore?) {
        // Shows one device in the list; "all" shows every device.
        guard let windowStore, let prefix = step.text else { return log("peer: no text") }
        if prefix == "all" { windowStore.filter = nil; return log("peer all") }
        guard let contact = windowStore.directory.peers.first(where: { $0.peerId.hasPrefix(prefix) || $0.name == prefix }) else { return log("peer: no match") }
        windowStore.filter = contact.peerId
        log("peer \(contact.name)")
    }

    static func setDeviceEnabled(_ step: Step, windowStore: WindowStore?) async {
        // Turns a paired device on or off (`name: "off"`), as the device settings' switch does.
        guard let windowStore, let prefix = step.text,
              let contact = windowStore.directory.state?.contacts.first(where: { $0.peerId.hasPrefix(prefix) }) else { return log("enable: no match") }
        let enabled = step.name != "off"
        do {
            try await windowStore.client.service { try $0.setDeviceEnabled(peerId: contact.peerId, enabled: enabled) }
            log("enable \(contact.peerId.prefix(8)) \(enabled)")
        } catch { log("enable failed \(error)") }
    }

    static func tapRow(_ step: Step, root: RootViewController?) {
        // Selects a row of the innermost visible settings page by id, or by a peer id prefix, as a tap does.
        guard let page = root?.acceptancePages.last?.page as? DeviceSettingsListController, let id = step.text else { return log("row: no settings page") }
        let ids = page.acceptanceRows.compactMap { $0["id"] as? String }
        guard let match = ids.first(where: { $0 == id }) ?? ids.first(where: { $0.hasPrefix(id) }) else { return log("row \(id): not among \(ids)") }
        page.select(match)
        log("row \(match) on \(type(of: page))")
    }

    static func setLanguage(_ step: Step, root: RootViewController?) {
        // Switches the interface language, as the General settings menu does.
        guard let language = step.text.flatMap(InterfaceLanguage.init(rawValue:)) else { return log("language: expected one of \(InterfaceLanguage.allCases.map(\.rawValue))") }
        // The menu closes settings before switching; do the same so the rebuilt window starts clean.
        root?.acceptancePages.first { $0.container is SettingsViewController }?.container.dismiss(animated: false)
        L10n.select(language)
        log("language \(language.rawValue)")
    }

    static func tapAlert(_ step: Step, root: RootViewController?) {
        // Answers the visible alert with the action titled step.text, as a tap does.
        guard let alert = root?.acceptancePages.last?.page as? UIAlertController, let title = step.text,
              let action = alert.actions.first(where: { $0.title == title }) else { return log("alert: no \(step.text ?? "") action") }
        typealias Handler = @convention(block) (UIAlertAction) -> Void
        let handler = action.value(forKey: "handler").map { unsafeBitCast($0 as AnyObject, to: Handler.self) }
        alert.dismiss(animated: true) { handler?(action) }
        log("alert \(title)")
    }

    static func forget(_ step: Step, windowStore: WindowStore?) async {
        // Removes a trusted device by peer id prefix, as confirming "Remove" does.
        guard let windowStore, let prefix = step.text, let peer = windowStore.directory.trustedMembers.first(where: { $0.peerId.hasPrefix(prefix) })?.peerId
            ?? windowStore.directory.state?.contacts.first(where: { $0.peerId.hasPrefix(prefix) })?.peerId else { return log("forget: no match") }
        windowStore.perform { try await $0.forget(peer) }
        log("forget \(peer.prefix(8))")
    }

    static func setAppearance(_ step: Step) {
        // Forces the app's own windows light or dark (`system` undoes it);
        // the device's setting stays as the user left it.
        let style: UIUserInterfaceStyle = switch step.text { case "dark": .dark; case "light": .light; default: .unspecified }
        for scene in UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene }) {
            for window in scene.windows { window.overrideUserInterfaceStyle = style }
        }
        log("appearance \(step.text ?? "system")")
    }
}
#endif
