import AppKit
import VeluneBindings

extension ConversationWindowModel {
    func canChooseLocalWorkingDirectory(_ input: ComposerContext) -> Bool {
        guard !input.usesCohubSpaces, input.store.device.peerID == nil, let runtime = input.nextTurnAgentID else { return false }
        return input.store.device.location(ofAgent: runtime) == .local
    }

    func chooseWorkingDirectory(_ input: ComposerContext) {
        guard input.canChangeWorkingDirectory, canChooseLocalWorkingDirectory(input) else { return }
        let conversation = input.store.loadedConversationID
        let panel = NSOpenPanel()
        panel.title = L10n.text("选择新会话的工作目录")
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        if let path = input.store.loadedConversationWorkingDirectory { panel.directoryURL = URL(fileURLWithPath: path, isDirectory: true) }
        if panel.runModal() == .OK, let url = panel.url {
            applyWorkingDirectory(url.standardizedFileURL.path, to: input, conversation: conversation)
        }
    }

    func enterWorkingDirectory(_ input: ComposerContext) {
        guard input.canChangeWorkingDirectory, !input.usesCohubSpaces, let owner = workingDirectoryWindow(input) else { return }
        let conversation = input.store.loadedConversationID
        let local = canChooseLocalWorkingDirectory(input)
        let alert = NSAlert()
        alert.messageText = L10n.text("输入工作目录")
        if let host = input.store.device.location(ofAgent: input.nextTurnAgentID).host {
            alert.informativeText = L10n.text("请输入 {value} 上的已有绝对目录；发送时检查。", host)
        } else if input.store.device.peerID != nil {
            alert.informativeText = L10n.text("请输入目标设备上的已有绝对目录；发送时检查。")
        } else {
            alert.informativeText = L10n.text("请输入已有目录的绝对路径，也可使用 ~/ 开头的路径；发送时检查。")
        }
        let use = alert.addButton(withTitle: L10n.text("使用"))
        alert.addButton(withTitle: L10n.text("取消")).keyEquivalent = "\u{1b}"
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 460, height: 24))
        field.placeholderString = L10n.text("绝对路径")
        field.setAccessibilityLabel(L10n.text("绝对路径"))
        field.stringValue = input.store.loadedConversationWorkingDirectory ?? ""
        let validation = DirectoryPathValidation(field: field, button: use)
        field.delegate = validation
        use.isEnabled = !validation.path.isEmpty
        alert.accessoryView = field
        alert.window.initialFirstResponder = field
        alert.beginSheetModal(for: owner) { response in
            guard response == .alertFirstButtonReturn, !validation.path.isEmpty else { return }
            let path = local ? (validation.path as NSString).expandingTildeInPath : validation.path
            self.applyWorkingDirectory(path, to: input, conversation: conversation)
        }
    }

    private func workingDirectoryWindow(_ input: ComposerContext) -> NSWindow? {
        input.model.textView?.window ?? window?.attachedSheet ?? window
    }

    private func applyWorkingDirectory(_ path: String, to input: ComposerContext, conversation: String?) {
        let current = composerContext(for: input.tab)
        guard current.store.loadedConversationID == conversation,
              current.nextTurnAgentID == input.nextTurnAgentID else { return }
        current.selectWorkingDirectory(path)
    }

    func chooseWorkspaceFolders(for input: ComposerContext, completion: @escaping ([String]) -> Void) {
        guard let window = workingDirectoryWindow(input) else { return }
        chooseRuntimeWorkspaceHostFolders(attachedTo: window, completion: completion)
    }

    func mountComposerWorkspace(paths: [String], for target: ComposerWorkspaceProvisionTarget,
                                completion: @escaping (ComposerWorkspaceProvisionTarget?) -> Void) {
        guard !paths.isEmpty, let input = workspaceInput(for: target) else { completion(nil); return }
        let request = WorkspaceProvisionRequest.hostMount(name: nil, hostPaths: paths, existingWorkspaceId: nil)
        input.store.device.runtimeWorkspaces.provision(runtimeId: target.presentation.runtime.id, request: request) { result in
            var retry = target
            switch result {
            case .success(.provisioned(let workspace)):
                self.selectProvisionedWorkspace(workspace, for: target)
                completion(nil)
                return
            case .success(.pending(let recovery, let failure)):
                retry.presentation.recovery = recovery
                retry.presentation.issue = .pending(failure)
            case .success(.approvalRequired(let detail)): retry.presentation.issue = .approval(detail)
            case .failure(let error): retry.presentation.issue = .failure(ResourceFailure(error).message)
            }
            guard self.workspaceInput(for: target) != nil else { completion(nil); return }
            retry.presentation.draft.hostPaths = paths
            completion(retry)
        }
    }

    func selectProvisionedWorkspace(_ workspace: RuntimeWorkspace, for target: ComposerWorkspaceProvisionTarget) {
        guard let path = workspace.roots.first?.runtimePath else { return }
        workspaceInput(for: target)?.selectWorkingDirectory(path)
    }

    private func workspaceInput(for target: ComposerWorkspaceProvisionTarget) -> ComposerContext? {
        guard conversationTabs.contains(where: { $0 === target.tab }) else { return nil }
        let current = composerContext(for: target.tab)
        guard current.store.loadedConversationID == target.conversationID,
              current.store.selectedConversationID == target.conversationID,
              current.nextTurnAgentID == target.harnessID,
              current.workspaceRuntime?.id == target.presentation.runtime.id else { return nil }
        return current
    }
}

struct ComposerWorkspaceProvisionTarget: Identifiable {
    var presentation: WorkspaceProvisionPresentation
    let tab: ConversationTab
    let conversationID: String?
    let harnessID: String?
    var id: UUID { presentation.id }

    @MainActor init(presentation: WorkspaceProvisionPresentation, input: ComposerContext) {
        self.presentation = presentation
        tab = input.tab
        conversationID = input.store.loadedConversationID
        harnessID = input.nextTurnAgentID
    }
}

@MainActor func chooseRuntimeWorkspaceHostFolders(attachedTo window: NSWindow? = nil,
                                                 completion: @escaping ([String]) -> Void) {
    let panel = NSOpenPanel()
    panel.title = L10n.text("选择要映射的宿主目录")
    panel.canChooseDirectories = true
    panel.canChooseFiles = false
    panel.allowsMultipleSelection = true
    let receive: (NSApplication.ModalResponse) -> Void = { response in
        if response == .OK { completion(panel.urls.map { $0.standardizedFileURL.path }) }
    }
    if let parent = window ?? NSApp.keyWindow { panel.beginSheetModal(for: parent, completionHandler: receive) }
    else { panel.begin(completionHandler: receive) }
}

@MainActor private final class DirectoryPathValidation: NSObject, NSTextFieldDelegate {
    let field: NSTextField
    let button: NSButton
    var path: String { field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines) }
    init(field: NSTextField, button: NSButton) { self.field = field; self.button = button }
    func controlTextDidChange(_ notification: Notification) { button.isEnabled = !path.isEmpty }
}
