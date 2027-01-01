import SwiftUI
import UIKit

extension NSAttributedString.Key {
    // Decoration metadata, not characters in the selected text.
    static let transcriptQuoteGuides = NSAttributedString.Key("VeluneTranscriptQuoteGuides")
    static let transcriptHeadingLevel = NSAttributedString.Key("VeluneTranscriptHeadingLevel")
}

/// Read-only, non-scrolling TextKit 2 text. UITextView supplies the system
/// handles, loupe and edit menu; this class only feeds content and forwards
/// link taps back to the transcript's openURL routing.
final class TranscriptSelectableTextView: UITextView, UITextViewDelegate {
    var opensLink: ((URL) -> Bool)?
    var selectionChanged: ((NSRange) -> Void)?
    var editingEnded: (() -> Void)?
    private var lastAttributedText = NSAttributedString()
    private var measuredWidth: CGFloat = 0

    init() {
        super.init(frame: .zero, textContainer: nil)
        delegate = self
        isEditable = false
        isSelectable = true
        isScrollEnabled = false
        showsVerticalScrollIndicator = false
        showsHorizontalScrollIndicator = false
        backgroundColor = .clear
        textContainerInset = .zero
        textContainer.lineFragmentPadding = 0
        textContainer.maximumNumberOfLines = 0
        textContainer.widthTracksTextView = true
        adjustsFontForContentSizeCategory = true
        linkTextAttributes = [:]
        dataDetectorTypes = []
        setContentCompressionResistancePriority(.required, for: .vertical)
        setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        setContentHuggingPriority(.required, for: .vertical)
    }

    required init?(coder: NSCoder) { fatalError() }

    @discardableResult
    func setAttributedTextPreservingSelection(_ text: NSAttributedString) -> TranscriptTextUpdatePlan {
        guard !text.isEqual(to: lastAttributedText) else { return .append(location: text.length, length: 0) }
        let selection = selectedRange
        let plan = transcriptTextUpdatePlan(old: lastAttributedText, new: text)
        let preservedSelection = transcriptSelectionAfterUpdate(selection, plan: plan)
        switch plan {
        case .append(let location, let length):
            guard length > 0 else { break }
            let suffix = text.attributedSubstring(from: NSRange(location: location, length: length))
            textStorage.append(suffix)
        case .replace:
            textStorage.setAttributedString(text)
        }
        if let preservedSelection {
            selectedRange = preservedSelection
        } else {
            selectedRange = NSRange(location: min(selection.location, text.length), length: 0)
        }
        lastAttributedText = text.copy() as! NSAttributedString
        invalidateIntrinsicContentSize()
        return plan
    }

    func configure(plain text: String, font: UIFont, color: UIColor) {
        setAttributedTextPreservingSelection(NSAttributedString(string: text, attributes: [
            .font: font,
            .foregroundColor: color,
        ]))
    }

    /// Width-hugging measurement: short text stays narrow in a user bubble;
    /// once it reaches the proposed width it wraps and reports its full height.
    override func sizeThatFits(_ size: CGSize) -> CGSize {
        guard lastAttributedText.length > 0 else { return .zero }
        // UITextView's own measurement uses the live TextKit layout, including
        // wrapping, paragraph spacing, indents and tab stops. NSString drawing
        // only approximates those and is not authoritative for list text.
        let unlimited = CGSize(width: 1_000_000, height: CGFloat.greatestFiniteMagnitude)
        let ideal = super.sizeThatFits(unlimited)
        let proposed = size.width > 0 && size.width < CGFloat.greatestFiniteMagnitude ? size.width : ceil(ideal.width)
        let width = max(1, min(proposed, ceil(ideal.width)))
        let measured = width >= ceil(ideal.width)
            ? ideal
            : super.sizeThatFits(CGSize(width: width, height: CGFloat.greatestFiniteMagnitude))
        return CGSize(width: width, height: ceil(measured.height))
    }

    /// The intrinsic height belongs to one width. Stacked blocks divide their
    /// container by it, so it must follow every width change.
    override func layoutSubviews() {
        super.layoutSubviews()
        guard measuredWidth != bounds.width else { return }
        measuredWidth = bounds.width
        invalidateIntrinsicContentSize()
    }

    override var intrinsicContentSize: CGSize {
        sizeThatFits(CGSize(width: bounds.width > 1 ? bounds.width : 600, height: CGFloat.greatestFiniteMagnitude))
    }

    override func draw(_ rect: CGRect) {
        super.draw(rect)
        drawQuoteGuides(in: rect)
    }

    /// TextKit owns selection; this only paints static Markdown decoration in
    /// the space already reserved by paragraph indents and spacing.
    private func drawQuoteGuides(in rect: CGRect) {
        guard let layoutManager = textLayoutManager, textStorage.length > 0 else { return }
        layoutManager.enumerateTextLayoutFragments(from: nil, options: []) { fragment in
            guard fragment.state == .layoutAvailable,
                  let paragraph = fragment.textElement as? NSTextParagraph else { return true }
            var guides: [Int] = []
            var headingLevel: Int?
            let range = NSRange(location: 0, length: paragraph.attributedString.length)
            paragraph.attributedString.enumerateAttribute(.transcriptQuoteGuides, in: range) { value, _, stop in
                if let positions = value as? [Int] { guides = positions; stop.pointee = true }
            }
            paragraph.attributedString.enumerateAttribute(.transcriptHeadingLevel, in: range) { value, _, stop in
                if let value = value as? Int { headingLevel = value; stop.pointee = true }
            }
            let lines = Array(fragment.textLineFragments)
            for (lineIndex, line) in lines.enumerated() {
                let origin = CGPoint(x: fragment.layoutFragmentFrame.minX,
                                     y: fragment.layoutFragmentFrame.minY + line.typographicBounds.minY)
                let lineRect = CGRect(origin: origin, size: line.typographicBounds.size)
                guard lineRect.intersects(rect) else { continue }
                if !guides.isEmpty {
                    UIColor.separator.setFill()
                    for guide in guides {
                        UIRectFill(CGRect(x: CGFloat(guide), y: lineRect.minY,
                                          width: 3, height: lineRect.height))
                    }
                }
                // GitHub's theme rules off level-one and level-two headings.
                // Draw the rule below the final visual line; the text itself
                // remains part of the same selectable paragraph flow.
                if lineIndex == lines.count - 1, let headingLevel, headingLevel <= 2 {
                    let font = paragraph.attributedString.attribute(.font, at: 0, effectiveRange: nil) as? UIFont
                    let gap = (font?.pointSize ?? 16) * 0.3
                    let y = min(bounds.maxY - 1, lineRect.maxY + gap)
                    UIColor.separator.setFill()
                    let style = paragraph.attributedString.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
                    let indent = style?.headIndent ?? 0
                    UIRectFill(CGRect(x: indent, y: y, width: max(0, bounds.width - indent), height: 1))
                }
            }
            return true
        }
    }


    func textViewDidChangeSelection(_ textView: UITextView) {
        selectionChanged?(textView.selectedRange)
    }

    func textViewDidEndEditing(_ textView: UITextView) {
        editingEnded?()
    }

    func textView(_ textView: UITextView, primaryActionFor textItem: UITextItem, defaultAction: UIAction) -> UIAction? {
        guard case .link(let url) = textItem.content, let opensLink else { return defaultAction }
        // The handler returns true only when UIKit's system action is wanted
        // (external web/mail/phone). For transcript-internal links it has
        // already routed the tap, so suppress the system action.
        return opensLink(url) ? defaultAction : nil
    }
}

/// SwiftUI bridge for transcript plain text. It deliberately is not a Text:
/// SwiftUI text selection on iOS offers whole-text copy but no draggable range.
struct TranscriptPlainText: View {
    @Environment(\.sizeCategory) private var sizeCategory
    let text: String
    var codeFont = false
    /// User text is primary body copy; reasoning, diagnostics and output are secondary callout.
    var primary = false
    var body: some View {
        Representable(text: text, codeFont: codeFont, primary: primary, sizeCategory: sizeCategory)
    }

    private struct Representable: UIViewRepresentable {
        let text: String
        let codeFont: Bool
        let primary: Bool
        let sizeCategory: ContentSizeCategory

        func makeUIView(context: Context) -> TranscriptSelectableTextView { TranscriptSelectableTextView() }

        func updateUIView(_ view: TranscriptSelectableTextView, context: Context) {
            let style: UIFont.TextStyle = primary ? .body : .callout
            let base = codeFont
                ? UIFont.monospacedSystemFont(ofSize: UIFont.preferredFont(forTextStyle: style).pointSize, weight: .regular)
                : UIFont.preferredFont(forTextStyle: style)
            let scaled = UIFontMetrics(forTextStyle: style).scaledFont(for: base, compatibleWith: view.traitCollection)
            view.configure(plain: text, font: scaled, color: primary ? .label : .secondaryLabel)
        }

        func sizeThatFits(_ proposal: ProposedViewSize, uiView: TranscriptSelectableTextView, context: Context) -> CGSize? {
            uiView.sizeThatFits(CGSize(width: proposal.width ?? 600, height: CGFloat.greatestFiniteMagnitude))
        }
    }
}
