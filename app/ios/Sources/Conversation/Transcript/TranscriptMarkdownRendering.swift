import UIKit

enum TranscriptMarkdownRenderedSegment {
    case prose(NSAttributedString)
    case code(language: String?, source: String, text: NSAttributedString, placement: TranscriptMarkdownPlacement)
    case table(TranscriptMarkdownTable, cells: [[NSAttributedString]], placement: TranscriptMarkdownPlacement)
    case thematicBreak(placement: TranscriptMarkdownPlacement)

    var placement: TranscriptMarkdownPlacement {
        switch self {
        case .prose: return .init()
        case .code(_, _, _, let placement), .table(_, _, let placement), .thematicBreak(let placement):
            return placement
        }
    }
}

/// UIKit rendering of the shared Markdown model. The structure mirrors the
/// Mac renderer's semantics, while fonts and colors use dynamic UIKit text
/// styles because this is an iPad transcript rather than a desktop document.
struct TranscriptMarkdownRenderer {
    var traits: UITraitCollection

    private var bodyPoint: CGFloat { 16 }
    private var bodyFont: UIFont {
        UIFontMetrics(forTextStyle: .body).scaledFont(for: .systemFont(ofSize: bodyPoint), compatibleWith: traits)
    }
    private var codeFont: UIFont {
        UIFontMetrics(forTextStyle: .body).scaledFont(for: .monospacedSystemFont(ofSize: bodyPoint * 0.85, weight: .regular), compatibleWith: traits)
    }

    func render(_ model: TranscriptMarkdownModel) -> [TranscriptMarkdownRenderedSegment] {
        model.segments.map { segment in
            switch segment {
            case .prose(let paragraphs): return .prose(renderProse(paragraphs))
            case .code(let language, let source, let placement):
                return .code(language: language, source: source, text: NSAttributedString(string: source, attributes: [
                    .font: codeFont,
                    .foregroundColor: UIColor.label,
                ]), placement: placement)
            case .table(let table, let placement):
                return .table(table, cells: table.rows.enumerated().map { _, row in
                    row.cells.enumerated().map { column, cell in
                        let rendered = NSMutableAttributedString(attributedString: renderInlines(
                            cell, baseFont: row.header ? emphasized(bodyFont, bold: true) : bodyFont, color: .label))
                        let style = NSMutableParagraphStyle()
                        style.lineSpacing = bodyFont.pointSize * 0.2
                        switch column < table.alignments.count ? table.alignments[column] : nil {
                        case .center: style.alignment = .center
                        case .right: style.alignment = .right
                        default: style.alignment = .natural
                        }
                        rendered.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: rendered.length))
                        return rendered
                    }
                }, placement: placement)
            case .thematicBreak(let placement): return .thematicBreak(placement: placement)
            }
        }
    }

    private func renderProse(_ paragraphs: [TranscriptMarkdownParagraph]) -> NSAttributedString {
        let output = NSMutableAttributedString()
        for (index, paragraph) in paragraphs.enumerated() {
            let font = paragraph.headingLevel.map { headingFont($0) } ?? bodyFont
            let color: UIColor = !paragraph.placement.quoteGuides.isEmpty ? .secondaryLabel : (paragraph.headingLevel == 6 ? .tertiaryLabel : .label)
            let piece = NSMutableAttributedString()
            if let marker = paragraph.placement.marker {
                piece.append(NSAttributedString(string: marker + "\t", attributes: [
                    .font: font,
                    .foregroundColor: UIColor.secondaryLabel,
                ]))
            }
            piece.append(renderInlines(paragraph.inlines, baseFont: font, color: color))
            if index < paragraphs.count - 1 {
                piece.append(NSAttributedString(string: "\n", attributes: [.font: font]))
            }
            let next = index + 1 < paragraphs.count ? paragraphs[index + 1] : nil
            let endsList = next.map { $0.placement.listDepth == 0 } ?? false
            let style = paragraphStyle(paragraph, font: font, endsList: endsList)
            piece.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: piece.length))
            let metadataRange = NSRange(location: 0, length: piece.length)
            if let headingLevel = paragraph.headingLevel {
                piece.addAttribute(.transcriptHeadingLevel, value: headingLevel, range: metadataRange)
            }
            if !paragraph.placement.quoteGuides.isEmpty {
                piece.addAttribute(.transcriptQuoteGuides, value: paragraph.placement.quoteGuides, range: metadataRange)
            }
            output.append(piece)
        }
        return output
    }

    private func renderInlines(_ inlines: [TranscriptMarkdownInline], baseFont: UIFont, color: UIColor) -> NSAttributedString {
        let output = NSMutableAttributedString()
        for inline in inlines {
            var font = inline.code ? codeFont : baseFont
            if inline.bold || inline.italic {
                font = emphasized(font, bold: inline.bold, italic: inline.italic)
            }
            var attributes: [NSAttributedString.Key: Any] = [
                .font: font,
                .foregroundColor: inline.code ? UIColor.label : color,
            ]
            if inline.code {
                attributes[.backgroundColor] = UIColor.secondarySystemFill
            }
            if inline.strikethrough {
                attributes[.strikethroughStyle] = NSUnderlineStyle.single.rawValue
            }
            if let link = inline.link {
                attributes[.link] = URL(string: link) ?? (link as NSString)
                attributes[.foregroundColor] = UIColor.veluneMarkdownLink
            }
            output.append(NSAttributedString(string: inline.text, attributes: attributes))
        }
        return output
    }

    private func paragraphStyle(_ paragraph: TranscriptMarkdownParagraph, font: UIFont, endsList: Bool) -> NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.lineSpacing = font.pointSize * 0.25
        let indent = CGFloat(paragraph.placement.indent)
        if let markerIndent = paragraph.placement.markerIndent {
            style.firstLineHeadIndent = CGFloat(markerIndent)
            style.headIndent = indent
            style.tabStops = [NSTextTab(textAlignment: .left, location: indent)]
        } else {
            style.firstLineHeadIndent = indent
            style.headIndent = indent
        }
        if paragraph.headingLevel != nil {
            style.paragraphSpacingBefore = 24
            style.paragraphSpacing = 16
        } else if paragraph.placement.marker != nil, !endsList {
            style.paragraphSpacing = 5
        } else {
            style.paragraphSpacing = 16
        }
        return style
    }

    private func headingFont(_ level: Int) -> UIFont {
        let sizes: [CGFloat] = [32, 24, 20, 16, 14, 13.6]
        let size = sizes[max(0, min(level - 1, sizes.count - 1))]
        let base = UIFont.systemFont(ofSize: size, weight: .semibold)
        return UIFontMetrics(forTextStyle: .body).scaledFont(for: base, compatibleWith: traits)
    }

    private func emphasized(_ font: UIFont, bold: Bool = false, italic: Bool = false) -> UIFont {
        var descriptor = font.fontDescriptor
        // The GitHub theme's strong text is semibold rather than heavy bold.
        if bold {
            descriptor = descriptor.addingAttributes([
                .traits: [UIFontDescriptor.TraitKey.weight: UIFont.Weight.semibold.rawValue],
            ])
        }
        if italic, let slanted = descriptor.withSymbolicTraits(descriptor.symbolicTraits.union(.traitItalic)) {
            descriptor = slanted
        }
        return UIFont(descriptor: descriptor, size: font.pointSize)
    }
}

private extension UIColor {
    /// The GitHub link color used by MarkdownUI's previous transcript theme,
    /// kept as a dynamic light/dark color without depending on SwiftUI.
    static let veluneMarkdownLink = UIColor { traits in
        if traits.userInterfaceStyle == .dark {
            return UIColor(red: 0x4c / 255, green: 0x8e / 255, blue: 0xf8 / 255, alpha: 1)
        }
        return UIColor(red: 0x2c / 255, green: 0x65 / 255, blue: 0xcf / 255, alpha: 1)
    }
}
