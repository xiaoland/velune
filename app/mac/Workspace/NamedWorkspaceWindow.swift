import AppKit

struct NamedWorkspaceWindow: Codable, Equatable {
    let id: String
    let name: String
}

extension SavedWindowLayout {
    func forNewWindow() -> Self {
        var copy = self
        let activePanes = panes.filter { layout.paneIDs.contains($0.key) }
        let ids = Dictionary(uniqueKeysWithValues: activePanes.values.flatMap(\.tabs).map { ($0, UUID()) })
        func rekey<Value>(_ items: [UUID: Value]) -> [UUID: Value] {
            Dictionary(uniqueKeysWithValues: items.compactMap { id, value in ids[id].map { ($0, value) } })
        }
        copy.panes = activePanes.mapValues { pane in
            SavedPane(tabs: pane.tabs.compactMap { ids[$0] }, selected: ids[pane.selected] ?? pane.selected)
        }
        copy.conversations = rekey(conversations)
        copy.artifacts = artifacts.map(rekey)
        copy.creationTargets = creationTargets.map(rekey)
        copy.creationChoices = creationChoices.map(rekey)
        copy.drafts = drafts.map(rekey)
        copy.conversationDevices = conversationDevices.map(rekey)
        copy.conversationTitles = conversationTitles.map(rekey)
        return copy
    }
}

extension WorkspaceWindows {
    func editName(of model: ConversationWindowModel, asCopy: Bool) {
        guard let window = model.window, window.attachedSheet == nil else { return }
        let alert = NSAlert()
        alert.messageText = model.namedWindow != nil && !asCopy ? L10n.text("重命名窗口") : L10n.text("保存窗口")
        let name = NSTextField(frame: NSRect(x: 0, y: 0, width: 260, height: 24))
        name.placeholderString = L10n.text("窗口名称")
        name.stringValue = model.namedWindow?.name ?? ""
        alert.accessoryView = name
        alert.window.initialFirstResponder = name
        alert.addButton(withTitle: L10n.text("保存"))
        alert.addButton(withTitle: L10n.text("取消"))
        alert.beginSheetModal(for: window) { [weak model] response in
            guard response == .alertFirstButtonReturn else { return }
            model?.saveWindow(named: name.stringValue, asCopy: asCopy)
        }
    }

    func confirmDelete(_ entry: NamedWorkspaceWindow) {
        let alert = NSAlert()
        alert.messageText = L10n.text("删除已保存窗口？")
        alert.informativeText = entry.name
        alert.addButton(withTitle: L10n.text("取消"))
        alert.addButton(withTitle: L10n.text("删除"))
        if let window = commandKeyWindow, window.attachedSheet == nil {
            alert.beginSheetModal(for: window) { [weak self] response in
                if response == .alertSecondButtonReturn { self?.deleteNamed(entry.id) }
            }
        } else if alert.runModal() == .alertSecondButtonReturn { deleteNamed(entry.id) }
    }
}

extension ConversationWindowModel {
    func saveWindow(named name: String, asCopy: Bool) {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard acceptsWorkspacePersistence, kind == .workspace, !name.isEmpty else { return }
        namedWindow = NamedWorkspaceWindow(id: (asCopy ? nil : namedWindow?.id) ?? UUID().uuidString, name: name)
        persistWorkspace()
    }
}
