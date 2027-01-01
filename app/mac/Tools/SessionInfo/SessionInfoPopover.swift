import AppKit
import VeluneBindings

/// The default way to open session info: a popover pinned to the conversation that was right-clicked.
/// Its dock button hands the same content to the tool dock, where it follows the focused conversation instead.
@MainActor final class SessionInfoPopover: NSObject, NSPopoverDelegate {
    private static var current: SessionInfoPopover?
    private var popover: NSPopover?

    static func present(window model: ConversationWindowModel, store: ConversationStore, conversationID: String) {
        current?.popover?.performClose(nil)
        guard let host = model.window?.contentView, let hostWindow = host.window else { return }
        let presenter = SessionInfoPopover()
        let popover = NSPopover()
        popover.behavior = .transient
        popover.delegate = presenter
        popover.contentViewController = SessionInfoPopoverController(model: model, store: store, conversationID: conversationID) {
            [weak presenter] in presenter?.popover?.performClose(nil)
        }
        presenter.popover = popover
        current = presenter
        let point = host.convert(hostWindow.convertPoint(fromScreen: NSEvent.mouseLocation), from: nil)
        popover.show(relativeTo: NSRect(x: point.x, y: point.y, width: 1, height: 1), of: host, preferredEdge: .maxX)
    }

    func popoverDidClose(_ notification: Notification) {
        if Self.current === self { Self.current = nil }
        popover = nil
    }
}

@MainActor private final class SessionInfoPopoverController: NSViewController {
    private let model: ConversationWindowModel
    private let store: ConversationStore
    private let conversationID: String
    private let close: () -> Void

    init(model: ConversationWindowModel, store: ConversationStore, conversationID: String, close: @escaping () -> Void) {
        self.model = model
        self.store = store
        self.conversationID = conversationID
        self.close = close
        super.init(nibName: nil, bundle: nil)
        preferredContentSize = NSSize(width: 380, height: 480)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let title = ToolUI.label(store.conversation(id: conversationID)?.title ?? L10n.text("会话信息"))
        title.font = .systemFont(ofSize: NSFont.systemFontSize, weight: .semibold)
        let dock = WorkspaceActionButton(symbol: "rectangle.righthalf.inset.filled", label: L10n.text("停靠会话信息"))
        dock.identifier = .init("session-info-dock")
        dock.toolTip = L10n.text("停靠到边上")
        dock.perform = { [weak self, weak dock] in
            guard let self, let dock else { return }
            let menu = NSMenu()
            for side in DockSide.allCases {
                menu.addItem(ClosureMenuItem(L10n.text("停靠在{value}", side.title)) { [weak self] in
                    guard let self else { return }
                    close()
                    model.choose(.place(.docked(side)), for: .sessionInfo)
                })
            }
            menu.popUp(positioning: nil, at: NSPoint(x: 0, y: dock.bounds.maxY), in: dock)
        }
        let header = ToolUI.row(title, dock)
        header.translatesAutoresizingMaskIntoConstraints = false
        let content = SessionInfoViewController(store: store, conversationID: conversationID)
        addChild(content)
        content.view.translatesAutoresizingMaskIntoConstraints = false
        let root = NSView()
        root.addSubview(header)
        root.addSubview(content.view)
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: root.topAnchor, constant: 8),
            header.leadingAnchor.constraint(equalTo: root.leadingAnchor, constant: 12),
            header.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -8),
            dock.widthAnchor.constraint(equalToConstant: 22),
            dock.heightAnchor.constraint(equalToConstant: 22),
            content.view.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 4),
            content.view.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            content.view.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            content.view.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
        view = root
    }
}
