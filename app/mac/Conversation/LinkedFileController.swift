import AppKit
import QuickLookUI
import VeluneBindings

/// Keep remote data in a reader until the user elects to open the local copy.
@MainActor final class LinkedFileController: NSViewController {
    private let read: @Sendable () throws -> LinkedFile
    private let close: () -> Void
    private let name = ToolUI.heading(L10n.text("打开文件"))
    private let line = ToolUI.label(secondary: true)
    private let body = NSView()
    private let position = ToolUI.label(secondary: true)
    private var file: LinkedFile?
    private var index: UInt32 = 0
    private lazy var previous = ToolButton(L10n.text("上一页")) { [weak self] in
        guard let self, index > 0 else { return }
        showPage(index - 1)
    }
    private lazy var next = ToolButton(L10n.text("下一页")) { [weak self] in
        guard let self else { return }
        showPage(index + 1)
    }
    private lazy var paging = ToolUI.row(previous, position, next)
    private lazy var reveal = ToolButton(L10n.text("在访达中显示")) { [weak self] in
        guard let path = self?.file?.path else { return }
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
    }
    private lazy var open = ToolButton(L10n.text("用其他应用打开")) { [weak self] in
        guard let self, let path = file?.path else { return }
        if !NSWorkspace.shared.open(URL(fileURLWithPath: path)) {
            line.stringValue = L10n.text("系统无法打开该文件")
        }
    }

    static func present(in window: NSWindow?, read: @escaping @Sendable () throws -> LinkedFile) {
        let frame = window?.screen?.visibleFrame.size ?? NSSize(width: 1000, height: 800)
        let size = NSSize(width: min(860, frame.width * 0.85), height: min(680, frame.height * 0.8))
        ToolUI.sheet(in: window, size: size) { close in
            LinkedFileController(size: size, read: read, close: close)
        }
    }

    init(size: NSSize, read: @escaping @Sendable () throws -> LinkedFile, close: @escaping () -> Void) {
        self.read = read
        self.close = close
        super.init(nibName: nil, bundle: nil)
        preferredContentSize = size
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = NSView(frame: NSRect(origin: .zero, size: preferredContentSize))
        name.lineBreakMode = .byTruncatingMiddle
        name.isSelectable = true
        let header = ToolUI.row(name, line, NSView(), ToolButton(L10n.text("关闭"), key: "\u{1b}", perform: close))
        let footer = ToolUI.row(paging, NSView(), reveal, open)
        let stack = ToolUI.column([header, body, footer], spacing: 12)
        ToolUI.pin(stack, in: view, inset: 16)
        for row in [header, body, footer] { ToolUI.width(row, in: stack) }
        paging.isHidden = true
        reveal.isEnabled = false
        open.isEnabled = false
        load()
    }

    private func load() {
        let spinner = NSProgressIndicator()
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.startAnimation(nil)
        body.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.center(ToolUI.row(spinner, ToolUI.label(L10n.text("正在打开…"), secondary: true)), in: body)
        Task { [weak self, read] in
            do {
                let file = try await Task.detached(priority: .userInitiated, operation: read).value
                self?.show(file)
            } catch {
                self?.failed(error)
            }
        }
    }

    private func failed(_ error: Error) {
        body.subviews.forEach { $0.removeFromSuperview() }
        let reason = ToolUI.label(AppProblem.failure(error).detail, lines: 0)
        reason.isSelectable = true
        let retry = ToolButton(L10n.text("重试")) { [weak self] in self?.load() }
        ToolUI.center(ToolUI.column([reason, retry]), in: body, inset: 20)
    }

    private func show(_ file: LinkedFile) {
        self.file = file
        let url = URL(fileURLWithPath: file.path)
        name.stringValue = url.lastPathComponent
        reveal.isEnabled = true
        open.isEnabled = true
        if file.text != nil {
            showPage(nil)
        } else if let preview = QLPreviewView(frame: body.bounds, style: .normal) {
            preview.autostarts = false
            preview.previewItem = url as NSURL
            ToolUI.replace(body, with: preview)
        } else {
            ToolUI.replace(body, with: ToolUI.label(L10n.text("无法预览此文件")))
        }
    }

    private func showPage(_ requested: UInt32?) {
        guard let page = file?.text?.page(index: requested) else { return }
        index = page.index
        line.stringValue = page.line.map { L10n.text("第 {value} 行", String($0)) } ?? ""
        paging.isHidden = page.count == 1
        previous.isEnabled = index > 0
        next.isEnabled = index + 1 < page.count
        position.stringValue = "\(index + 1) / \(page.count)"
        if page.text.isEmpty {
            body.subviews.forEach { $0.removeFromSuperview() }
            ToolUI.center(ToolUI.label(L10n.text("文件为空"), secondary: true), in: body)
        } else {
            let scroll = LinkedFileTextView.make(page)
            ToolUI.replace(body, with: scroll)
            view.layoutSubtreeIfNeeded()
            LinkedFileTextView.reveal(page, in: scroll)
        }
    }
}

@MainActor enum LinkedFileTextView {
    static func make(_ page: LinkedFilePage) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        guard let text = scroll.documentView as? NSTextView else { return scroll }
        text.isEditable = false
        text.isSelectable = true
        text.usesFindBar = true
        text.isAutomaticLinkDetectionEnabled = false
        text.textContainerInset = NSSize(width: 12, height: 12)
        let font = NSFont.monospacedSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
        let contents = NSMutableAttributedString(string: page.text, attributes: [.font: font, .foregroundColor: NSColor.textColor])
        if page.highlightLength > 0 {
            contents.addAttribute(.backgroundColor, value: NSColor.systemYellow.withAlphaComponent(0.30),
                                  range: NSRange(location: Int(page.highlightStart), length: Int(page.highlightLength)))
        }
        text.textStorage?.setAttributedString(contents)
        return scroll
    }

    static func reveal(_ page: LinkedFilePage, in scroll: NSScrollView) {
        guard page.line != nil, let text = scroll.documentView as? NSTextView else { return }
        let target = NSRange(location: Int(page.highlightStart), length: 1)
        text.scrollRangeToVisible(target)
        if let layout = text.layoutManager, let container = text.textContainer {
            let glyph = layout.glyphRange(forCharacterRange: target, actualCharacterRange: nil)
            let line = layout.boundingRect(forGlyphRange: glyph, in: container)
            let y = line.minY + text.textContainerOrigin.y - scroll.contentSize.height / 3
            text.scroll(NSPoint(x: 0, y: max(0, y)))
        }
    }
}
