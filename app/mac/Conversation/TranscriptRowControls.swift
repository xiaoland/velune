import AppKit
import QuartzCore

@MainActor final class TranscriptCodeBlockView: NSView {
    private let label = NSTextField(labelWithString: "")
    private let copyButton = CodeCopyButton()
    private let viewButton = NSButton(title: L10n.text("查看"), target: nil, action: nil)
    private var openArtifact: (() -> Void)?
    private let text = TranscriptTextView()
    override var isFlipped: Bool { true }

    override init(frame: NSRect) {
        super.init(frame: frame)
        label.lineBreakMode = .byTruncatingTail
        label.maximumNumberOfLines = 1
        viewButton.bezelStyle = .accessoryBarAction
        viewButton.controlSize = .small
        viewButton.target = self; viewButton.action = #selector(viewArtifact)
        addSubview(label); addSubview(copyButton); addSubview(viewButton); addSubview(text)
    }
    convenience init() { self.init(frame: .zero) }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func show(language: String?, label attributedLabel: NSAttributedString, source: String, text value: NSAttributedString, frame: NSRect, textFrame: NSRect, controlsFont: NSFont, textDelegate: NSTextViewDelegate, openArtifact: @escaping () -> Void) {
        self.frame = frame
        self.openArtifact = openArtifact
        label.attributedStringValue = attributedLabel
        label.toolTip = attributedLabel.string
        let buttonFont = NSFont.systemFont(ofSize: min(controlsFont.pointSize, NSFont.smallSystemFontSize))
        copyButton.font = buttonFont
        viewButton.font = buttonFont
        viewButton.isHidden = language?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() != "mermaid"
        label.sizeToFit()
        let padding = TranscriptRowLayout.codePadding, labelHeight = TranscriptRowLayout.codeLabelHeight
        label.frame.origin = NSPoint(x: padding, y: padding + (labelHeight - label.frame.height) / 2)
        copyButton.code = source
        copyButton.sizeToFit()
        let widths = [L10n.text("复制"), L10n.text("已复制")].map { ($0 as NSString).size(withAttributes: [.font: buttonFont]).width }
        let currentWidth = (copyButton.title as NSString).size(withAttributes: [.font: buttonFont]).width
        copyButton.frame.size.width += ceil((widths.max() ?? currentWidth) - currentWidth)
        copyButton.frame.origin = NSPoint(x: frame.width - padding - copyButton.frame.width, y: padding + (labelHeight - copyButton.frame.height) / 2)
        viewButton.sizeToFit()
        viewButton.frame.origin = NSPoint(x: copyButton.frame.minX - viewButton.frame.width - 8, y: padding + (labelHeight - viewButton.frame.height) / 2)
        let controlsStart = viewButton.isHidden ? copyButton.frame.minX : viewButton.frame.minX
        label.frame.size.width = min(label.frame.width, max(0, controlsStart - padding - 6))
        text.delegate = textDelegate
        text.show(value, frame: textFrame)
    }

    @objc private func viewArtifact() { openArtifact?() }
    func clear() { text.clear(); copyButton.code = ""; openArtifact = nil }
    func highlight(_ query: String) { text.highlight(query) }

    override func draw(_ dirtyRect: NSRect) {
        NSColor.quaternarySystemFill.setFill()
        NSBezierPath(roundedRect: bounds, xRadius: 6, yRadius: 6).fill()
    }
}

@MainActor private final class CodeCopyButton: NSButton {
    var code = "" { didSet { if oldValue != code { reset() } } }
    private var resetWork: DispatchWorkItem?

    init() {
        super.init(frame: .zero)
        bezelStyle = .accessoryBarAction
        controlSize = .small
        target = self; action = #selector(copyCode)
        reset()
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    private func reset() {
        resetWork?.cancel()
        title = L10n.text("复制")
        image = NSImage(systemSymbolName: "doc.on.doc", accessibilityDescription: nil)
        imagePosition = .imageLeading
        toolTip = L10n.text("复制代码")
    }

    @objc private func copyCode() {
        resetWork?.cancel()
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(code, forType: .string)
        title = L10n.text("已复制")
        image = NSImage(systemSymbolName: "checkmark", accessibilityDescription: nil)
        let work = DispatchWorkItem { [weak self] in self?.reset() }
        resetWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 2, execute: work)
    }
}

@MainActor final class MessageCopyButton: NSButton {
    var text = "" { didSet { if oldValue != text { reset() } } }
    private var resetWork: DispatchWorkItem?

    private let label: String

    init(label: String = L10n.text("复制消息")) {
        self.label = label
        super.init(frame: .zero)
        bezelStyle = .accessoryBarAction
        showsBorderOnlyWhileMouseInside = true
        imagePosition = .imageOnly
        contentTintColor = .secondaryLabelColor
        target = self; action = #selector(copyText)
        setAccessibilityLabel(label)
        reset()
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    private func reset() {
        resetWork?.cancel()
        image = NSImage(systemSymbolName: "doc.on.doc", accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 11, weight: .regular))
        toolTip = label
    }

    @objc private func copyText() {
        resetWork?.cancel()
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        image = NSImage(systemSymbolName: "checkmark", accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 11, weight: .regular))
        toolTip = L10n.text("已复制")
        let work = DispatchWorkItem { [weak self] in self?.reset() }
        resetWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 2, execute: work)
    }
}

@MainActor final class MessageEditButton: NSButton {
    var clicked: () -> Void = {}

    init() {
        super.init(frame: .zero)
        bezelStyle = .accessoryBarAction
        showsBorderOnlyWhileMouseInside = true
        imagePosition = .imageOnly
        contentTintColor = .secondaryLabelColor
        target = self; action = #selector(editClicked)
        image = NSImage(systemSymbolName: "pencil", accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 11, weight: .regular))
        toolTip = L10n.text("编辑消息")
        setAccessibilityLabel(L10n.text("编辑消息"))
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    @objc private func editClicked() { clicked() }
}

@MainActor final class MessageForkButton: NSButton {
    var clicked: () -> Void = {}

    init() {
        super.init(frame: .zero)
        bezelStyle = .accessoryBarAction
        showsBorderOnlyWhileMouseInside = true
        imagePosition = .imageOnly
        contentTintColor = .secondaryLabelColor
        target = self; action = #selector(fork)
        image = NSImage(systemSymbolName: "arrow.triangle.branch", accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 11, weight: .regular))
        toolTip = L10n.text("从此轮结束处分叉会话")
        setAccessibilityLabel(L10n.text("从此轮结束处分叉会话"))
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    @objc private func fork() { clicked() }
}

/// The shared "in progress" text effect: a soft highlight sweeping across the text
/// (DESIGN.md, 进行中的呈现). Reduce Motion callers pass `active: false` and keep the
/// static secondary color.
@MainActor final class ShimmerBand {
    static var reduceMotion: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }
    private let band = CAGradientLayer()

    init() {
        band.startPoint = CGPoint(x: 0, y: 0.5); band.endPoint = CGPoint(x: 1, y: 0.5)
        band.colors = [NSColor.black.withAlphaComponent(0.45).cgColor, NSColor.black.cgColor, NSColor.black.withAlphaComponent(0.45).cgColor]
        band.locations = [0, 0.5, 1]
    }

    func update(on layer: CALayer?, width: CGFloat, height: CGFloat, active: Bool) {
        guard active, let layer else {
            if layer?.mask === band { layer?.mask = nil }
            band.removeAllAnimations()
            return
        }
        let width = max(width, 1)
        CATransaction.begin(); CATransaction.setDisableActions(true)
        band.frame = CGRect(x: -width, y: 0, width: width * 3, height: height)
        CATransaction.commit()
        layer.mask = band
        guard band.animation(forKey: "shimmer") == nil else { return }
        let move = CABasicAnimation(keyPath: "locations")
        move.fromValue = [0, 0.05, 0.1]; move.toValue = [0.9, 0.95, 1]
        move.duration = 2; move.repeatCount = .infinity
        band.add(move, forKey: "shimmer")
    }
}

@MainActor final class ShimmeringLabel: NSView {
    private let label = NSTextField(labelWithString: "")
    private let band = ShimmerBand()
    private var shimmering = false
    override var isFlipped: Bool { true }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        label.lineBreakMode = .byTruncatingTail
        label.maximumNumberOfLines = 1
        label.wantsLayer = true
        addSubview(label)
    }
    convenience init() { self.init(frame: .zero) }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func show(_ text: NSAttributedString, shimmering: Bool) {
        if !label.attributedStringValue.isEqual(to: text) { label.attributedStringValue = text; needsLayout = true }
        setAccessibilityLabel(text.string)
        let shimmer = shimmering && text.length > 0 && !ShimmerBand.reduceMotion
        guard shimmer != self.shimmering else { return }
        self.shimmering = shimmer
        needsLayout = true
    }

    override func layout() {
        super.layout()
        label.frame = NSRect(x: 0, y: 0, width: min(ceil(label.fittingSize.width), bounds.width), height: bounds.height)
        band.update(on: label.layer, width: label.frame.width, height: bounds.height, active: shimmering)
    }
}
