#if VELUNE_DEV_CHECKS
import AppKit

@MainActor func composerWingChecks(directory: URL) {
    let device = DeviceStore.preview()
    let workspace = ConversationWindowModel(application: device, kind: .workspace)
    let store = workspace.focused.store
    let model = workspace.composer(for: workspace.focused)
    let file = directory.appendingPathComponent("Long attachment name for a constrained Composer column.txt")
    try! Data().write(to: file)
    precondition(model.addAttachments([file]))
    let composer = ComposerViewController(store: store, model: model, layout: workspace,
        send: {}, steer: {}, submission: { .blocked }, resume: {}, fillsHeight: true, recipient: "目标会话")
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1120, height: 220),
                          styleMask: [.borderless], backing: .buffered, defer: false)
    window.contentViewController = composer
    let view = composer.view
    let text = composer.editor.textView
    precondition(window.makeFirstResponder(text))
    text.insertText("两翼切换保留正文", replacementRange: text.selectedRange())
    let selection = NSRange(location: 2, length: 2)
    text.setSelectedRange(selection)
    composerCheckBackground(view)
    let editor = composer.editor.scrollView
    guard let attachment = view.subviews.compactMap({ $0 as? ComposerAttachmentsView }).first else {
        fatalError("No native attachment list")
    }
    guard let recipient = view.subviews.compactMap({ $0 as? NSTextField }).first else {
        fatalError("No native recipient field")
    }

    func layout(_ width: CGFloat) {
        window.setContentSize(NSSize(width: width, height: 220))
        view.needsLayout = true
        view.layoutSubtreeIfNeeded()
        precondition(window.firstResponder === text && text.selectedRange() == selection)
        if width == 1119 || width == 1120,
           let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) {
            view.cacheDisplay(in: view.bounds, to: bitmap)
            try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("wings-\(Int(width)).png"))
        }
    }

    for width: CGFloat in [1119, 1120, 1350, 1120, 1119] {
        layout(width)
        precondition(!recipient.isHidden && !attachment.isHidden)
        if width >= 1120 {
            precondition(recipient.frame.maxX + 16 == editor.frame.minX, "Recipient must sit to the left of the editor")
            precondition(editor.frame.maxX + 16 == attachment.frame.minX, "Attachments must sit to the right of the editor")
            precondition(recipient.frame.width == 208 && attachment.frame.width == 208)
            precondition(editor.frame.width >= 640 && editor.frame.midX == view.bounds.midX)
            let openLabel = L10n.text("打开附件 {value}", file.lastPathComponent)
            guard let open = nativeCheckViews(attachment).first(where: { $0.accessibilityLabel() == openLabel }) else {
                fatalError("Missing visible attachment control")
            }
            let viewport = view.convert(attachment.contentView.bounds, from: attachment.contentView)
            let item = view.convert(open.bounds, from: open)
            precondition((0...12).contains(viewport.maxY - item.maxY), "First attachment must start at the top of the right wing")
        } else {
            precondition(recipient.frame.minX == editor.frame.minX && attachment.frame.minX == editor.frame.minX)
            precondition(recipient.frame.minY >= attachment.frame.maxY && attachment.frame.minY >= editor.frame.maxY)
        }
    }
    model.removeAttachment(file)
    composer.update(model: model, recipient: "目标会话")
    for width: CGFloat in [1015, 1016] {
        layout(width)
        precondition(attachment.isHidden)
        precondition(width < 1016 ? recipient.frame.minX == editor.frame.minX :
            recipient.frame.width == 156 && recipient.frame.maxX + 16 == editor.frame.minX)
    }
    FileHandle.standardError.write(Data("PASS Composer wings follow actual container width in both directions\n".utf8))
}
#endif
