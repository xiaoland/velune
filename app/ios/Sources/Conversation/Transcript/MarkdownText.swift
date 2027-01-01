import SwiftUI
import UIKit

/// Assistant Markdown rendered by UIKit text controls. Continuous prose is a
/// single non-scrolling UITextView, so iOS can drag-select across paragraphs,
/// headings, lists and quotes; code blocks and tables are separate selectable
/// blocks, matching the transcript's existing horizontal-scroll behavior.
struct MarkdownText: View {
    let source: String
    @Environment(\.openURL) private var openURL

    var body: some View {
        Representable(source: source, openURL: openURL)
    }

    private struct Representable: UIViewRepresentable {
        let source: String
        let openURL: OpenURLAction

        func makeUIView(context: Context) -> TranscriptMarkdownContentView {
            TranscriptMarkdownContentView()
        }

        func updateUIView(_ view: TranscriptMarkdownContentView, context: Context) {
            view.configure(source: source) { url in
                if let scheme = url.scheme?.lowercased(), ["https", "http", "mailto", "tel"].contains(scheme) {
                    return true
                }
                openURL(url)
                return false
            }
        }

        func sizeThatFits(_ proposal: ProposedViewSize, uiView: TranscriptMarkdownContentView, context: Context) -> CGSize? {
            let width = proposal.width ?? 600
            return CGSize(width: width, height: uiView.fittingHeight(forWidth: width))
        }
    }
}

final class TranscriptMarkdownContentView: UIView {
    private let blockSpacing: CGFloat = 16
    private var source = ""
    private var model = TranscriptMarkdownModel(segments: [])
    private var opensLink: ((URL) -> Bool)?
    private var blockViews: [UIView] = []
    private var segments: [TranscriptMarkdownRenderedSegment] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self, UITraitUserInterfaceStyle.self]) { (view: TranscriptMarkdownContentView, _) in
            guard !view.source.isEmpty else { return }
            view.reload()
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(source: String, opensLink: @escaping (URL) -> Bool) {
        self.opensLink = opensLink
        guard source != self.source else {
            assignLinkHandler()
            return
        }
        self.source = source
        model = TranscriptMarkdownModel.parse(source, imagePlaceholder: L10n.text("图片"))
        reload()
    }

    private func reload() {
        segments = TranscriptMarkdownRenderer(traits: traitCollection).render(model)
        reconcileBlocks()
        invalidateIntrinsicContentSize()
        setNeedsLayout()
        setNeedsDisplay()
    }

    private func reconcileBlocks() {
        var index = 0
        for segment in segments {
            if index < blockViews.count, matches(blockViews[index], segment: segment) {
                update(blockViews[index], segment: segment)
            } else {
                if index < blockViews.count {
                    blockViews[index].removeFromSuperview()
                    blockViews.remove(at: index)
                }
                let view = makeView(segment)
                if index < blockViews.count {
                    insertSubview(view, at: index)
                    blockViews.insert(view, at: index)
                } else {
                    addSubview(view)
                    blockViews.append(view)
                }
                update(view, segment: segment)
            }
            index += 1
        }
        while blockViews.count > segments.count {
            blockViews.removeLast().removeFromSuperview()
        }
        assignLinkHandler()
    }

    private func matches(_ view: UIView, segment: TranscriptMarkdownRenderedSegment) -> Bool {
        switch (view, segment) {
        case (is TranscriptSelectableTextView, .prose),
             (is TranscriptMarkdownCodeBlockView, .code),
             (is TranscriptMarkdownTableBlockView, .table),
             (is TranscriptThematicBreakView, .thematicBreak):
            return true
        default: return false
        }
    }

    private func makeView(_ segment: TranscriptMarkdownRenderedSegment) -> UIView {
        switch segment {
        case .prose: return TranscriptSelectableTextView()
        case .code: return TranscriptMarkdownCodeBlockView()
        case .table: return TranscriptMarkdownTableBlockView()
        case .thematicBreak: return TranscriptThematicBreakView()
        }
    }

    private func update(_ view: UIView, segment: TranscriptMarkdownRenderedSegment) {
        switch (view, segment) {
        case (let text as TranscriptSelectableTextView, .prose(let attributed)):
            text.setAttributedTextPreservingSelection(attributed)
        case (let block as TranscriptMarkdownCodeBlockView, .code(let language, let source, let text, _)):
            block.configure(language: language, source: source, text: text)
        case (let block as TranscriptMarkdownTableBlockView, .table(let table, let cells, _)):
            block.configure(table: table, cells: cells)
        default: break
        }
    }

    private func assignLinkHandler() {
        for text in allTextViews() {
            text.opensLink = opensLink
        }
    }

    private func allTextViews() -> [TranscriptSelectableTextView] {
        blockViews.flatMap { view -> [TranscriptSelectableTextView] in
            if let text = view as? TranscriptSelectableTextView { return [text] }
            if let code = view as? TranscriptMarkdownCodeBlockView { return [code.textView] }
            if let table = view as? TranscriptMarkdownTableBlockView { return table.textViews }
            return []
        }
    }

    func fittingHeight(forWidth width: CGFloat) -> CGFloat {
        var height: CGFloat = 0
        for (view, segment) in zip(blockViews, segments) {
            let indent = blockIndent(segment, width: width)
            height += view.sizeThatFits(CGSize(width: width - indent, height: CGFloat.greatestFiniteMagnitude)).height
        }
        if blockViews.count > 1 { height += CGFloat(blockViews.count - 1) * blockSpacing }
        return ceil(height)
    }

    /// Blocks are placed with the same measurement that sized the message, so a
    /// width change cannot leave one block short and another too tall.
    override func layoutSubviews() {
        super.layoutSubviews()
        var y: CGFloat = 0
        for (view, segment) in zip(blockViews, segments) {
            let indent = blockIndent(segment, width: bounds.width)
            let width = bounds.width - indent
            let height = view.sizeThatFits(CGSize(width: width, height: CGFloat.greatestFiniteMagnitude)).height
            view.frame = CGRect(x: indent, y: y, width: width, height: height)
            y += height + blockSpacing
        }
        setNeedsDisplay()
    }

    private func blockIndent(_ segment: TranscriptMarkdownRenderedSegment, width: CGFloat) -> CGFloat {
        min(CGFloat(segment.placement.indent), max(0, width - 1))
    }

    override func draw(_ rect: CGRect) {
        for (view, segment) in zip(blockViews, segments) where view.frame.maxY > rect.minY && view.frame.minY < rect.maxY {
            let placement = segment.placement
            UIColor.separator.setFill()
            for guide in placement.quoteGuides where CGFloat(guide) + 3 <= view.frame.minX {
                UIRectFill(CGRect(x: CGFloat(guide), y: view.frame.minY, width: 3, height: view.frame.height))
            }
            if let marker = placement.marker, let indent = placement.markerIndent, CGFloat(indent) < view.frame.minX {
                (marker as NSString).draw(at: CGPoint(x: CGFloat(indent), y: view.frame.minY), withAttributes: [
                    .font: UIFont.preferredFont(forTextStyle: .body, compatibleWith: traitCollection),
                    .foregroundColor: UIColor.secondaryLabel,
                ])
            }
        }
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let width = size.width > 0 && size.width < CGFloat.greatestFiniteMagnitude ? size.width : 600
        return CGSize(width: width, height: fittingHeight(forWidth: width))
    }
}

final class TranscriptMarkdownCodeBlockView: UIView {
    private let languageLabel = UILabel()
    private let copyButton = UIButton(type: .system)
    private let scroll = UIScrollView()
    let textView = TranscriptSelectableTextView()
    private var source = ""
    private let textWidth: NSLayoutConstraint

    override init(frame: CGRect) {
        textWidth = textView.widthAnchor.constraint(equalToConstant: 10)
        super.init(frame: frame)
        backgroundColor = .secondarySystemBackground
        layer.cornerRadius = 12
        clipsToBounds = true

        languageLabel.font = .preferredFont(forTextStyle: .caption1)
        languageLabel.textColor = .secondaryLabel
        languageLabel.adjustsFontForContentSizeCategory = true

        var copyConfiguration = UIButton.Configuration.plain()
        copyConfiguration.image = UIImage(systemName: "doc.on.doc")
        copyConfiguration.contentInsets = .init(top: 2, leading: 6, bottom: 2, trailing: 0)
        copyButton.configuration = copyConfiguration
        copyButton.accessibilityLabel = L10n.text("复制代码")
        copyButton.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            UIPasteboard.general.string = source
        }, for: .touchUpInside)

        scroll.showsHorizontalScrollIndicator = true
        scroll.showsVerticalScrollIndicator = false
        scroll.alwaysBounceHorizontal = true
        scroll.translatesAutoresizingMaskIntoConstraints = false
        textView.translatesAutoresizingMaskIntoConstraints = false
        textView.textContainer.lineBreakMode = .byClipping

        let header = UIStackView(arrangedSubviews: [languageLabel, UIView(), copyButton])
        header.axis = .horizontal
        header.alignment = .center
        header.translatesAutoresizingMaskIntoConstraints = false

        addSubview(header)
        addSubview(scroll)
        scroll.addSubview(textView)
        NSLayoutConstraint.activate([
            header.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            header.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
            header.topAnchor.constraint(equalTo: topAnchor, constant: 8),
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            scroll.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 4),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -12),
            textView.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            textView.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            textView.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
            textView.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor),
            scroll.heightAnchor.constraint(equalTo: textView.heightAnchor),
            textWidth,
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(language: String?, source: String, text: NSAttributedString) {
        self.source = source
        languageLabel.text = language ?? L10n.text("代码")
        textView.setAttributedTextPreservingSelection(text)
        let fitting = textView.sizeThatFits(CGSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude))
        textWidth.constant = max(10, fitting.width)
        invalidateIntrinsicContentSize()
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let header = max(languageLabel.sizeThatFits(size).height, copyButton.intrinsicContentSize.height) + 8
        let text = textView.sizeThatFits(CGSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)).height
        return CGSize(width: size.width, height: ceil(header + 4 + text + 12))
    }
}

final class TranscriptThematicBreakView: UIView {
    private let line = UIView()
    override init(frame: CGRect) {
        super.init(frame: frame)
        line.backgroundColor = .separator
        line.translatesAutoresizingMaskIntoConstraints = false
        addSubview(line)
        NSLayoutConstraint.activate([
            line.leadingAnchor.constraint(equalTo: leadingAnchor),
            line.trailingAnchor.constraint(equalTo: trailingAnchor),
            line.centerYAnchor.constraint(equalTo: centerYAnchor),
            line.heightAnchor.constraint(equalToConstant: 1),
        ])
    }
    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize { CGSize(width: size.width, height: 13) }
}
