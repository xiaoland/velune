import AppKit

@MainActor final class ToolbarButtonView: NSButton {
    var perform: (() -> Void)?
    var contextMenu: (() -> NSMenu?)?

    /// Called with the press and the current drag event; returns true once the drag has started.
    var dragBegan: ((NSEvent, NSEvent) -> Bool)?

    override func mouseDown(with event: NSEvent) {
        guard dragBegan != nil, isEnabled else { return super.mouseDown(with: event) }
        while let next = window?.nextEvent(matching: [.leftMouseDragged, .leftMouseUp]) {
            if next.type == .leftMouseUp { return performClick(nil) }
            if dragBegan?(event, next) == true { return }
        }
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        contextMenu?() ?? super.menu(for: event)
    }

    init(symbol: String, label: String, identifier: String, toggles: Bool) {
        super.init(frame: .zero)
        bezelStyle = .toolbar
        setButtonType(toggles ? .pushOnPushOff : .momentaryPushIn)
        image = NSImage(systemSymbolName: symbol, accessibilityDescription: label)
        imagePosition = .imageOnly
        setAccessibilityLabel(label)
        setAccessibilityIdentifier(identifier)
        target = self
        action = #selector(clicked)
        sizeToFit()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func clicked() { perform?() }

    func set(symbol: String, label: String) {
        guard symbol != symbolName else { return }
        symbolName = symbol
        image = NSImage(systemSymbolName: symbol, accessibilityDescription: label)
    }

    private var symbolName: String?

    /// Replaces the symbol with a spinner while the action this button started is still running.
    var isWorking = false {
        didSet { workingSlot.setWorking(isWorking, in: self) }
    }
    private let workingSlot = WorkingSpinnerSlot()
    var spinner: NSProgressIndicator? { workingSlot.spinner }
}
