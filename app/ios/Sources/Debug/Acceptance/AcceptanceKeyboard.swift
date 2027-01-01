#if DEBUG
import SwiftUI
import UIKit

extension Acceptance {
    /// Acceptance runs without a Magic Keyboard attached: text input gets an
    /// empty input view and no shortcut bar, so focusing a field never covers
    /// the window with the on-screen keyboard.
    static func suppressSoftwareKeyboard() {
        for name in [UITextField.textDidBeginEditingNotification, UITextView.textDidBeginEditingNotification] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: nil) { note in
                let input = note.object as? UIResponder
                MainActor.assumeIsolated { suppressKeyboard(input) }
            }
        }
        NotificationCenter.default.addObserver(forName: UIResponder.keyboardDidChangeFrameNotification, object: nil, queue: nil) { note in
            let end = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect ?? .zero
            let screen = (note.object as? UIScreen)?.bounds ?? .zero
            MainActor.assumeIsolated { keyboardHeight = screen.intersection(end).height }
        }
    }
    /// How much of the screen the on-screen keyboard (or its shortcut bar) covers, for the dump.
    static private(set) var keyboardHeight: CGFloat = 0
    private static let noKeyboard = UIView(frame: .zero)
    private static func suppressKeyboard(_ input: UIResponder?) {
        let item: UITextInputAssistantItem
        switch input {
        case let field as UITextField where field.inputView !== noKeyboard:
            field.inputView = noKeyboard
            item = field.inputAssistantItem
        case let view as UITextView where view.inputView !== noKeyboard:
            view.inputView = noKeyboard
            item = view.inputAssistantItem
        default: return
        }
        item.leadingBarButtonGroups = []
        item.trailingBarButtonGroups = []
        input?.reloadInputViews()
    }

    private static func responderWindow(_ responder: UIResponder?) -> UIWindow? {
        if let view = responder as? UIView { return view.window }
        if let controller = responder as? UIViewController { return controller.viewIfLoaded?.window }
        return (responder as? UIWindowScene)?.keyWindow
    }

    private static func currentResponder() -> UIResponder? {
        let capture = AcceptanceResponderCapture()
        UIApplication.shared.sendAction(#selector(UIResponder.captureAcceptanceResponder(_:)), to: nil, from: capture, for: nil)
        return capture.responder
    }

    static var activeRoot: RootViewController? {
        let foreground = roots.allObjects.filter { $0.viewIfLoaded?.window?.windowScene?.activationState == .foregroundActive }
        if foreground.count == 1 { return foreground[0] }
        if let window = responderWindow(currentResponder()) {
            return foreground.first { $0.viewIfLoaded?.window === window }
        }
        let keyed = foreground.filter { $0.viewIfLoaded?.window?.isKeyWindow == true }
        return keyed.count == 1 ? keyed[0] : nil
    }

    static func modifiers(_ names: [String]?) -> UIKeyModifierFlags? {
        var flags: UIKeyModifierFlags = []
        for name in names ?? [] {
            switch name.lowercased() {
            case "command", "cmd": flags.insert(.command)
            case "shift": flags.insert(.shift)
            case "option", "alt": flags.insert(.alternate)
            case "control", "ctrl": flags.insert(.control)
            default: return nil
            }
        }
        return flags
    }

    static func runKeyCommand(_ step: Step, root: RootViewController) {
        let input: String
        let matchesResponder: (UIKeyCommand) -> Bool
        let matchesMenu: (WorkspaceCommand) -> Bool
        switch (step.input, step.name) {
        case (let value?, nil):
            guard let flags = modifiers(step.modifiers) else { return log("keycommand: unknown modifier") }
            input = value
            let keys = ["return": "\r", "escape": UIKeyCommand.inputEscape, "up": UIKeyCommand.inputUpArrow,
                        "down": UIKeyCommand.inputDownArrow, "left": UIKeyCommand.inputLeftArrow,
                        "right": UIKeyCommand.inputRightArrow, "delete": UIKeyCommand.inputDelete]
            let key = keys[value.lowercased()] ?? value
            matchesResponder = { $0.input == key && $0.modifierFlags == flags }
            func matches(_ shortcut: KeyboardShortcut?) -> Bool {
                shortcut?.keyInput == key && shortcut?.keyModifiers == flags
            }
            matchesMenu = { matches($0.shortcut) || matches($0.alternateShortcut) }
        case (nil, let name?):
            input = name
            matchesResponder = { $0.propertyList as? String == name }
            matchesMenu = { $0.rawValue == name }
        default: return log("keycommand: specify input or menu command name")
        }

        if let first = currentResponder() {
            guard responderWindow(first) === root.viewIfLoaded?.window else { return log("keycommand: responder outside active window") }
            var responder: UIResponder? = first
            while let current = responder {
                if let binding = current.keyCommands?.first(where: matchesResponder) {
                    return send(binding, from: first, input: input)
                }
                responder = current.next
            }
        }

        guard let command = WorkspaceCommand.interfaceCommands.first(where: matchesMenu) else {
            return log("keycommand \(input): no binding")
        }
        let sent = root.acceptanceWorkspace?.performMenuCommand(command) == true
        log("keycommand \(input) source=menu title=\(command.title) sent=\(sent)")
    }

    private static func send(_ command: UIKeyCommand, from first: UIResponder, input: String) {
        guard let action = command.action, let validated = command.copy() as? UICommand,
              let target = first.target(forAction: action, withSender: validated) as? UIResponder else {
            return log("keycommand \(input) source=responder sent=false reason=unavailable")
        }
        target.validate(validated)
        guard !validated.attributes.contains(.disabled) else { return log("keycommand \(input) source=responder sent=false reason=disabled") }
        let sent = UIApplication.shared.sendAction(action, to: target, from: validated, for: nil)
        log("keycommand \(input) source=responder title=\(validated.title) sent=\(sent)")
    }
}

@MainActor
private final class AcceptanceResponderCapture: NSObject {
    weak var responder: UIResponder?
}

private extension UIResponder {
    @objc func captureAcceptanceResponder(_ sender: AcceptanceResponderCapture) { sender.responder = self }
}
#endif
