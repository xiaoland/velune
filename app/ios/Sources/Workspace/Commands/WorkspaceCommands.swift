import SwiftUI

struct WorkspaceCommands: Commands {
    @AppStorage(ConversationPreferences.sendKey) private var commandReturnSends = false
    @FocusedObject private var target: WorkspaceCommandTarget?
    @FocusedObject private var legacyWorkspace: WorkspaceController?

    private var workspace: WorkspaceController? {
        if let target { return target.workspace?.menuController }
        return legacyWorkspace?.model?.editing == nil ? legacyWorkspace : nil
    }

    private func perform(_ command: WorkspaceCommand) {
        if let target { target.workspace?.performMenuCommand(command) }
        else { workspace?.perform(command) }
    }

    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            items(.newConversation, .newConversationWindow, .newTab, .openConversation, .reopenClosedTab)
            Divider()
            items(.closeTab, .closeWindow)
        }
        CommandGroup(after: .textEditing) { items(.find, .searchConversations, .selectSidebarRows, .sidebarActions, .attach) }
        CommandMenu(L10n.text("会话")) {
            items(.submit, .steer, .stop, .stopSubAgents, .continueTurn, .compactContext, .sessionControl, .sideChat)
            Divider()
            items(.executionSettings, .chooseRuntime, .chooseModel, .chooseEffort, .choosePermission)
            items(.composerStatus, .composerQuota, .retainedInputs, .previousInput, .nextInput)
            Divider()
            items(.nextAttention, .reload)
        }
        CommandGroup(before: .windowArrangement) {
            items(.newWindow)
            Divider()
            items(.back, .forward)
            Divider()
            items(.splitRight, .splitDown, .closeSplit, .nextPane, .previousPane)
            Divider()
            items(.nextTab, .previousTab)
            Menu(L10n.text("组内标签页")) {
                items(.allTabs)
                Divider()
                items(.selectTab1, .selectTab2, .selectTab3, .selectTab4, .selectTab5, .selectTab6, .selectTab7, .selectTab8, .selectTab9)
            }
            items(.moveTabToNewWindow)
            Divider()
            items(.archivedConversations, .problems)
        }
        CommandGroup(before: .sidebar) {
            items(.commandPalette)
            Divider()
            items(.showList, .showOutline, .inlineOutline, .focusTranscript, .focusComposer, .showAgents, .showBackgroundTasks, .bottomArea, .editorOnly, .latest)
            Divider()
            if !WorkspaceCommand.legacyInterface { items(.settings) }
            items(.devices, .connectionSettings, .diagnosticsSettings, .telemetrySettings)
        }
        CommandGroup(replacing: .help) { items(.shortcutHelp) }
    }

    @ViewBuilder private func items(_ commands: WorkspaceCommand...) -> some View {
        let workspace = self.workspace
        ForEach(commands.filter { command in
            WorkspaceCommand.interfaceCommands.contains(command)
                && (![.steer, .sideChat].contains(command) || workspace?.canPerform(command) == true)
                && (command != .sessionControl || workspace?.model?.controlMenuAction != nil)
        }) { command in
            Group {
                if command == .editorOnly {
                    Toggle(command.title, isOn: Binding(
                        get: { workspace?.windowStore.layout.tools.editorOnly != nil },
                        set: { _ in perform(command) }
                    ))
                } else {
                    Button(command.title(for: workspace?.model)) { perform(command) }
                }
            }
            .keyboardShortcut(workspace == nil ? nil : command.shortcut(commandReturnSends: commandReturnSends))
            .disabled(workspace?.canPerform(command) != true)
        }
    }
}
