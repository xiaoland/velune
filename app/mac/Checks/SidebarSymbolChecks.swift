#if VELUNE_DEV_CHECKS
import AppKit

/// Visible strokes inside one horizontal span of a rendered row. Use the
/// left margin as the background sample, including its alpha at each scan line.
struct RowInk {
    private(set) var bounds = CGRect.null
    private(set) var center: CGFloat

    init?(_ bitmap: NSBitmapImageRep, width: CGFloat, columns: Range<CGFloat>) {
        let step = width / CGFloat(bitmap.pixelsWide)
        let start = max(0, Int(columns.lowerBound / step))
        let end = min(bitmap.pixelsWide, Int(columns.upperBound / step))
        guard start < end else { return nil }
        var weight: CGFloat = 0, weightedY: CGFloat = 0
        for y in 0..<bitmap.pixelsHigh {
            guard let background = bitmap.colorAt(x: 0, y: y)?.usingColorSpace(.deviceRGB) else { return nil }
            for x in start..<end {
                guard let color = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { return nil }
                let contrast = abs(color.alphaComponent - background.alphaComponent)
                    + abs(color.greenComponent * color.alphaComponent - background.greenComponent * background.alphaComponent)
                guard contrast > 0.12 else { continue }
                let point = CGPoint(x: CGFloat(x) * step, y: CGFloat(y) * step)
                bounds = bounds.union(CGRect(origin: point, size: CGSize(width: step, height: step)))
                weightedY += (point.y + step / 2) * contrast
                weight += contrast
            }
        }
        guard weight > 0 else { return nil }
        center = weightedY / weight
    }
}

struct SidebarSymbolMetrics {
    let symbol: RowInk
    let title: RowInk

    // Measure the composited window too. A detached button can look fine
    // even when vibrant light text is drawn on a light sidebar.
    @MainActor init?(_ button: NSButton, in canvas: NSView, snapshot: NSBitmapImageRep) {
        var rect = canvas.convert(button.bounds, from: button)
        if !canvas.isFlipped { rect.origin.y = canvas.bounds.height - rect.maxY }
        let scale = CGFloat(snapshot.pixelsWide) / canvas.bounds.width
        let pixels = rect.applying(CGAffineTransform(scaleX: scale, y: scale)).integral
        guard let image = snapshot.cgImage?.cropping(to: pixels) else { return nil }
        self.init(NSBitmapImageRep(cgImage: image), width: rect.width, slot: DisclosureGlyph.slot, gap: DisclosureGlyph.gap)
    }

    init?(_ bitmap: NSBitmapImageRep, width: CGFloat, slot: CGFloat, gap: CGFloat) {
        let split = slot + gap / 2
        guard let symbol = RowInk(bitmap, width: width, columns: 0..<split),
              let title = RowInk(bitmap, width: width, columns: split..<width) else { return nil }
        self.symbol = symbol
        self.title = title
    }
}

extension Wave4SettingsCheck {
    static func checkSidebarAction(_ button: NSButton, beside category: NSTableCellView) {
        guard let text = category.textField else { fail("没有类别名可对齐") }
        let textX = button.convert(text.alignmentRect(forFrame: text.frame), from: text.superview).minX
        let slot = DisclosureGlyph.slot
        for scale in [1, 2] {
            let bounds = button.bounds
            guard let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(bounds.width) * scale,
                                                pixelsHigh: Int(bounds.height) * scale, bitsPerSample: 8, samplesPerPixel: 4,
                                                hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                                                bytesPerRow: 0, bitsPerPixel: 0)
            else { fail("不能绘制侧栏按钮") }
            bitmap.size = bounds.size
            button.cacheDisplay(in: bounds, to: bitmap)
            guard let ink = SidebarSymbolMetrics(bitmap, width: bounds.width, slot: slot, gap: DisclosureGlyph.gap)
            else { fail("侧栏「\(button.title)」的图标或文字不可见") }
            let delta = ink.symbol.bounds.midY - ink.title.bounds.midY
            let weight = ink.symbol.center - ink.title.center
            let result = "「\(button.title)」\(scale)× 中点差 \(delta) pt，笔画重心差 \(weight) pt，图标 \(ink.symbol.bounds)，文字 \(ink.title.bounds)"
            require(abs(delta) <= 1 && abs(weight) <= 1.5, "侧栏图标未与文字对齐：" + result)
            require(abs(ink.symbol.bounds.midX - slot / 2) <= 1 && ink.symbol.bounds.width <= slot
                    && abs(ink.title.bounds.minX - textX) <= 2, "侧栏图标或文字未对齐类别列：" + result)
            print("PASS 侧栏" + result)
        }
    }
}
#endif
