import AppKit

@MainActor final class ComposerEditorController: NSObject, NSTextViewDelegate {
    let scrollView = ComposerFieldView()
    let textView = ComposerTextView()
    private(set) var model: ComposerModel
    var submit: () -> Void
    var steer: () -> Void
    var focused: () -> Void
    var placeMenu: () -> NSMenuItem? = { nil }
    var bindTarget: () -> Void = {}
    var allowsFileDrops: (() -> Bool)?
    var sendMode: SendMode?
    var reportHeight: (CGFloat) -> Void = { _ in }
    private(set) var measuredHeight = ComposerTextView.minimumHeight

    init(model: ComposerModel, placeholder: String = "", editable: Bool = true, sendMode: SendMode? = nil,
         submit: @escaping () -> Void = {}, steer: @escaping () -> Void = {}, focused: @escaping () -> Void = {}) {
        self.model = model
        self.submit = submit
        self.steer = steer
        self.focused = focused
        self.sendMode = sendMode
        super.init()
        textView.delegate = self
        textView.coordinator = self
        scrollView.documentView = textView
        update(model: model, placeholder: placeholder, editable: editable)
    }

    func update(model: ComposerModel, placeholder: String, editable: Bool) {
        let modelChanged = self.model !== model
        if modelChanged {
            if textView.hasMarkedText() {
                textView.unmarkText()
                self.model.edited(textView.string)
                self.model.updateComposition()
            }
            self.model.detach(textView)
            self.model = model
        }
        if textView.isEditable != editable {
            textView.isEditable = editable
            scrollView.needsDisplay = true
        }
        if !editable, model.textView === textView { model.setCompletion(nil) }
        if textView.placeholder != placeholder { textView.placeholder = placeholder }
        if textView.string != model.submission, !textView.hasMarkedText() { textView.replace(model.submission) }
        let focused = textView.window?.firstResponder === textView
        if model.textView?.window == nil || (textView.window?.isKeyWindow == true && focused) {
            model.attach(textView)
        }
        if modelChanged, model.textView === textView {
            if focused { bindTarget() }
            model.shown(textView)
        }
    }

    func movedToWindow() {
        if textView.window == nil {
            if model.textView === textView {
                model.detach(textView)
            }
        } else {
            if model.textView?.window == nil { model.attach(textView) }
            model.shown(textView)
        }
    }

    func textDidChange(_ notification: Notification) {
        if textView.window?.firstResponder === textView, model.textView === textView { bindTarget() }
        if model.textView === textView {
            model.updateComposition()
            model.edited(textView.string)
        }
        textView.fitHeight()
    }

    func compositionChanged() {
        guard model.textView === textView else { return }
        model.updateComposition()
        model.updateCompletion()
    }

    func undoManager(for view: NSTextView) -> UndoManager? { model.undoManager(for: view) }

    func textViewDidChangeSelection(_ notification: Notification) {
        guard textView.window?.firstResponder === textView,
              model.textView === textView || textView.window?.isKeyWindow == true else { return }
        model.attach(textView)
        bindTarget()
        model.updateComposition()
        model.updateCompletion()
    }

    func heightChanged(_ value: CGFloat) {
        guard measuredHeight != value else { return }
        measuredHeight = value
        reportHeight(value)
    }
}
