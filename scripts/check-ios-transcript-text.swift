import Foundation
import UIKit

enum L10n {
    static func text(_ key: String) -> String { key }
}

// The content-view reuse check only needs segment boundaries, not Markdown
// syntax. The real parser is checked separately against swift-markdown.
extension TranscriptMarkdownModel {
    static func parse(_ source: String, imagePlaceholder: String = "image") -> TranscriptMarkdownModel {
        if source == "nested-fixture" {
            let placement = TranscriptMarkdownPlacement(listDepth: 1, quoteGuides: [0])
            return TranscriptMarkdownModel(segments: [
                .code(language: nil, source: "nested", placement: placement),
                .table(.init(alignments: [nil], rows: [.init(header: true, cells: [cell("Table")])], markdown: ""),
                       placement: placement),
                .thematicBreak(placement: placement),
            ])
        }
        let groups = source.components(separatedBy: "\n\n---\n\n").map { group in
            TranscriptMarkdownSegment.prose(group.components(separatedBy: "\n\n").filter { !$0.isEmpty }.map {
                TranscriptMarkdownParagraph(inlines: [TranscriptMarkdownInline(text: $0)])
            })
        }
        return TranscriptMarkdownModel(segments: Array(groups.map { [$0] }.joined(separator: [.thematicBreak(placement: .init())])))
    }
}

var failures = 0
func expect(_ condition: Bool, _ message: String) {
    if !condition {
        failures += 1
        FileHandle.standardError.write(Data("FAIL \(message)\n".utf8))
    }
}

func textViews(in view: UIView) -> [TranscriptSelectableTextView] {
    view.subviews.flatMap { child -> [TranscriptSelectableTextView] in
        if let text = child as? TranscriptSelectableTextView { return [text] + textViews(in: child) }
        return textViews(in: child)
    }
}

func cell(_ text: String) -> [TranscriptMarkdownInline] { [TranscriptMarkdownInline(text: text)] }

/// Lays out a real table block, then samples its pixels: fills stacked on a
/// separator-colored backdrop once rendered every cell dark grey.
func checkTableAppearance() {
    let table = TranscriptMarkdownTable(alignments: [nil, nil, .right], rows: [
        TranscriptMarkdownTableRow(header: true, cells: [cell("设备"), cell("状态"), cell("耗时")]),
        TranscriptMarkdownTableRow(header: false, cells: [cell("iPad"), cell(String(repeating: "覆盖安装成功，横屏启动正常。", count: 8)), cell("8 分")]),
        TranscriptMarkdownTableRow(header: false, cells: [cell("Android Phone"), cell("等待重新连接"), cell("12 分")]),
    ], markdown: "")
    let light = UITraitCollection(userInterfaceStyle: .light)
    guard case .table(_, let cells, _) = TranscriptMarkdownRenderer(traits: light).render(TranscriptMarkdownModel(segments: [.table(table)]))[0] else {
        return expect(false, "表格没有渲染成表格块")
    }
    let width: CGFloat = 600
    let block = TranscriptMarkdownTableBlockView()
    block.overrideUserInterfaceStyle = .light
    block.configure(table: table, cells: cells)
    let height = block.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
    let host = UIView(frame: CGRect(x: 0, y: 0, width: width, height: height))
    host.overrideUserInterfaceStyle = .light
    host.backgroundColor = .white
    block.frame = host.bounds
    host.addSubview(block)
    for _ in 0..<3 { block.setNeedsLayout(); host.layoutIfNeeded() }
    guard let scroll = block.subviews.compactMap({ $0 as? UIScrollView }).first else { return expect(false, "表格缺少滚动区") }
    expect(scroll.contentSize.width <= width, "长单元格应换行，不应把表格撑出可用宽度：\(scroll.contentSize.width)")
    expect(abs(scroll.contentSize.height - height) < 1, "表格实际高度与测量不一致：\(scroll.contentSize.height) / \(height)")

    let format = UIGraphicsImageRendererFormat()
    format.scale = 1
    let image = UIGraphicsImageRenderer(bounds: host.bounds, format: format).image { host.layer.render(in: $0.cgContext) }
    if let path = ProcessInfo.processInfo.environment["TABLE_PNG"] { try? image.pngData()?.write(to: URL(fileURLWithPath: path)) }
    func brightness(_ point: CGPoint) -> CGFloat {
        guard let pixel = image.cgImage?.cropping(to: CGRect(x: point.x, y: point.y, width: 1, height: 1)) else { return 0 }
        var bytes = [UInt8](repeating: 0, count: 4)
        CGContext(data: &bytes, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4, space: CGColorSpaceCreateDeviceRGB(),
                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)?.draw(pixel, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        return CGFloat(bytes[0]) / 255
    }
    let body = brightness(CGPoint(x: 5, y: height - 5)), header = brightness(CGPoint(x: 5, y: 5))
    expect(body > 0.98, "正文单元格应透出页面底色，实际亮度 \(body)")
    expect(header > 0.88 && header < body, "表头应只有淡底色，实际亮度 \(header)")
}

func checkListSpacing() {
    func paragraph(_ text: String, marker: String? = nil) -> TranscriptMarkdownParagraph {
        TranscriptMarkdownParagraph(inlines: cell(text),
                                    placement: .init(listDepth: marker == nil ? 0 : 1, marker: marker,
                                                     markerIndent: marker == nil ? nil : 0))
    }
    let model = TranscriptMarkdownModel(segments: [.prose([paragraph("一", marker: "•"), paragraph("二", marker: "•"), paragraph("后文")])])
    guard case .prose(let text) = TranscriptMarkdownRenderer(traits: UITraitCollection.current).render(model)[0] else { return }
    func spacing(_ needle: String) -> CGFloat? {
        let location = (text.string as NSString).range(of: needle).location
        return (text.attribute(.paragraphStyle, at: location, effectiveRange: nil) as? NSParagraphStyle)?.paragraphSpacing
    }
    expect((spacing("一") ?? 0) < (spacing("二") ?? 0) && spacing("二") == spacing("后文"), "列表结束后应恢复段落间距")
}

/// The message height comes from the new width, but the blocks inside share it
/// by their own heights. When those stay at the old width, narrowing a pane
/// leaves a gap above one block and clips the last lines of another.
func checkBlockHeightsAfterWidthChange() {
    let long = String(repeating: "仅补挂凭据就导致分录的 ID 全部变化，可能影响后续审计追溯。", count: 4)
    let content = TranscriptMarkdownContentView()
    let nestedContent = TranscriptMarkdownContentView(frame: CGRect(x: 0, y: 0, width: 450, height: 300))
    nestedContent.configure(source: "nested-fixture") { _ in false }
    nestedContent.layoutIfNeeded()
    expect(nestedContent.subviews.count == 3 && nestedContent.subviews.allSatisfy {
        $0.frame.minX == 42 && $0.frame.width == 408
    }, "代码块、表格和分隔线的 UIKit 布局都必须应用列表和引用缩进")

    let imageURL = "https://example.invalid/image.png"
    let imageModel = TranscriptMarkdownModel(segments: [.prose([.init(inlines: [
        .init(text: "看 "), .init(text: "示意图", link: imageURL), .init(text: " 后"),
    ])])])
    if case .prose(let rendered) = TranscriptMarkdownRenderer(traits: .current).render(imageModel)[0] {
        var hasAttachment = false
        rendered.enumerateAttribute(.attachment, in: NSRange(location: 0, length: rendered.length)) { value, _, _ in
            hasAttachment = hasAttachment || value != nil
        }
        expect(!hasAttachment, "正文图片不应产生附件")
        expect(rendered.string == "看 示意图 后", "可选择的正文应保留图片替代文字")
        expect(rendered.attribute(.link, at: 2, effectiveRange: nil) as? URL == URL(string: imageURL),
               "替代文字应保留可点击的目标")
    } else {
        expect(false, "图片段落没有生成可选择的富文本")
    }

    content.configure(source: "收到了。\n\n---\n\n" + long) { _ in true }
    for width: CGFloat in [920, 395, 640, 300] {
        let height = content.fittingHeight(forWidth: width)
        content.frame = CGRect(x: 0, y: 0, width: width, height: height)
        for _ in 0..<3 { content.layoutIfNeeded() }
        for text in textViews(in: content) {
            let needed = text.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
            expect(abs(text.bounds.height - needed) < 1, "宽 \(width) 时文本块高 \(text.bounds.height)，需要 \(needed)")
        }
    }
}

/// The header row is as tall as its copy button; measuring only the language
/// label cut the last line of code.
func checkCodeBlockHeight() {
    let block = TranscriptMarkdownCodeBlockView()
    let code = NSAttributedString(string: "let a = 1\nlet b = 2\nlet c = 3", attributes: [.font: UIFont.monospacedSystemFont(ofSize: 14, weight: .regular)])
    block.configure(language: "swift", source: code.string, text: code)
    let size = block.sizeThatFits(CGSize(width: 400, height: CGFloat.greatestFiniteMagnitude))
    block.frame = CGRect(origin: .zero, size: size)
    block.layoutIfNeeded()
    let needed = block.systemLayoutSizeFitting(CGSize(width: 400, height: 0), withHorizontalFittingPriority: .required, verticalFittingPriority: .fittingSizeLevel).height
    expect(abs(size.height - needed) <= 1, "代码块测得高 \(size.height)，排版需要 \(needed)")
}

@main
struct CheckTranscriptText {
    static func main() {
    let font = UIFont.systemFont(ofSize: 16)
    let base = NSMutableAttributedString(string: "开始一段", attributes: [.font: font])
    let view = TranscriptSelectableTextView()
    expect(view.textLayoutManager != nil, "可选择文本控件应使用 TextKit 2")
    view.setAttributedTextPreservingSelection(base)
    view.selectedRange = NSRange(location: 2, length: 2)
    let appended = NSMutableAttributedString(attributedString: base)
    appended.append(NSAttributedString(string: "\n追加", attributes: [.font: font]))
    let plan = view.setAttributedTextPreservingSelection(appended)
    expect(plan == .append(location: base.length, length: 3), "只追加时应采用追加更新")
    expect(view.selectedRange == NSRange(location: 2, length: 2), "追加后已选范围不应丢失")
    expect(view.attributedText.isEqual(to: appended), "追加后的文本内容应完整")
    view.selectedRange = NSRange(location: 2, length: 2)
    _ = view.setAttributedTextPreservingSelection(NSAttributedString(string: "改写", attributes: [.font: font]))
    expect(view.selectedRange.length == 0, "替换更新不应保留可能已改义的旧选区")

    let sizing = TranscriptSelectableTextView()
    sizing.setAttributedTextPreservingSelection(NSAttributedString(string: "short", attributes: [.font: font]))
    let shortWidth = sizing.sizeThatFits(CGSize(width: 600, height: CGFloat.greatestFiniteMagnitude)).width
    expect(shortWidth > 10 && shortWidth < 120, "短文本测量应贴合内容宽度")
    sizing.setAttributedTextPreservingSelection(NSAttributedString(
        string: "first paragraph with enough words to wrap at a narrow width\nsecond paragraph also has enough words to wrap",
        attributes: [.font: font]))
    let narrow = sizing.sizeThatFits(CGSize(width: 150, height: CGFloat.greatestFiniteMagnitude))
    let wide = sizing.sizeThatFits(CGSize(width: 600, height: CGFloat.greatestFiniteMagnitude))
    expect(narrow.height > wide.height, "宽度变窄后 TextKit 测量高度应增加")

    let model = TranscriptMarkdownModel(segments: [.prose([
        TranscriptMarkdownParagraph(inlines: [TranscriptMarkdownInline(text: "前")]),
        TranscriptMarkdownParagraph(inlines: [TranscriptMarkdownInline(text: "链接", link: "cohub://spaces/w/sessions/s")]),
    ])])
    guard case .prose(let attributed) = TranscriptMarkdownRenderer(traits: UITraitCollection.current).render(model)[0] else {
        FileHandle.standardError.write(Data("FAIL 连续正文没有渲染为单个富文本段\n".utf8))
        exit(1)
    }
    expect(attributed.string.contains("前\n链接"), "连续段落之间应保留换行")
    var linkRange = NSRange()
    let link = attributed.attribute(.link, at: attributed.length - 2, effectiveRange: &linkRange)
    expect(link != nil, "渲染后链接属性不应丢失")
    if let link { expect(String(describing: link).contains("cohub://spaces/w/sessions/s"), "渲染后的会话链接值不应丢失") }

    let tableModel = TranscriptMarkdownModel(segments: [.table(TranscriptMarkdownTable(
        alignments: [.right], rows: [TranscriptMarkdownTableRow(header: false, cells: [[TranscriptMarkdownInline(text: "值")]])],
        markdown: "| 值 |\n| -: |\n| 值 |"))])
    guard case .table(_, let tableCells, _) = TranscriptMarkdownRenderer(traits: UITraitCollection.current).render(tableModel)[0],
          let style = tableCells[0][0].attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle else {
        FileHandle.standardError.write(Data("FAIL 表格单元格没有渲染出段落样式\n".utf8))
        exit(1)
    }
    expect(style.alignment == .right, "表格对齐样式不应丢失")

    func prose(_ texts: [String]) -> NSAttributedString {
        let paragraphs = texts.map {
            TranscriptMarkdownParagraph(inlines: [TranscriptMarkdownInline(text: $0)])
        }
        guard case .prose(let rendered) = TranscriptMarkdownRenderer(traits: UITraitCollection.current)
            .render(TranscriptMarkdownModel(segments: [.prose(paragraphs)]))[0] else {
            fatalError("prose 渲染失败")
        }
        return rendered
    }
    let streamedOne = prose(["第一段"])
    let streamedTwo = prose(["第一段", "第二段"])
    expect(transcriptTextUpdatePlan(old: streamedOne, new: streamedTwo) == .append(location: streamedOne.length, length: streamedTwo.length - streamedOne.length),
           "带完整 Markdown 段落属性的追加也应识别为追加更新")

    let content = TranscriptMarkdownContentView()
    content.configure(source: "一段") { _ in false }
    let before = textViews(in: content).first
    content.configure(source: "一段\n\n追加") { _ in false }
    let after = textViews(in: content).first
    expect(before != nil && before === after, "流式追加不应重建连续正文文本视图")

    // Quote guides are decoration only; the text itself remains selectable in the
    // same UITextView. Render at the default scale and look for non-white pixels
    // inside the left guide area, while the paragraph text is indented away.
    let quoteStyle = NSMutableParagraphStyle()
    quoteStyle.firstLineHeadIndent = 18
    quoteStyle.headIndent = 18
    let quoteText = NSMutableAttributedString(string: "引用的一行\n第二行", attributes: [
        .font: font,
        .paragraphStyle: quoteStyle,
        .transcriptQuoteGuides: [0],
    ])
    let quoteView = TranscriptSelectableTextView()
    quoteView.frame = CGRect(x: 0, y: 0, width: 240, height: 120)
    quoteView.setAttributedTextPreservingSelection(quoteText)
    quoteView.layoutIfNeeded()
    quoteView.textLayoutManager?.ensureLayout(for: quoteView.bounds)
    let image = UIGraphicsImageRenderer(size: quoteView.bounds.size).image { _ in
        UIColor.white.setFill()
        UIRectFill(quoteView.bounds)
        quoteView.draw(quoteView.bounds)
    }
    var guidePixels = 0
    if let cgImage = image.cgImage, let data = cgImage.dataProvider?.data, let bytes = CFDataGetBytePtr(data) {
        let bytesPerRow = cgImage.bytesPerRow
        for y in 2..<50 {
            for x in 1..<5 {
                let offset = y * bytesPerRow + x * 4
                if offset + 2 < CFDataGetLength(data),
                   min(bytes[offset], bytes[offset + 1], bytes[offset + 2]) < 245 {
                    guidePixels += 1
                }
            }
        }
    }
    expect(guidePixels > 0, "引用段应画出左侧引用线")

    checkTableAppearance()
    checkListSpacing()
    checkBlockHeightsAfterWidthChange()
    checkCodeBlockHeight()

    if failures != 0 { exit(1) }
    print("PASS iOS transcript text")
    }
}
