import AppKit
import VeluneBindings

extension ConversationMenu {
    static func projectFacts(_ device: DeviceStore) -> ConversationMenuProjects {
        ConversationMenuProjects(paths: catalog(device).map(\.path), folderPicker: true)
    }

    private static func catalog(_ device: DeviceStore) -> [ConversationProject] {
        (DeviceHub.shared?.localStore ?? device).directory.projects
    }

    static func projectItems(window: ConversationWindowModel, device: DeviceStore, targets: [Target],
                             resolved: [Operation], refresh: @escaping () -> [Target]) -> [Item] {
        let catalog = catalog(device)
        let revalidate: (Operation, [Target]) -> Bool = { operation, rows in
            stillApplies(operation, to: targets, current: rows, projects: projectFacts(device))
        }
        return resolved.flatMap { operation -> [Item] in
            let blocked = help(operation.blocked)
            switch operation.action {
            case .moveToProject:
                let choices = conversationMenuProjectDestinations(
                    current: operation.targets.map { $0.value.project }, paths: catalog.map(\.path))
                let canUnassign = operation.targets.contains { $0.value.project != nil }
                guard !choices.isEmpty || canUnassign else { return [] }
                return [Item(.moveToProject, L10n.text("移到项目…"), help: blocked) {
                    let names = choices.map { ConversationBrowser.projectName($0, projects: catalog) }
                    let counts = Dictionary(grouping: names, by: { $0 }).mapValues(\.count)
                    var labels = zip(choices, names).map { id, name in
                        counts[name] == 1 ? name : L10n.text("{0}（{1}）", name, id)
                    }
                    if canUnassign { labels.append(L10n.text("移到「未归属」")) }
                    choose(in: window.window, title: L10n.text("移到项目…"), labels: labels) { index in
                        guard revalidate(operation, refresh()) else { return }
                        if choices.indices.contains(index) {
                            organize(operation.targets, .moveToProject(path: choices[index]))
                        } else if canUnassign && index == choices.count {
                            operation.targets.first?.store.organizeProjectMove(operation.targets.map(\.value), selection: .unassigned)
                        }
                    }
                }]
            case .resetProject:
                return [Item(.resetProject, L10n.text("移回工作目录所在项目"), help: blocked) {
                    guard revalidate(operation, refresh()) else { return }
                    organize(operation.targets, .moveToProject(path: nil))
                }]
            default:
                return []
            }
        }
    }

    static func choose(in window: NSWindow?, title: String, labels: [String], select: @escaping @MainActor (Int) -> Void) {
        guard let window, !labels.isEmpty else { return }
        let alert = NSAlert()
        alert.messageText = title
        let picker = NSPopUpButton(frame: NSRect(x: 0, y: 0, width: 300, height: 28), pullsDown: false)
        // NSMenu titles are not unique; add items individually so identically
        // named projects remain distinct choices.
        for label in labels { picker.menu?.addItem(NSMenuItem(title: label, action: nil, keyEquivalent: "")) }
        picker.selectItem(at: 0)
        alert.accessoryView = picker
        alert.addButton(withTitle: L10n.text("确定"))
        alert.addButton(withTitle: L10n.text("取消"))
        alert.beginSheetModal(for: window) { result in
            if result == .alertFirstButtonReturn, picker.indexOfSelectedItem >= 0 { select(picker.indexOfSelectedItem) }
        }
    }
}
