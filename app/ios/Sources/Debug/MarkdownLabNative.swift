#if DEBUG
import UIKit
import cmark_gfm
import cmark_gfm_extensions

struct MarkdownLabNativeConfiguration: UIContentConfiguration {
    let source: String

    func makeContentView() -> UIView & UIContentView { MarkdownLabNativeView(configuration: self) }

    func updated(for state: any UIConfigurationState) -> Self { self }
}

@MainActor
private final class MarkdownLabNativeView: UIView, UIContentView {
    private var value: MarkdownLabNativeConfiguration
    private let blocks = UIStackView()

    var configuration: any UIContentConfiguration {
        get { value }
        set {
            guard let next = newValue as? MarkdownLabNativeConfiguration, next.source != value.source else { return }
            value = next
            render()
        }
    }

    init(configuration: MarkdownLabNativeConfiguration) {
        value = configuration
        super.init(frame: .zero)
        blocks.axis = .vertical
        blocks.spacing = 16
        blocks.translatesAutoresizingMaskIntoConstraints = false
        addSubview(blocks)
        NSLayoutConstraint.activate([
            blocks.leadingAnchor.constraint(equalTo: leadingAnchor),
            blocks.trailingAnchor.constraint(equalTo: trailingAnchor),
            blocks.topAnchor.constraint(equalTo: topAnchor),
            blocks.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (view: MarkdownLabNativeView, _) in
            view.render()
        }
        render()
    }

    required init?(coder: NSCoder) { fatalError() }

    private func render() {
        for child in blocks.arrangedSubviews { child.removeFromSuperview() }
        let renderer = MarkdownLabRenderer(traits: traitCollection)
        for view in renderer.render(value.source) { blocks.addArrangedSubview(view) }
    }
}

/// Maps the existing GFM parser's tree to TextKit 2 and UIKit block views.
@MainActor
private struct MarkdownLabRenderer {
    typealias Node = UnsafeMutablePointer<cmark_node>
    typealias Attributes = [NSAttributedString.Key: Any]

    let traits: UITraitCollection
    var body: UIFont { scaled(.systemFont(ofSize: 16)) }
    var codeFont: UIFont { scaled(.monospacedSystemFont(ofSize: 14, weight: .regular)) }

    func render(_ markdown: String) -> [UIView] {
        cmark_gfm_core_extensions_ensure_registered()
        guard let parser = cmark_parser_new(CMARK_OPT_DEFAULT) else {
            return [textView(NSAttributedString(string: markdown, attributes: baseAttributes()))]
        }
        defer { cmark_parser_free(parser) }
        for name in ["table", "strikethrough", "autolink", "tasklist", "tagfilter"] {
            if let rule = cmark_find_syntax_extension(name) { cmark_parser_attach_syntax_extension(parser, rule) }
        }
        cmark_parser_feed(parser, markdown, markdown.utf8.count)
        guard let document = cmark_parser_finish(parser) else {
            return [textView(NSAttributedString(string: markdown, attributes: baseAttributes()))]
        }
        defer { cmark_node_free(document) }
        return children(document).map(block)
    }

    private func block(_ node: Node) -> UIView {
        switch cmark_node_get_type(node) {
        case CMARK_NODE_HEADING:
            let sizes: [CGFloat] = [32, 24, 20, 16, 14, 14]
            let font = scaled(.systemFont(ofSize: sizes[Int(cmark_node_get_heading_level(node)) - 1], weight: .semibold))
            let view = textView(inlines(node, attributes: baseAttributes(font: font)))
            view.accessibilityTraits.insert(.header)
            return view
        case CMARK_NODE_PARAGRAPH:
            if let first = cmark_node_first_child(node), cmark_node_next(first) == nil,
               cmark_node_get_type(first) == CMARK_NODE_IMAGE,
               cmark_node_get_url(first).map(String.init(cString:)) == MarkdownLabSample.imageURL {
                return figure(alt: inlines(first).string)
            }
            return textView(inlines(node))
        case CMARK_NODE_BLOCK_QUOTE:
            let rule = UIView()
            rule.backgroundColor = .separator
            rule.widthAnchor.constraint(equalToConstant: 3).isActive = true
            let quote = UIStackView(arrangedSubviews: [rule, stack(children(node).map(block))])
            quote.spacing = 10
            return quote
        case CMARK_NODE_LIST:
            return list(node)
        case CMARK_NODE_CODE_BLOCK:
            let code = literal(node)
            let language = cmark_node_get_fence_info(node).map(String.init(cString:)) ?? ""
            return MarkdownLabCodeBlock(language: language, code: code, text: fixedText(NSAttributedString(string: code, attributes: baseAttributes(font: codeFont))))
        case CMARK_NODE_THEMATIC_BREAK:
            let rule = UIView()
            rule.backgroundColor = .separator
            rule.heightAnchor.constraint(equalToConstant: 1).isActive = true
            return rule
        case CMARK_NODE_HTML_BLOCK:
            return textView(NSAttributedString(string: literal(node), attributes: baseAttributes(font: codeFont)))
        default:
            if kind(node) == "table" { return table(node) }
            return textView(inlines(node))
        }
    }

    private func list(_ node: Node) -> UIStackView {
        let ordered = cmark_node_get_list_type(node) == CMARK_ORDERED_LIST
        let start = Int(cmark_node_get_list_start(node))
        let result = stack(children(node).enumerated().map { index, item in
            let marker = UILabel()
            marker.font = body
            marker.textColor = .secondaryLabel
            let task = kind(item) == "tasklist"
            let checked = task && cmark_gfm_extensions_get_tasklist_item_checked(item)
            marker.text = task ? (checked ? "☑" : "☐") : ordered ? "\(start + index)." : "•"
            if task { marker.accessibilityLabel = checked ? L10n.text("已完成") : L10n.text("未完成") }
            marker.setContentCompressionResistancePriority(.required, for: .horizontal)
            let row = UIStackView(arrangedSubviews: [marker, stack(children(item).map(block), spacing: 5)])
            row.alignment = .top
            row.spacing = 8
            return row
        }, spacing: 5)
        return result
    }

    private func table(_ node: Node) -> UIView {
        let count = Int(cmark_gfm_extensions_get_table_columns(node))
        let alignments = cmark_gfm_extensions_get_table_alignments(node)
        let rows: [[NSAttributedString]] = children(node).map { row in
            let header = cmark_gfm_extensions_get_table_row_is_header(row) != 0
            let font = header ? scaled(.systemFont(ofSize: 16, weight: .semibold)) : body
            return children(row).map { inlines($0, attributes: baseAttributes(font: font)) }
        }
        let widths = (0..<count).map { column in
            ceil(rows.lazy.filter { $0.indices.contains(column) }.map { $0[column].size().width }.max() ?? 0) + 20
        }
        let grid = stack(rows.enumerated().map { index, row in
            let cells = widths.enumerated().map { column, width in
                let value = row.indices.contains(column) ? row[column] : NSAttributedString(string: "")
                let view = textView(value)
                view.textContainerInset = UIEdgeInsets(top: 6, left: 10, bottom: 6, right: 10)
                switch alignments?[column] {
                case UInt8(ascii: "c"): view.textAlignment = .center
                case UInt8(ascii: "r"): view.textAlignment = .right
                default: break
                }
                view.widthAnchor.constraint(equalToConstant: width).isActive = true
                view.backgroundColor = index == 0 ? .secondarySystemBackground : .systemBackground
                if index == 0 { view.accessibilityTraits.insert(.header) }
                return view
            }
            let height = zip(cells, widths).map { view, width in
                view.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
            }.max() ?? 0
            let rowView = UIStackView(arrangedSubviews: cells)
            rowView.spacing = 0.5
            rowView.heightAnchor.constraint(equalToConstant: ceil(height)).isActive = true
            return rowView
        }, spacing: 0.5)
        grid.backgroundColor = .separator
        let copy = cmark_render_commonmark(node, CMARK_OPT_DEFAULT, 0).map { pointer in
            defer { free(pointer) }
            return String(cString: pointer)
        }
        return MarkdownLabTableBlock(grid: grid, markdown: copy)
    }

    private func inlines(_ node: Node, attributes: Attributes? = nil) -> NSAttributedString {
        let result = NSMutableAttributedString()
        let attributes = attributes ?? baseAttributes()
        for child in children(node) { append(child, attributes: attributes, to: result) }
        return result
    }

    private func append(_ node: Node, attributes: Attributes, to result: NSMutableAttributedString) {
        var style = attributes
        let font = style[.font] as? UIFont ?? body
        let text: String
        switch cmark_node_get_type(node) {
        case CMARK_NODE_TEXT, CMARK_NODE_HTML_INLINE:
            text = literal(node)
        case CMARK_NODE_SOFTBREAK:
            text = " "
        case CMARK_NODE_LINEBREAK:
            text = "\n"
        case CMARK_NODE_CODE:
            style[.font] = codeFont
            style[.backgroundColor] = UIColor.tertiarySystemFill
            text = literal(node)
        case CMARK_NODE_EMPH, CMARK_NODE_STRONG:
            let trait: UIFontDescriptor.SymbolicTraits = cmark_node_get_type(node) == CMARK_NODE_STRONG ? .traitBold : .traitItalic
            if let descriptor = font.fontDescriptor.withSymbolicTraits(font.fontDescriptor.symbolicTraits.union(trait)) {
                style[.font] = UIFont(descriptor: descriptor, size: font.pointSize)
            }
            text = ""
        case CMARK_NODE_LINK, CMARK_NODE_IMAGE:
            if let target = cmark_node_get_url(node).map(String.init(cString:)), let url = URL(string: target) {
                style[.link] = url
            }
            text = ""
        default:
            if kind(node) == "strikethrough" { style[.strikethroughStyle] = NSUnderlineStyle.single.rawValue }
            text = ""
        }
        if !text.isEmpty { result.append(NSAttributedString(string: text, attributes: style)) }
        for child in children(node) { append(child, attributes: style, to: result) }
    }

    private func figure(alt: String) -> UIView {
        let container = UIView()
        let image = UIImageView(image: MarkdownLabSample.image)
        image.contentMode = .scaleAspectFit
        image.isAccessibilityElement = true
        image.accessibilityLabel = alt
        image.translatesAutoresizingMaskIntoConstraints = false
        container.addSubview(image)
        let width = image.widthAnchor.constraint(equalToConstant: 256)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            width,
            image.widthAnchor.constraint(lessThanOrEqualTo: container.widthAnchor),
            image.heightAnchor.constraint(equalTo: image.widthAnchor, multiplier: 96.0 / 256),
            image.leadingAnchor.constraint(equalTo: container.leadingAnchor),
            image.topAnchor.constraint(equalTo: container.topAnchor),
            image.bottomAnchor.constraint(equalTo: container.bottomAnchor),
        ])
        return container
    }

    private func textView(_ text: NSAttributedString) -> UITextView {
        let view = UITextView(usingTextLayoutManager: true)
        view.isEditable = false
        view.isSelectable = true
        view.isScrollEnabled = false
        view.backgroundColor = .clear
        view.textContainerInset = .zero
        view.textContainer.lineFragmentPadding = 0
        view.attributedText = text
        return view
    }

    private func fixedText(_ text: NSAttributedString) -> UITextView {
        let view = textView(text)
        let limit = CGFloat.greatestFiniteMagnitude
        let bounds = text.boundingRect(with: CGSize(width: limit, height: limit),
                                       options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
        let width = ceil(bounds.width) + 2
        view.widthAnchor.constraint(equalToConstant: width).isActive = true
        let height = view.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        view.heightAnchor.constraint(equalToConstant: ceil(height)).isActive = true
        return view
    }

    private func scaled(_ font: UIFont) -> UIFont { UIFontMetrics(forTextStyle: .body).scaledFont(for: font, compatibleWith: traits) }

    private func baseAttributes(font: UIFont? = nil) -> Attributes { [.font: font ?? body, .foregroundColor: UIColor.label] }

    private func kind(_ node: Node) -> String { String(cString: cmark_node_get_type_string(node)) }

    private func literal(_ node: Node) -> String { cmark_node_get_literal(node).map(String.init(cString:)) ?? "" }

    private func children(_ node: Node) -> [Node] {
        var result: [Node] = []
        var child = cmark_node_first_child(node)
        while let current = child {
            result.append(current)
            child = cmark_node_next(current)
        }
        return result
    }

    private func stack(_ views: [UIView], spacing: CGFloat = 8) -> UIStackView {
        let stack = UIStackView(arrangedSubviews: views)
        stack.axis = .vertical
        stack.spacing = spacing
        return stack
    }
}

@MainActor
private final class MarkdownLabCodeBlock: UIView {
    init(language: String, code: String, text: UITextView) {
        super.init(frame: .zero)
        backgroundColor = .secondarySystemBackground
        layer.cornerRadius = 12

        let label = UILabel()
        label.font = .preferredFont(forTextStyle: .caption1)
        label.adjustsFontForContentSizeCategory = true
        label.textColor = .secondaryLabel
        label.text = language.isEmpty ? L10n.text("代码") : language
        let copy = UIButton(type: .system)
        copy.setImage(UIImage(systemName: "doc.on.doc"), for: .normal)
        copy.accessibilityLabel = L10n.text("复制代码")
        copy.isPointerInteractionEnabled = true
        copy.addAction(UIAction { _ in UIPasteboard.general.string = code }, for: .touchUpInside)
        let header = UIStackView(arrangedSubviews: [label, copy])
        header.alignment = .center
        let stack = UIStackView(arrangedSubviews: [header, MarkdownLabHorizontalScrollView(content: text)])
        stack.axis = .vertical
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 12),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -12),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            copy.widthAnchor.constraint(equalToConstant: 32),
            copy.heightAnchor.constraint(greaterThanOrEqualToConstant: 28),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }
}

@MainActor
private final class MarkdownLabTableBlock: UIView, UIContextMenuInteractionDelegate {
    private let markdown: String?

    init(grid: UIView, markdown: String?) {
        self.markdown = markdown
        super.init(frame: .zero)
        let scroll = MarkdownLabHorizontalScrollView(content: grid)
        scroll.translatesAutoresizingMaskIntoConstraints = false
        addSubview(scroll)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        addInteraction(UIContextMenuInteraction(delegate: self))
    }

    required init?(coder: NSCoder) { fatalError() }

    func contextMenuInteraction(_ interaction: UIContextMenuInteraction,
                                configurationForMenuAtLocation location: CGPoint) -> UIContextMenuConfiguration? {
        guard let markdown else { return nil }
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { _ in
            UIMenu(children: [UIAction(title: L10n.text("复制表格"), image: UIImage(systemName: "doc.on.doc")) { _ in
                UIPasteboard.general.string = markdown
            }])
        }
    }
}

@MainActor
private final class MarkdownLabHorizontalScrollView: UIScrollView {
    init(content: UIView) {
        super.init(frame: .zero)
        isDirectionalLockEnabled = true
        contentInsetAdjustmentBehavior = .never
        content.translatesAutoresizingMaskIntoConstraints = false
        addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: contentLayoutGuide.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: contentLayoutGuide.trailingAnchor),
            content.topAnchor.constraint(equalTo: contentLayoutGuide.topAnchor),
            content.bottomAnchor.constraint(equalTo: contentLayoutGuide.bottomAnchor),
            content.heightAnchor.constraint(equalTo: frameLayoutGuide.heightAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }
}
#endif
