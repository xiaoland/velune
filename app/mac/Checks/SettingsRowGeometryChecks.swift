#if VELUNE_DEV_CHECKS
import AppKit
import QuartzCore

@MainActor enum SettingsRowGeometryCheck {
    /// Check against the outer item so a value nested in its first line cannot pass.
    static func audit(_ window: NSWindow, page: String) {
        guard let content = window.contentView else { return }
        content.layoutSubtreeIfNeeded()
        var faults: [String] = []
        let views = nativeCheckViews(content)
        for form in views.compactMap({ $0 as? SettingsFormView }) where !form.isHiddenOrHasHiddenAncestor {
            for row in form.groupRowsForCheck where !row.isHidden && row.frame.height > 0 {
                let height = row.frame.height, line = form.style.rowHeight
                if height < line - 0.5 || (height > line + 0.5 && isSingleLine(row)) {
                    faults.append("行高 \(height)，应为 \(line)：\(nativeCheckText(in: row).prefix(40))")
                }
            }
        }
        for row in views.compactMap({ $0 as? ListValueRow }) {
            guard let value = row.value, !value.stringValue.isEmpty, !value.isHiddenOrHasHiddenAncestor,
                  !value.visibleRect.isEmpty else { continue }
            var parent = row.superview
            while let view = parent, !(view is SettingsLink || view is NSTableCellView) { parent = view.superview }
            let item = parent ?? row
            let offset = value.convert(value.bounds, to: item).midY - item.bounds.midY
            if abs(offset) > 1 { faults.append("右侧值偏离整行中心 \(offset)：\(value.stringValue.prefix(40))") }
        }
        for mark in views.compactMap({ $0 as? NSImageView })
        where mark.identifier?.rawValue == "navigation-mark" && !mark.isHiddenOrHasHiddenAncestor {
            var parent = mark.superview
            while let view = parent, !(view is SettingsLink) { parent = view.superview }
            guard let link = parent else { continue }
            let offset = mark.convert(mark.bounds, to: link).midY - link.bounds.midY
            if abs(offset) > 1 { faults.append("箭头偏离整行中心 \(offset)：\(link.accessibilityLabel() ?? "")") }
        }
        Wave4SettingsCheck.require(faults.isEmpty, "\(page) 的设置行未对齐：\n" + faults.joined(separator: "\n"))
    }

    /// Text stacked above other text, or wrapped onto more lines, makes a taller row legitimate.
    private static func isSingleLine(_ row: NSView) -> Bool {
        guard !(row is DisclosureSectionView), !nativeCheckViews(row).contains(where: { $0 is SettingsFormView || $0 is NSTextView && !($0 as! NSTextView).isFieldEditor }) else { return false }
        let texts = nativeCheckViews(row).compactMap { $0 as? NSTextField }
            .filter { !$0.stringValue.isEmpty && !$0.isHiddenOrHasHiddenAncestor }
            .map { $0.convert($0.bounds, to: row) }
        return !texts.contains { text in text.height > 22 || texts.contains { text.maxY <= $0.minY + 1 } }
    }

    /// Check the actual strokes too. The chevron can be centered while a status
    /// beside it is aligned to the first line of a two-line model name.
    static func checkValueInk(in root: NSView, expecting values: [String]) {
        let links = nativeCheckViews(root).compactMap { $0 as? SettingsLink }.filter { !$0.isHiddenOrHasHiddenAncestor }
        var faults: [String] = []
        for text in values {
            guard let link = links.first(where: { nativeCheckText(in: $0).contains(text) }),
                  let value = nativeCheckViews(link).compactMap({ $0 as? NSTextField }).first(where: { $0.stringValue == text }),
                  let mark = nativeCheckViews(link).first(where: { $0.identifier?.rawValue == "navigation-mark" }) else {
                Wave4SettingsCheck.fail("找不到「\(text)」所在的导航行")
            }
            let rect = value.convert(value.bounds, to: link)
            let arrow = mark.convert(mark.bounds, to: link)
            let size = link.bounds.size
            for scale in [1, 2] {
                guard let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width) * scale,
                    pixelsHigh: Int(size.height) * scale, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
                    isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else {
                    Wave4SettingsCheck.fail("无法绘制导航行")
                }
                bitmap.size = size
                link.cacheDisplay(in: link.bounds, to: bitmap)
                guard rect.maxX < arrow.minX,
                      let label = RowInk(bitmap, width: size.width, columns: rect.minX..<rect.maxX),
                      let glyph = RowInk(bitmap, width: size.width, columns: arrow.minX..<arrow.maxX) else {
                    Wave4SettingsCheck.fail("「\(text)」和箭头须分开且可见，文字 \(rect)，箭头 \(arrow)")
                }
                let gap = label.bounds.midY - glyph.bounds.midY
                let offset = label.bounds.midY - size.height / 2
                let result = "「\(text)」\(scale)× 文字与箭头中点差 \(gap) pt，文字与整行中点差 \(offset) pt"
                if abs(gap) > 1 || abs(offset) > 1 || abs(label.center - glyph.center) > 1.5 {
                    faults.append(result)
                } else { print("PASS " + result) }
            }
        }
        Wave4SettingsCheck.require(faults.isEmpty, "导航行右侧值未居中：\n" + faults.joined(separator: "\n"))
    }

    static func disclosureTurn() {
        let glyph = DisclosureGlyph()
        glyph.frame = NSRect(x: 0, y: 0, width: DisclosureGlyph.slot, height: DisclosureGlyph.slot)
        glyph.wantsLayer = true
        guard let layer = glyph.layer else { Wave4SettingsCheck.fail("折叠箭头缺少图层") }
        let center = CGPoint(x: layer.bounds.width * (0.5 - layer.anchorPoint.x), y: layer.bounds.height * (0.5 - layer.anchorPoint.y))
        for step in DisclosureGlyph.turn(from: .pi / 2, bounds: layer.bounds, anchor: layer.anchorPoint) {
            let moved = center.applying(CATransform3DGetAffineTransform(step))
            Wave4SettingsCheck.require(hypot(moved.x - center.x, moved.y - center.y) < 0.01, "折叠箭头应绕自身中心旋转，偏到 \(moved)")
        }
    }
}
#endif
