import AppKit

@MainActor final class TranscriptSelectionOutline: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        NSColor.keyboardFocusIndicatorColor.setStroke()
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 1.5, dy: 1.5), xRadius: 8, yRadius: 8)
        path.lineWidth = 3
        path.stroke()
    }
}

@MainActor final class TranscriptDocumentView: NSView {
    weak var controller: TranscriptTableController?
    override var isFlipped: Bool { true }
    var takesKeyboard = false
    override var acceptsFirstResponder: Bool { takesKeyboard }
    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        controller?.updateSelectionOutline()
        return accepted
    }
    override func resignFirstResponder() -> Bool {
        let accepted = super.resignFirstResponder()
        if accepted { takesKeyboard = false }
        DispatchQueue.main.async { [weak self] in self?.controller?.updateSelectionOutline() }
        return accepted
    }
    override func keyDown(with event: NSEvent) {
        if controller?.handleKey(event) != true { super.keyDown(with: event) }
    }
    @objc func copy(_ sender: Any?) { controller?.copySelected(codeOnly: false) }
    override func prepareContent(in rect: NSRect) {
        super.prepareContent(in: rect)
        // 程序滚动会在视口提交后铺设行，避免在 AppKit 应用新位置时按旧锚点再次滚动。
        guard let controller, controller.programmatic == 0 else { return }
        controller.materializeVisibleRows(extra: rect)
    }
}
