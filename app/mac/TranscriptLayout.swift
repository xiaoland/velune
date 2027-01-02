import AppKit
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

struct TranscriptRowLayout: @unchecked Sendable {
    enum Element {
        case olderHistory(TranscriptOlderHistory, font: NSFont, frame: NSRect)
        case text(NSAttributedString, frame: NSRect, inBubble: Bool)
        case bubble(NSRect)
        case code(language: String?, label: NSAttributedString, source: String, text: NSAttributedString, frame: NSRect, textFrame: NSRect, controlsFont: NSFont)
        case disclosure(key: String, title: NSAttributedString, symbol: String?, expanded: Bool?, frame: NSRect, live: Bool = false)
        case workStatus(TranscriptWorkStatus, text: NSAttributedString, frame: NSRect)
        case attachment(TranscriptAttachment, name: NSAttributedString, frame: NSRect)
        case turnSettings(TurnSettingsSummary, brief: NSAttributedString, frame: NSRect)
        case copy(String, frame: NSRect)
        case edit(NSRect)
        case fork(NSRect)
        case time(NSAttributedString, frame: NSRect)
    }
    var elements: [Element]
    var height: CGFloat
    var focusBounds: NSRect

    private static var zoom: CGFloat { AppearancePreferences.rendering.read().zoomScale }
    static var rowInset: CGFloat { 24 * AppearancePreferences.rendering.read().spacingScale }
    private static func topInset(_ content: TranscriptRowContent) -> CGFloat {
        content.isNested ? rowInset / 3 : rowInset
    }
    static let columnMaxWidth: CGFloat = 760
    static var headerHeight: CGFloat { max(18, ceil(NSLayoutManager().defaultLineHeight(for: TranscriptTypography.current.callout))) }
    static var blockSpacing: CGFloat { 9 * AppearancePreferences.rendering.read().spacingScale }
    static var bubblePadding: CGFloat { 12 * AppearancePreferences.rendering.read().spacingScale }
    static let bubbleMaxWidth: CGFloat = 600
    static var codePadding: CGFloat { 12 * zoom }
    static var codeLabelHeight: CGFloat { 18 * zoom }
    static var codeLabelGap: CGFloat { 6 * zoom }
    static var attachmentHeight: CGFloat { 48 * zoom }
    static var attachmentThumbnail: CGFloat { 40 * zoom }
    static let attachmentNameMaxWidth: CGFloat = 180
    static var attachmentSpacing: CGFloat { 6 * zoom }
    static var actionGap: CGFloat { 4 * zoom }
    static var actionSize: CGFloat { 22 * zoom }
    static var actionInset: CGFloat { 5 * zoom }

    static func attachmentElements(_ items: [TranscriptAttachment], column: (x: CGFloat, width: CGFloat), trailing: Bool, y: inout CGFloat, measurer: TextMeasurer) -> [Element] {
        var rows: [[(TranscriptAttachment, NSAttributedString, CGFloat)]] = [[]]
        var used: CGFloat = 0
        for item in items {
            let name = TranscriptTypography.current.chrome(item.name, font: TranscriptTypography.current.callout)
            let measuredName = measurer.size(of: name, width: 10_000).width
            let width = min(4 + attachmentThumbnail + 8 + min(ceil(measuredName) + 6, attachmentNameMaxWidth) + 10, column.width)
            if !rows[rows.count - 1].isEmpty, used + attachmentSpacing + width > column.width { rows.append([]); used = 0 }
            used += (rows[rows.count - 1].isEmpty ? 0 : attachmentSpacing) + width
            rows[rows.count - 1].append((item, name, width))
        }
        var elements: [Element] = []
        for (index, row) in rows.enumerated() {
            if index > 0 { y += attachmentSpacing }
            let total = row.map(\.2).reduce(0, +) + attachmentSpacing * CGFloat(max(row.count - 1, 0))
            var x = trailing ? column.x + column.width - total : column.x
            for (item, name, width) in row {
                elements.append(.attachment(item, name: name, frame: NSRect(x: x, y: y, width: width, height: attachmentHeight)))
                x += width + attachmentSpacing
            }
            y += attachmentHeight
        }
        return elements
    }

    static func column(for width: CGFloat) -> (x: CGFloat, width: CGFloat) {
        let columnWidth = floor(max(min(width - rowInset * 2, columnMaxWidth), 40))
        return (floor((width - columnWidth) / 2), columnWidth)
    }

    static func make(_ content: TranscriptRowContent, rendered: RenderedMessage?, width: CGFloat, measurer: TextMeasurer) -> TranscriptRowLayout {
        let column = column(for: width)
        let top = topInset(content)
        var y = top
        var contentBottom: CGFloat?
        var elements: [Element] = []
        switch content {
        case .olderHistory(let status):
            let font = TranscriptTypography.current.callout
            let title = TranscriptTypography.current.chrome(status.title, font: font)
            let size = measurer.size(of: title, width: column.width)
            let buttonWidth = min(ceil(size.width) + 26, column.width)
            let buttonHeight = max(ceil(size.height) + 8, 24)
            elements.append(.olderHistory(status, font: font,
                frame: NSRect(x: column.x + floor((column.width - buttonWidth) / 2), y: y, width: buttonWidth, height: buttonHeight)))
            y += buttonHeight
        case .work(let label, let expanded, let settings, let changes, let live):
            let frame = NSRect(x: column.x, y: y, width: column.width, height: headerHeight)
            var settingsFrame = frame
            var changeAction: Element?
            if changes {
                let caption = TranscriptTypography.current.chrome(L10n.text("查看变更"), font: TranscriptTypography.current.callout)
                let width = min(ceil(measurer.size(of: caption, width: column.width).width) + 14, column.width)
                settingsFrame.size.width -= width
                changeAction = .disclosure(key: "changes", title: caption, symbol: nil, expanded: nil,
                    frame: NSRect(x: settingsFrame.maxX + 4, y: y, width: max(width - 4, 0), height: headerHeight))
            }
            var titleFrame = settingsFrame
            if settings != nil { titleFrame.size.width = max(0, titleFrame.width - 26) }
            elements.append(.disclosure(key: "", title: TranscriptTypography.current.chrome(label, font: TranscriptTypography.current.callout, color: .secondaryLabelColor), symbol: nil, expanded: expanded, frame: titleFrame, live: live))
            if let settings {
                elements.append(.turnSettings(settings, brief: TranscriptTypography.current.chrome(settings.brief, font: TranscriptTypography.current.callout, color: .secondaryLabelColor, alignment: .right), frame: settingsFrame))
            }
            if let changeAction { elements.append(changeAction) }
            y += headerHeight
        case .workStatus(let workStatus):
            elements.append(.workStatus(workStatus, text: TranscriptTypography.current.chrome(workStatus.text, font: TranscriptTypography.current.callout, color: .secondaryLabelColor), frame: NSRect(x: column.x, y: y, width: column.width, height: headerHeight)))
            y += headerHeight
        case .end:
            break
        case .message(_, let presentation):
            let expanded = presentation.expanded
            let liveBlock = presentation.live ? rendered?.blocks.lastIndex(where: { if case .disclosure = $0 { return true }; return false }) : nil
            guard let rendered else { preconditionFailure("A message row is laid out from its rendered revision") }
            if rendered.clientSide {
                let items = rendered.blocks.compactMap { if case .attachment(let item) = $0 { return item }; return nil }
                let attachments = items.filter(\.isImage) + items.filter { !$0.isImage }
                if !attachments.isEmpty {
                    elements += attachmentElements(attachments, column: column, trailing: true, y: &y, measurer: measurer)
                }
                let maxText = floor(max(min(bubbleMaxWidth, column.width - 60) - bubblePadding * 2, 20))
                var measured: [(NSAttributedString, NSSize)] = []
                for block in rendered.blocks {
                    let text: NSAttributedString
                    switch block {
                    case .text(let value): text = value
                    case .code(_, let value, _, _): text = value
                    case .disclosure(_, let title, _, let detail, _): text = TranscriptTypography.current.plain(title + (detail.map { "\n" + $0.string } ?? ""))
                    case .attachment: continue
                    }
                    measured.append((text, measurer.size(of: text, width: maxText)))
                }
                if !measured.isEmpty {
                if !attachments.isEmpty { y += blockSpacing }
                let textWidth = min(ceil(measured.map(\.1.width).max() ?? 0) + 1, maxText)
                var inner = y + bubblePadding
                var texts: [Element] = []
                for (index, (text, _)) in measured.enumerated() {
                    if index > 0 { inner += blockSpacing }
                    let height = measurer.size(of: text, width: textWidth).height
                    texts.append(.text(text, frame: NSRect(x: column.x + column.width - textWidth - bubblePadding, y: inner, width: textWidth, height: height), inBubble: true))
                    inner += height
                }
                let bubbleHeight = inner + bubblePadding - y
                elements.append(.bubble(NSRect(x: column.x + column.width - textWidth - bubblePadding * 2, y: y, width: textWidth + bubblePadding * 2, height: bubbleHeight)))
                elements += texts
                y += bubbleHeight
                }
                if let text = presentation.deliveryCaption {
                    let caption = TranscriptTypography.current.plain(text, font: TranscriptTypography.current.caption,
                                                                     color: presentation == .submission(.unconfirmed) ? .systemOrange : .secondaryLabelColor)
                    let size = measurer.size(of: caption, width: column.width)
                    let width = ceil(size.width) + 1
                    y += 4
                    elements.append(.text(caption, frame: NSRect(x: column.x + column.width - width, y: y, width: width, height: size.height), inBubble: false))
                    y += size.height
                }

            } else {
                for (index, block) in rendered.blocks.enumerated() {
                    if index > 0 { y += blockSpacing }
                    switch block {
                    case .text(let text):
                        let height = measurer.size(of: text, width: column.width).height
                        elements.append(.text(text, frame: NSRect(x: column.x, y: y, width: column.width, height: height), inBubble: false))
                        y += height
                    case .code(let language, let text, let source, let indent):
                        let frameWidth = max(column.width - indent, codePadding * 2 + 20)
                        let textWidth = frameWidth - codePadding * 2
                        let textHeight = measurer.size(of: text, width: textWidth).height
                        let frame = NSRect(x: column.x + indent, y: y, width: frameWidth, height: codePadding * 2 + codeLabelHeight + codeLabelGap + textHeight)
                        let textFrame = NSRect(x: frame.minX + codePadding, y: y + codePadding + codeLabelHeight + codeLabelGap, width: textWidth, height: textHeight)
                        let label = TranscriptTypography.current.chrome(language ?? L10n.text("代码"), font: TranscriptTypography.current.caption, color: .secondaryLabelColor)
                        elements.append(.code(language: language, label: label, source: source, text: text, frame: frame, textFrame: textFrame, controlsFont: TranscriptTypography.current.caption))
                        y += frame.height
                    case .attachment(let item):
                        elements += attachmentElements([item], column: column, trailing: false, y: &y, measurer: measurer)
                    case .disclosure(let key, let title, let symbol, let detail, let detailMaxWidth):
                        let isExpanded = detail != nil && expanded.contains(key)
                        elements.append(.disclosure(key: key, title: TranscriptTypography.current.chrome(title, font: TranscriptTypography.current.callout, color: .secondaryLabelColor), symbol: symbol, expanded: detail == nil ? nil : isExpanded, frame: NSRect(x: column.x, y: y, width: column.width, height: headerHeight), live: index == liveBlock))
                        y += headerHeight
                        if isExpanded, let detail {
                            y += 12
                            let inset = DisclosureGlyph.indent
                            let detailWidth = max(1, min(column.width - inset, detailMaxWidth ?? column.width))
                            let height = measurer.size(of: detail, width: detailWidth).height
                            elements.append(.text(detail, frame: NSRect(x: column.x + inset, y: y, width: detailWidth, height: height), inBubble: false))
                            y += height
                        }
                    }
                }
            }
            if let actions = presentation.actions {
                contentBottom = y
                messageActions(rendered, actions: actions, column: column, y: &y, elements: &elements, measurer: measurer)
            }
        }
        let focusBounds = NSRect(x: column.x, y: top, width: column.width, height: ceil(contentBottom ?? y) - top)
        return TranscriptRowLayout(elements: elements, height: ceil(y), focusBounds: focusBounds)
    }

    private static func messageActions(_ rendered: RenderedMessage, actions: TranscriptRowContent.Actions,
                                       column: (x: CGFloat, width: CGFloat), y: inout CGFloat, elements: inout [Element], measurer: TextMeasurer) {
        let time = MessageMetadata.time(rendered.timestamp)
        let text = rendered.copiedText
        let trailing = rendered.clientSide
        guard !text.isEmpty || time != nil || actions.edit || actions.fork else { return }
        y += actionGap
        var x = trailing ? column.x + column.width - actionSize + actionInset : column.x - actionInset
        var placed = 0
        if !text.isEmpty { elements.append(.copy(text, frame: NSRect(x: x, y: y, width: actionSize, height: actionSize))); placed += 1 }
        if actions.edit {
            if placed > 0 { x = trailing ? x - actionSize - 2 : x + actionSize + 2 }
            elements.append(.edit(NSRect(x: x, y: y, width: actionSize, height: actionSize))); placed += 1
        }
        if actions.fork {
            if placed > 0 { x = trailing ? x - actionSize - 2 : x + actionSize + 2 }
            elements.append(.fork(NSRect(x: x, y: y, width: actionSize, height: actionSize))); placed += 1
        }
        if let time {
            let label = TranscriptTypography.current.plain(time, font: TranscriptTypography.current.caption, color: .secondaryLabelColor)
            let size = measurer.size(of: label, width: column.width)
            let buttons = placed == 0 ? 0 : CGFloat(placed) * actionSize + CGFloat(placed - 1) * 2
            let x = trailing ? column.x + column.width - (buttons == 0 ? 0 : buttons + 6) - ceil(size.width) : column.x + (buttons == 0 ? 0 : buttons + 4)
            elements.append(.time(label, frame: NSRect(x: x, y: y + (actionSize - size.height) / 2, width: ceil(size.width) + 1, height: size.height)))
        }
        y += actionSize
    }

    static func estimate(_ content: TranscriptRowContent, width: CGFloat) -> CGFloat {
        let column = column(for: width)
        switch content {
        case .olderHistory: return rowInset + max(headerHeight + 8, 24)
        case .work, .workStatus: return rowInset + headerHeight
        case .end: return rowInset
        case .message(let message, let presentation):
            let expanded = presentation.expanded
            let fontScale = AppearancePreferences.rendering.read().messageScale
            let charactersPerLine = max(column.width / (7.5 * fontScale), 8)
            let lineHeight = 19 * fontScale
            var height: CGFloat = 0
            for (index, block) in message.blocks.enumerated() {
                if index > 0 { height += blockSpacing }
                switch block {
                case .text(let text), .notice(let text):
                    var newlines = 0
                    for byte in text.utf8 where byte == 10 { newlines += 1 }
                    let wrapped = ceil(CGFloat(text.utf16.count) / charactersPerLine)
                    height += CGFloat(max(newlines + 1, Int(wrapped))) * lineHeight
                case .reasoning, .tool, .runtimeFailure:
                    height += headerHeight
                    if !expanded.isEmpty { height += 60 }
                case .contextCompaction:
                    height += headerHeight
                    if let key = RenderedMessage.disclosureKey(block, at: index), expanded.contains(key) { height += 60 }
                case .agentSender:
                    height += 16
                case .image, .file:
                    height += attachmentHeight
                }
            }
            let copied = presentation.actions != nil && message.role != .system && !message.text.isEmpty
            return topInset(content) + max(height, lineHeight) + (message.role == .user || message.role == .client ? bubblePadding * 2 : 0) + (copied || presentation.deliveryCaption != nil ? actionGap + actionSize : 0)
        }
    }
}
