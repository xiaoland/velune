import AppKit

@MainActor final class PaletteTextField: NSTextField, NSTextFieldDelegate {
    var changed: (String) -> Void = { _ in }
    var move: (Int) -> Void = { _ in }
    var run: (Bool) -> Void = { _ in }
    var cancel: () -> Void = {}
    var focusResults: (() -> Bool)?

    init(prompt: String) {
        super.init(frame: .zero)
        isEditable = true
        isSelectable = true
        isBordered = false
        drawsBackground = false
        focusRingType = .none
        placeholderString = prompt
        delegate = self
        setAccessibilityLabel(prompt)
        configure(text: "", fontSize: 18)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func configure(text: String, fontSize: CGFloat) {
        let editor = currentEditor() as? NSTextView
        guard editor?.hasMarkedText() != true else { return }
        if stringValue != text { stringValue = text }
        if let editor, editor.string != text { editor.string = text }
        let updated = NSFont.systemFont(ofSize: fontSize)
        if font != updated {
            font = updated
            editor?.font = updated
        }
    }

    func controlTextDidChange(_ notification: Notification) {
        guard (currentEditor() as? NSTextView)?.hasMarkedText() != true else { return }
        changed(stringValue)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard !textView.hasMarkedText() else { return false }
        switch selector {
        case #selector(NSResponder.moveUp(_:)): move(-1)
        case #selector(NSResponder.moveDown(_:)): move(1)
        case #selector(NSResponder.insertNewline(_:)): run(false)
        case #selector(NSResponder.cancelOperation(_:)): cancel()
        case #selector(NSResponder.insertTab(_:)), #selector(NSResponder.insertBacktab(_:)):
            return focusResults?() == true
        default: return false
        }
        return true
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if (event.keyCode == 36 || event.keyCode == 76),
           event.modifierFlags.intersection([.command, .shift, .option, .control]) == .command,
           let editor = currentEditor() as? NSTextView, window?.firstResponder === editor {
            if editor.hasMarkedText() { editor.keyDown(with: event) }
            else { run(true) }
            return true
        }
        return super.performKeyEquivalent(with: event)
    }
}
