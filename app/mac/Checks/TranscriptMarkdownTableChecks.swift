#if VELUNE_DEV_CHECKS
import AppKit
import VeluneTranscriptRendering

private struct MarkdownTableFixture {
    let name: String
    let source: String
    let measuresBorders: Bool
    let expectedCells: Int
}

private struct MarkdownTableSnapshot {
    let bitmap: NSBitmapImageRep
    let referenceRect: NSRect
}

private final class MarkdownTableCanvas: NSView {
    override var isFlipped: Bool { true }
    var referenceRect = NSRect.zero

    override func draw(_ dirtyRect: NSRect) {
        NSColor.white.setFill()
        NSBezierPath(rect: bounds).fill()
        NSColor.separatorColor.setFill()
        NSBezierPath(rect: referenceRect).fill()
    }
}

@MainActor func markdownTableDrawingChecks() -> Never {
    _ = NSApplication.shared
    _ = NSApp.setActivationPolicy(.prohibited)
    NSApp.appearance = NSAppearance(named: .aqua)
    let output = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] ?? "/tmp/velune-markdown-table", isDirectory: true)
    do { try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true) }
    catch { NativeCheck.fail("无法创建表格检查输出目录：\(error.localizedDescription)") }

    let table = "|   |   |   |\n| - | - | - |\n|   |   |   |\n"
    let quotedTable = "> |   |   |\n> | - | - |\n> |   |   |\n"
    let fixtures = [
        MarkdownTableFixture(name: "table-alone", source: table, measuresBorders: true, expectedCells: 6),
        MarkdownTableFixture(name: "table-then-break", source: table + "\n---\n", measuresBorders: false, expectedCells: 6),
        MarkdownTableFixture(name: "break-then-table", source: "---\n\n" + table, measuresBorders: false, expectedCells: 6),
        MarkdownTableFixture(name: "table-then-quote", source: table + "\n> 引用\n", measuresBorders: false, expectedCells: 6),
        MarkdownTableFixture(name: "quote-then-table", source: "> 引用\n\n" + table, measuresBorders: false, expectedCells: 6),
        MarkdownTableFixture(name: "quote-table-then-break", source: quotedTable + ">\n> ---\n", measuresBorders: false, expectedCells: 6),
        MarkdownTableFixture(name: "quote-break-then-table", source: "> ---\n>\n" + quotedTable, measuresBorders: false, expectedCells: 6),
        MarkdownTableFixture(name: "list-table", source: "- 项目\n\n  |   |   |\n  | - | - |\n  |   |   |\n", measuresBorders: false, expectedCells: 6),
        MarkdownTableFixture(name: "adjacent-tables", source: table + "\n" + table, measuresBorders: false, expectedCells: 12),
    ]

    var failures: [String] = []
    for fixture in fixtures {
        let text = renderedMarkdown(fixture.source)
        if text.length == 0 {
            failures.append("\(fixture.name): Markdown 没有产生正文")
            continue
        }
        failures.append(contentsOf: checkTableStructure(text, fixture: fixture.name, expectedCells: fixture.expectedCells))
        let snapshot = drawMarkdownTable(text, name: fixture.name, output: output)
        if fixture.measuresBorders {
            failures.append(contentsOf: checkDrawnBorderWidths(snapshot))
        }
    }
    if !failures.isEmpty {
        NativeCheck.fail("Markdown 表格检查失败：\n" + failures.joined(separator: "\n"))
    }
    FileHandle.standardError.write(Data("PASS Markdown table drawing: adjacent blocks rendered to bitmaps, single-cell-owned 0.5 pt borders, quote/list/table combinations\n".utf8))
    exit(0)
}

private func renderedMarkdown(_ source: String) -> NSAttributedString {
    let result = NSMutableAttributedString()
    for segment in MarkdownAttributedRenderer.render(source, typography: .current, imagePlaceholder: "图片") {
        if case .prose(let text) = segment { result.append(text) }
    }
    return result
}

@MainActor private func drawMarkdownTable(_ text: NSAttributedString, name: String, output: URL) -> MarkdownTableSnapshot {
    let width: CGFloat = 520
    let scale: CGFloat = 2
    let textView = TranscriptTextView()
    textView.show(text, frame: NSRect(x: 0, y: 0, width: width, height: 2))
    guard let layoutManager = textView.layoutManager, let container = textView.textContainer else {
        NativeCheck.fail("\(name): 正文缺少原生排版对象")
    }
    layoutManager.ensureLayout(for: container)
    let textHeight = max(24, ceil(layoutManager.usedRect(for: container).height) + 6)
    textView.show(text, frame: NSRect(x: 0, y: 0, width: width, height: textHeight))
    layoutManager.ensureLayout(for: container)

    let referenceRect = NSRect(x: 24, y: textHeight + 10, width: 120, height: 1)
    let canvas = MarkdownTableCanvas(frame: NSRect(x: 0, y: 0, width: width, height: textHeight + 28))
    canvas.referenceRect = referenceRect
    canvas.addSubview(textView)
    canvas.layoutSubtreeIfNeeded()
    guard let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil,
                                        pixelsWide: Int(canvas.bounds.width * scale),
                                        pixelsHigh: Int(canvas.bounds.height * scale),
                                        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
                                        isPlanar: false, colorSpaceName: .deviceRGB,
                                        bytesPerRow: 0, bitsPerPixel: 0)
    else { NativeCheck.fail("\(name): 无法创建位图") }
    bitmap.size = canvas.bounds.size
    if let appearance = NSAppearance(named: .aqua) {
        appearance.performAsCurrentDrawingAppearance {
            canvas.cacheDisplay(in: canvas.bounds, to: bitmap)
        }
    } else {
        canvas.cacheDisplay(in: canvas.bounds, to: bitmap)
    }
    guard let png = bitmap.representation(using: .png, properties: [:]) else {
        NativeCheck.fail("\(name): 无法编码绘制结果")
    }
    do { try png.write(to: output.appendingPathComponent("markdown-table-\(name).png")) }
    catch { NativeCheck.fail("\(name): 无法保存绘制结果：\(error.localizedDescription)") }
    return MarkdownTableSnapshot(bitmap: bitmap, referenceRect: referenceRect)
}

private func checkTableStructure(_ text: NSAttributedString, fixture: String, expectedCells: Int) -> [String] {
    var failures: [String] = []
    var cells: [NSTextTableBlock] = []
    var seen = Set<ObjectIdentifier>()
    text.enumerateAttribute(.paragraphStyle, in: NSRange(location: 0, length: text.length)) { value, _, _ in
        guard let style = value as? NSParagraphStyle else { return }
        for block in style.textBlocks {
            guard let cell = block as? NSTextTableBlock, !seen.contains(ObjectIdentifier(cell)) else { continue }
            seen.insert(ObjectIdentifier(cell))
            cells.append(cell)
        }
    }
    if cells.count != expectedCells {
        failures.append("\(fixture): 表格单元格数量 \(cells.count)，应为 \(expectedCells)")
        return failures
    }
    for cell in cells {
        let label = "\(fixture) r\(cell.startingRow)c\(cell.startingColumn)"
        if cell.table.collapsesBorders { failures.append("\(label): 表格仍打开边框合并") }
        func border(_ edge: NSRectEdge) -> CGFloat { cell.width(for: .border, edge: edge) }
        func expect(_ edge: NSRectEdge, _ expected: CGFloat, _ edgeName: String) {
            if abs(border(edge) - expected) > 0.001 {
                failures.append("\(label): \(edgeName)边 \(border(edge))，应为 \(expected)")
            }
        }
        expect(.maxX, 0.5, "右")
        expect(.maxY, 0.5, "下")
        expect(.minX, cell.startingColumn == 0 ? 0.5 : 0, "左")
        expect(.minY, cell.startingRow == 0 ? 0.5 : 0, "上")
        for edge in [NSRectEdge.minX, .maxX, .minY, .maxY] {
            if abs(cell.width(for: .padding, edge: edge) - 6) > 0.001 {
                failures.append("\(label): 内边距不等于 6")
            }
        }
        if (cell.startingRow == 0) != (cell.backgroundColor != nil) {
            failures.append("\(label): 表头底色状态错误")
        }
    }
    return failures
}

private func checkDrawnBorderWidths(_ snapshot: MarkdownTableSnapshot) -> [String] {
    guard let reference = referenceInkMass(snapshot) else { return ["table-alone: 1 pt 参照线没有绘制到其裕量"] }
    guard reference > 0.02 else { return ["table-alone: 1 pt 参照线墨色不足 \(reference)"] }
    guard let measurement = verticalBorderMeasurement(snapshot) else {
        return ["table-alone: 空白表格正文里没有找到连续竖线"]
    }
    var failures: [String] = []
    if measurement.count != 2 {
        failures.append("table-alone: 找到 \(measurement.count) 条内部竖线，三列表格应有两条")
    }
    for (index, mass) in measurement.enumerated() {
        let ratio = mass / reference
        if ratio < 0.25 || ratio > 0.75 {
            failures.append("table-alone: 第 \(index + 1) 条内部竖线相当于 1 pt 参照线的 \(ratio)，0.5 pt 细线应接近 0.5")
        }
    }
    return failures
}

private func verticalBorderMeasurement(_ snapshot: MarkdownTableSnapshot) -> [CGFloat]? {
    let bitmap = snapshot.bitmap
    var best: (row: Int, runs: [Range<Int>])?
    for y in 0..<bitmap.pixelsHigh {
        var count = 0
        for x in 0..<bitmap.pixelsWide where ink(bitmap, x: x, y: y) > 0.015 { count += 1 }
        guard (3...80).contains(count) else { continue }
        let runs = inkRuns(bitmap, row: y)
        if runs.count >= 3, runs.count > (best?.runs.count ?? 0) { best = (y, runs) }
    }
    guard let best else { return nil }
    let interior = best.runs.dropFirst().dropLast()
    return interior.map { run in
        let start = max(0, run.lowerBound - 2)
        let end = min(bitmap.pixelsWide, run.upperBound + 2)
        return (start..<end).reduce(CGFloat(0)) { $0 + ink(bitmap, x: $1, y: best.row) }
    }
}

private func inkRuns(_ bitmap: NSBitmapImageRep, row: Int) -> [Range<Int>] {
    var runs: [Range<Int>] = []
    var start: Int?
    for x in 0..<bitmap.pixelsWide {
        if ink(bitmap, x: x, y: row) > 0.015 {
            if start == nil { start = x }
        } else if let lower = start {
            runs.append(lower..<x)
            start = nil
        }
    }
    if let lower = start { runs.append(lower..<bitmap.pixelsWide) }
    return runs
}

private func referenceInkMass(_ snapshot: MarkdownTableSnapshot) -> CGFloat? {
    let bitmap = snapshot.bitmap
    let scale = CGFloat(bitmap.pixelsWide) / 520
    let x = Int((snapshot.referenceRect.midX * scale).rounded())
    var best: CGFloat = 0
    for y in 0..<bitmap.pixelsHigh where ink(bitmap, x: x, y: y) > 0.015 {
        let start = max(0, y - 3)
        let end = min(bitmap.pixelsHigh, y + 4)
        best = max(best, (start..<end).reduce(CGFloat(0)) { $0 + ink(bitmap, x: x, y: $1) })
    }
    return best
}

private func ink(_ bitmap: NSBitmapImageRep, x: Int, y: Int) -> CGFloat {
    guard let color = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { return 0 }
    let alpha = color.alphaComponent
    let red = color.redComponent * alpha + (1 - alpha)
    let green = color.greenComponent * alpha + (1 - alpha)
    let blue = color.blueComponent * alpha + (1 - alpha)
    let spread = max(red, green, blue) - min(red, green, blue)
    guard spread < 0.04 else { return 0 }
    return max(0, 1 - (red + green + blue) / 3)
}
#endif
