import AppKit

@MainActor protocol AuxiliaryToolbarSource: AnyObject {
    var leadingToolbarItems: [NSToolbarItem.Identifier] { get }
    func toolbarControls() -> [AuxiliaryToolToolbar.Control]
    func attachToolbar(_ toolbar: AuxiliaryToolToolbar)
}

extension AuxiliaryToolbarSource {
    var leadingToolbarItems: [NSToolbarItem.Identifier] { [] }
    @MainActor func attachToolbar(_ toolbar: AuxiliaryToolToolbar) {
        toolbar.replace(with: toolbarControls(), leadingItems: leadingToolbarItems)
    }
}

@MainActor final class AuxiliaryToolToolbar: NSObject, NSToolbarDelegate {
    struct Control {
        let id: NSToolbarItem.Identifier
        let title: String
        let view: NSView

        init(_ id: String, _ title: String, _ view: NSView) {
            self.id = NSToolbarItem.Identifier(id)
            self.title = title
            self.view = view
        }
    }

    let toolbar: NSToolbar
    private var controls: [Control] = []
    private var leadingItems: [NSToolbarItem.Identifier] = []

    init(identifier: String) {
        toolbar = NSToolbar(identifier: NSToolbar.Identifier(identifier))
        super.init()
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
    }

    func replace(with controls: [Control], leadingItems: [NSToolbarItem.Identifier] = []) {
        guard leadingItems != self.leadingItems || controls.map(\.id) != self.controls.map(\.id)
                || !zip(controls, self.controls).allSatisfy({ $0.0.view === $0.1.view }) else { return }
        toolbar.itemIdentifiers = []
        self.controls = controls
        self.leadingItems = leadingItems
        toolbar.itemIdentifiers = toolbarDefaultItemIdentifiers(toolbar)
    }

    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        leadingItems + [.flexibleSpace] + controls.map(\.id)
    }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        toolbarDefaultItemIdentifiers(toolbar)
    }

    func toolbar(_ toolbar: NSToolbar, itemForItemIdentifier identifier: NSToolbarItem.Identifier,
                 willBeInsertedIntoToolbar flag: Bool) -> NSToolbarItem? {
        guard let control = controls.first(where: { $0.id == identifier }) else { return nil }
        if let search = control.view as? NSSearchField {
            search.removeFromSuperview()
            let item = NSSearchToolbarItem(itemIdentifier: identifier)
            item.label = control.title
            item.searchField = search
            return item
        }
        let item = NSToolbarItem(itemIdentifier: identifier)
        item.label = control.title
        item.paletteLabel = control.title
        item.toolTip = control.title
        item.autovalidates = false
        let view = control.view
        view.removeFromSuperview()
        view.translatesAutoresizingMaskIntoConstraints = true
        let size = view.fittingSize
        view.setFrameSize(NSSize(width: max(size.width, 22), height: max(size.height, 22)))
        item.view = view
        return item
    }
}
