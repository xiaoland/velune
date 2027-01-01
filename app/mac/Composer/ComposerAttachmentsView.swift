import AppKit
import QuickLookThumbnailing

@MainActor final class ComposerAttachmentsView: NSScrollView {
    private final class DocumentView: NSView {
        override var isFlipped: Bool { true }
    }

    private enum Attachment: Hashable {
        case file(URL)
        case retained(UInt32, String)

        var name: String {
            switch self {
            case .file(let url): url.lastPathComponent
            case .retained(_, let name): name
            }
        }
    }
    private let chips = NSStackView()
    private let document = DocumentView()
    private var current: [Attachment] = []
    private var context: ComposerContext?
    private var vertical: Bool

    init(vertical: Bool = false) {
        self.vertical = vertical
        super.init(frame: .zero)
        drawsBackground = false
        hasHorizontalScroller = !vertical
        hasVerticalScroller = vertical
        autohidesScrollers = true
        scrollerStyle = .overlay
        chips.orientation = vertical ? .vertical : .horizontal
        chips.alignment = vertical ? .leading : .centerY
        chips.spacing = 6
        document.addSubview(chips)
        documentView = document
        setAccessibilityLabel(L10n.text("附件"))
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func setVertical(_ value: Bool) {
        guard vertical != value else { return }
        vertical = value
        hasHorizontalScroller = !value
        hasVerticalScroller = value
        chips.orientation = value ? .vertical : .horizontal
        chips.alignment = value ? .leading : .centerY
        contentView.scroll(to: .zero)
        needsLayout = true
    }

    func update(_ context: ComposerContext) {
        self.context = context
        let retained = context.editingTarget?.retainedAttachments.map { Attachment.retained($0.id, $0.name) } ?? []
        let attachments = retained + context.model.attachments.map(Attachment.file)
        if current != attachments {
            let prior = Dictionary(uniqueKeysWithValues: zip(current, chips.arrangedSubviews.compactMap { $0 as? Chip }))
            for view in chips.arrangedSubviews { chips.removeArrangedSubview(view); view.removeFromSuperview() }
            for attachment in attachments {
                let chip = prior[attachment] ?? makeChip(attachment)
                chips.addArrangedSubview(chip)
            }
            current = attachments
            needsLayout = true
        }
        for chip in chips.arrangedSubviews.compactMap({ $0 as? Chip }) { chip.refresh(context) }
    }

    override func layout() {
        super.layout()
        let size = chips.fittingSize
        let width = vertical ? max(contentSize.width, size.width) : size.width
        let documentSize = NSSize(width: width, height: max(size.height, contentSize.height))
        let listSize = NSSize(width: width, height: vertical ? size.height : documentSize.height)
        if document.frame.size != documentSize { document.setFrameSize(documentSize) }
        if chips.frame.size != listSize { chips.setFrameSize(listSize) }
    }

    private func makeChip(_ attachment: Attachment) -> Chip {
        let chip = Chip(attachment)
        chip.open.perform = { [weak self] in
            guard case .file(let url) = attachment, let context = self?.context else { return }
            if FileManager.default.isReadableFile(atPath: url.path) {
                if !NSWorkspace.shared.open(url) { NSSound.beep() }
            } else if let editing = context.editingTarget {
                editing.retryAttachment?(url)
            } else {
                context.store.device.composerInputs.poll(force: true)
            }
        }
        chip.remove.perform = { [weak self] in
            guard let context = self?.context, context.inputEditable else { return }
            switch attachment {
            case .file(let url):
                context.bindInput()
                context.model.removeAttachment(url)
            case .retained(let id, _):
                context.editingTarget?.removeRetainedAttachment?(id)
            }
        }
        return chip
    }

    private final class Chip: NSStackView {
        let open = ComposerButton("")
        let remove = ComposerButton(L10n.text("移除附件"), symbol: "xmark.circle.fill")
        private let attachment: Attachment

        init(_ attachment: Attachment) {
            self.attachment = attachment
            super.init(frame: .zero)
            orientation = .horizontal
            alignment = .centerY
            spacing = 4
            edgeInsets = NSEdgeInsets(top: 2, left: 5, bottom: 2, right: 5)
            let title = attachment.name
            switch attachment {
            case .file(let url):
                let icon = NSWorkspace.shared.icon(forFile: url.path)
                icon.size = NSSize(width: 22, height: 22)
                open.title = title
                open.bezelStyle = .inline
                open.isBordered = false
                open.image = icon
                open.imagePosition = .imageLeading
                open.setAccessibilityLabel(L10n.text("打开附件 {value}", title))
                open.cell?.lineBreakMode = .byTruncatingMiddle
                open.translatesAutoresizingMaskIntoConstraints = false
                open.widthAnchor.constraint(lessThanOrEqualToConstant: 168).isActive = true
                addArrangedSubview(open)
                toolTip = url.path
                let request = QLThumbnailGenerator.Request(fileAt: url, size: NSSize(width: 22, height: 22),
                    scale: NSScreen.main?.backingScaleFactor ?? 2, representationTypes: .thumbnail)
                Task { [weak self] in
                    if let image = try? await QLThumbnailGenerator.shared.generateBestRepresentation(for: request).nsImage {
                        image.size = NSSize(width: 22, height: 22)
                        self?.open.image = image
                    }
                }
            case .retained:
                let label = NSTextField(labelWithString: title)
                label.lineBreakMode = .byTruncatingMiddle
                label.translatesAutoresizingMaskIntoConstraints = false
                label.widthAnchor.constraint(lessThanOrEqualToConstant: 160).isActive = true
                addArrangedSubview(label)
            }
            remove.setAccessibilityLabel(L10n.text("移除附件 {value}", title))
            remove.toolTip = L10n.text("移除附件")
            addArrangedSubview(remove)
            wantsLayer = true
            layer?.cornerRadius = 6
        }

        required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }
        override var wantsUpdateLayer: Bool { true }
        override func updateLayer() { layer?.backgroundColor = NSColor.quaternaryLabelColor.cgColor }

        func refresh(_ context: ComposerContext) {
            remove.isEnabled = context.inputEditable
            if case .file(let url) = attachment {
                let issue = context.store.device.composerInputs.attachmentDeliveryIssue(for: context.model.id, urls: [url])
                open.isEnabled = issue == nil
                open.toolTip = issue ?? (FileManager.default.isReadableFile(atPath: url.path) ? L10n.text("用默认应用打开 {value}", attachment.name) : L10n.text("附件不可用，点击重试同步"))
            }
        }
    }
}

@MainActor final class ComposerAccessoriesPopover {
    private var popover: NSPopover?
    private var list: ComposerAttachmentsView?
    private var notice: NSTextField?

    func close() {
        popover?.close()
        popover = nil
        list = nil
        notice = nil
    }

    func update(_ context: ComposerContext, failure: String?) {
        guard popover?.isShown == true else { return }
        list?.update(context)
        notice?.stringValue = failure ?? ""
        notice?.toolTip = failure
    }

    func show(above button: NSButton, context: ComposerContext, failure: String?) {
        guard button.window?.isVisible == true, NSApp.activationPolicy() != .prohibited else { return }
        close()
        let list = ComposerAttachmentsView(vertical: true)
        list.update(context)
        let content = NSViewController()
        let count = context.model.attachments.count + (context.editingTarget?.retainedAttachments.count ?? 0)
        let height = min(320, max(64, CGFloat(count) * 34 + (failure == nil ? 24 : 52)))
        let width: CGFloat = 360
        content.view = NSView(frame: NSRect(x: 0, y: 0, width: width, height: height))
        if let failure {
            let label = NSTextField(labelWithString: failure)
            label.isSelectable = true
            label.lineBreakMode = .byTruncatingTail
            label.toolTip = failure
            label.textColor = .systemRed
            label.frame = NSRect(x: 12, y: height - 36, width: width - 24, height: 22)
            content.view.addSubview(label)
            notice = label
        }
        list.frame = NSRect(x: 12, y: 12, width: width - 24, height: height - (failure == nil ? 24 : 52))
        content.view.addSubview(list)
        self.list = list
        let popover = NSPopover()
        popover.behavior = .transient
        popover.contentSize = content.view.frame.size
        popover.contentViewController = content
        self.popover = popover
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: .maxY)
    }
}
