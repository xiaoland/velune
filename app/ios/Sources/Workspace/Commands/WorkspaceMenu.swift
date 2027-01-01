import SwiftUI
import UIKit

extension WorkspaceCommand {
    #if DEBUG
    static let legacyInterface = ProcessInfo.processInfo.arguments.contains("--legacy-ui") || ProcessInfo.processInfo.arguments.contains("--preview")
    #else
    static let legacyInterface = false
    #endif

    @MainActor static let interfaceCommands: [Self] = {
        if UIDevice.current.userInterfaceIdiom == .pad && !legacyInterface { return allCases }
        return allCases.filter { command in
            if legacyInterface, [.allTabs, .archivedConversations, .focusTranscript, .attach, .connectionSettings,
                                 .diagnosticsSettings, .telemetrySettings].contains(command) { return false }
            return command != .bottomArea && command != .editorOnly
        }
    }()

    static let menuOrder: [Menu] = [.file, .edit, .conversation, .window, .view, .help]

    @MainActor
    func keyCommand(_ shortcut: KeyboardShortcut, action: Selector) -> UIKeyCommand {
        UIKeyCommand(title: title, action: action, input: shortcut.keyInput, modifierFlags: shortcut.keyModifiers,
                     propertyList: rawValue, discoverabilityTitle: title)
    }

    init?(_ command: UICommand) {
        guard command.action == #selector(WorkspaceViewController.runWorkspaceCommand(_:)),
              let id = command.propertyList as? String else { return nil }
        self.init(rawValue: id)
    }
}

extension KeyboardShortcut {
    var keyInput: String {
        switch key {
        case .return: "\r"
        case .leftArrow: UIKeyCommand.inputLeftArrow
        case .rightArrow: UIKeyCommand.inputRightArrow
        case .downArrow: UIKeyCommand.inputDownArrow
        default: String(key.character)
        }
    }

    var keyModifiers: UIKeyModifierFlags {
        var flags = UIKeyModifierFlags()
        if modifiers.contains(.command) { flags.insert(.command) }
        if modifiers.contains(.control) { flags.insert(.control) }
        if modifiers.contains(.shift) { flags.insert(.shift) }
        if modifiers.contains(.option) { flags.insert(.alternate) }
        return flags
    }
}

extension WorkspaceViewController {
    /// Menu validation and dispatch use the same scene and modal ownership.
    var menuController: WorkspaceController? {
        guard presentedViewController == nil, controller.palette == nil, !controller.shortcutHelp,
              !controller.managingDevices, controller.settingsDestination == nil, !controller.problems,
              controller.linkMatches == nil, controller.model?.editing == nil else { return nil }
        return controller
    }

    @discardableResult
    func performMenuCommand(_ command: WorkspaceCommand) -> Bool {
        guard let controller = menuController, controller.canPerform(command) else { return false }
        controller.perform(command)
        return true
    }

    @objc func runWorkspaceCommand(_ sender: UICommand) {
        if let command = WorkspaceCommand(sender) { performMenuCommand(command) }
    }

    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        if action == #selector(runWorkspaceCommand(_:)) {
            guard let controller = menuController else { return false }
            if let sender = sender as? UICommand, let command = WorkspaceCommand(sender) {
                return controller.canPerform(command)
            }
        }
        return super.canPerformAction(action, withSender: sender)
    }

    // SwiftUI owns every primary shortcut. Keep just the aliases in UIKit.
    override var keyCommands: [UIKeyCommand]? {
        let aliases = WorkspaceCommand.interfaceCommands.compactMap { item in
            item.alternateShortcut.map { item.keyCommand($0, action: #selector(runWorkspaceCommand(_:))) }
        }
        return (super.keyCommands ?? []) + aliases
    }
}

/// Local commands belong to the list's responder chain. The search field and
/// composer use their own Return and Delete behavior.
final class SidebarCommandList: UICollectionView {
    var currentSelection: (() -> SidebarSelection)?
    var deleteSelection: ((SidebarSelection) -> Void)?

    private var selection: SidebarSelection { currentSelection?() ?? SidebarSelection([]) }

    override var keyCommands: [UIKeyCommand]? {
        var commands = super.keyCommands ?? []
        if selection.canRename, !isEditing {
            let rename = UIKeyCommand(title: L10n.text("重命名会话"), action: #selector(renameRow), input: "\r", modifierFlags: [])
            rename.wantsPriorityOverSystemBehavior = true
            commands.append(rename)
        }
        if selection.canDelete {
            commands.append(UIKeyCommand(title: L10n.text("删除选中的会话"), action: #selector(deleteRows), input: UIKeyCommand.inputDelete,
                                         modifierFlags: .command))
        }
        return commands
    }

    @objc private func renameRow() { selection.rename() }
    @objc private func deleteRows() { deleteSelection?(selection) }
}
