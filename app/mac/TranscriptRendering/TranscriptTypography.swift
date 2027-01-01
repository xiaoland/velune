import AppKit

package struct TranscriptTypography {
    private let messageScale: CGFloat
    private let codeScale: CGFloat
    private let uiScale: CGFloat
    private let spacingScale: CGFloat

    package init(messageScale: CGFloat, codeScale: CGFloat, uiScale: CGFloat, spacingScale: CGFloat) {
        self.messageScale = messageScale
        self.codeScale = codeScale
        self.uiScale = uiScale
        self.spacingScale = spacingScale
    }

    package var body: NSFont { NSFont.systemFont(ofSize: NSFont.systemFontSize * messageScale) }
    package var callout: NSFont { NSFont.systemFont(ofSize: (NSFont.systemFontSize - 1) * messageScale) }
    package var caption: NSFont { NSFont.systemFont(ofSize: (NSFont.smallSystemFontSize - 1) * uiScale) }
    package var code: NSFont { NSFont.monospacedSystemFont(ofSize: (NSFont.systemFontSize - 1) * codeScale, weight: .regular) }
    package var lineSpacing: CGFloat { 2 * spacingScale }
    package var blockSpacing: CGFloat { 8 * spacingScale }

    func heading(level: Int) -> NSFont {
        let sizes: [CGFloat] = [20, 17, 15, 13, 13, 13]
        return NSFont.systemFont(ofSize: sizes[min(max(level, 1), sizes.count) - 1] * messageScale, weight: .semibold)
    }

    package func paragraph(alignment: NSTextAlignment = .natural) -> NSMutableParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.lineSpacing = lineSpacing
        style.alignment = alignment
        return style
    }

    package func plain(_ text: String, font: NSFont? = nil, color: NSColor = .labelColor, alignment: NSTextAlignment = .natural) -> NSAttributedString {
        NSAttributedString(string: text, attributes: [.font: font ?? body, .foregroundColor: color, .paragraphStyle: paragraph(alignment: alignment)])
    }

    package func chrome(_ text: String, font: NSFont, color: NSColor = .labelColor, alignment: NSTextAlignment = .natural) -> NSAttributedString {
        let style = paragraph(alignment: alignment)
        style.lineBreakMode = .byTruncatingTail
        return NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: color, .paragraphStyle: style])
    }
}
