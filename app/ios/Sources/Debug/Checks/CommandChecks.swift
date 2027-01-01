#if DEBUG
import SwiftUI

extension PreviewData {
    static func validateCommands(in destination: WindowStore, next second: ConversationTarget) {
        for command in WorkspaceCommand.allCases {
            assert(!command.title.isEmpty && !command.searchTerms.isEmpty)
        }
        assert(WorkspaceCommand.allCases.compactMap(\.tabPosition) == Array(1...9))
        assert(WorkspaceCommand.submit.shortcut(commandReturnSends: false) == nil)
        assert(WorkspaceCommand.steer.shortcut(commandReturnSends: false)?.modifiers == .command)
        if !WorkspaceCommand.legacyInterface {
            assert(WorkspaceCommand.submit.shortcut(commandReturnSends: true)?.modifiers == .command)
            assert(WorkspaceCommand.steer.shortcut(commandReturnSends: true)?.modifiers == [.command, .option])
        }
        assert(WorkspaceCommand.commandPalette.alternateShortcut?.key == "p")
        let commands = WorkspaceController(windowStore: destination, preview: ConversationBrowserModel(client: destination.client, peer: "preview"))
        assert(commands.canPerform(.forward) && !commands.canPerform(.back))
        commands.perform(.forward)
        assert(destination.selected == second && !commands.canPerform(.forward))
        commands.perform(.forward)
        assert(destination.selected == second && commands.canPerform(.back))
        assert(commands.canPerform(.selectTab9) && !commands.canPerform(.selectTab2))
        assert(!commands.canPerform(.closeWindow))
        var closed = false
        commands.dismissWindow = { closed = true }
        commands.supportsMultipleWindows = true
        assert(commands.canPerform(.closeWindow))
        commands.supportsMultipleWindows = false
        commands.perform(.closeWindow)
        assert(!closed, "A previously enabled command must recheck its target at execution")
        print("PASS iOS command eligibility, navigation and focus changes")
    }
}
#endif
