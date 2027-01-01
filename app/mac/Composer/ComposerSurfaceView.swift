import AppKit

@MainActor final class ComposerSurfaceView: NSView {
    weak var controller: ComposerViewController?

    init() {
        super.init(frame: NSRect(x: 0, y: 0, width: 560, height: 100))
        registerForDraggedTypes([.fileURL])
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override var intrinsicContentSize: NSSize {
        NSSize(width: NSView.noIntrinsicMetric, height: controller?.preferredHeight ?? 0)
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        controller?.contextMenu()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        controller?.movedToWindow(window)
    }

    override func layout() {
        super.layout()
        controller?.place(in: bounds)
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        controller?.allowsDrops == true && sender.draggingPasteboard.types?.contains(.fileURL) == true ? .copy : []
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation { draggingEntered(sender) }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let urls = ComposerTextView.fileURLs(sender.draggingPasteboard)
        return !urls.isEmpty && controller?.dropFiles(urls) == true
    }
}
