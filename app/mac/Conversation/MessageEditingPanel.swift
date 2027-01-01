import AppKit

@MainActor final class MessageEditingPanel: NSPanel, NSWindowDelegate {
    static let minimumEditorSize = NSSize(width: 480, height: 180)
    private let session: MessageEditingSession
    private let editor: MessageEditorViewController
    private var closing = false
    init(session: MessageEditingSession, window: ConversationWindowModel, source: ConversationTab) {
        self.session = session
        editor = session.editorController(window: window, source: source)
        super.init(contentRect: NSRect(x: 0, y: 0, width: 560, height: 260),
                   styleMask: [.titled, .closable, .resizable, .utilityWindow], backing: .buffered, defer: false)
        title = L10n.text("编辑消息")
        isFloatingPanel = true
        hidesOnDeactivate = true
        becomesKeyOnlyIfNeeded = false
        collectionBehavior = [.fullScreenAuxiliary]
        isReleasedWhenClosed = false
        isRestorable = false
        contentMinSize = Self.minimumEditorSize
        editor.setFloating(true)
        contentViewController = editor
        delegate = self
        if let parent = window.window { setFrameOrigin(NSPoint(x: parent.frame.midX - frame.width / 2, y: parent.frame.midY - frame.height / 2)) }
    }
    override var canBecomeKey: Bool { true }
    func showFromUserAction() {
        guard NSApp.activationPolicy() != .prohibited else { return }
        NSApp.activate()
        makeKeyAndOrderFront(nil)
        editor.focusEditor()
    }
    func closeForTransfer() {
        closing = true
        delegate = nil
        contentViewController = nil
        close()
    }
    func closeEditor() { if !closing { close() } }
    func windowWillClose(_ notification: Notification) { closing = true; session.cancel() }
}
