#if VELUNE_DEV_CHECKS
import AppKit

@MainActor func paneHeaderChecks() -> Never {
    struct Line {
        let screen: CGFloat
        let top: CGFloat
        let color: [Int]
        let background: [Int]
    }

    _ = NSApplication.shared
    _ = NSApp.setActivationPolicy(.prohibited)
    let appearance = AppearancePreferences.shared
    let initial = appearance.values
    let initialTheme = NSApp.appearance
    var fixture = AppearanceValues()
    fixture.composerWidthRatio = 0.65
    appearance.values = fixture
    var readings: [[String: Any]] = []
    var failures: [String] = []

    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }

    func measure(_ window: NSWindow, suite: String, scenario: String, zoom: Int) {
        guard let frame = window.contentView?.superview else { preconditionFailure("missing native frame") }
        for _ in 0..<5 {
            frame.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.035))
        }
        precondition(!window.isVisible && !NSApp.isActive)
        let views = descendants(frame)
        guard let tool = views.compactMap({ $0 as? ToolHeaderView }).first(where: { $0.kind == .list && !$0.isHiddenOrHasHiddenAncestor }),
              let bar = views.compactMap({ $0 as? TabBarView }).max(by: {
                  $0.convert($0.bounds, to: frame).midY < $1.convert($1.bounds, to: frame).midY
              }) else {
            preconditionFailure("missing two pane headers: \(suite) / \(scenario)")
        }
        for pixelsPerPoint in [1, 2] {
            record(frame, window: window, tool: tool, bar: bar, label: "\(suite) / \(zoom)% / \(scenario)", scale: pixelsPerPoint)
        }
    }

    func record(_ frame: NSView, window: NSWindow, tool: ToolHeaderView, bar: TabBarView, label: String, scale: Int) {
        let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil,
                                      pixelsWide: Int(frame.bounds.width) * scale, pixelsHigh: Int(frame.bounds.height) * scale,
                                      bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                      colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        bitmap.size = frame.bounds.size
        frame.cacheDisplay(in: frame.bounds, to: bitmap)
        let scaleX = CGFloat(bitmap.pixelsWide) / frame.bounds.width
        let scaleY = CGFloat(bitmap.pixelsHigh) / frame.bounds.height
        func sample(_ view: NSView, bottom: CGFloat, fraction: CGFloat) -> Line {
            let rect = view.convert(view.bounds, to: frame)
            let x = Int((rect.minX + rect.width * fraction - frame.bounds.minX) * scaleX)
            let row = Int(((frame.bounds.maxY - bottom + 0.5) * scaleY).rounded(.down))
            func rgb(_ row: Int) -> [Int] {
                let color = bitmap.colorAt(x: x, y: row)!.usingColorSpace(.deviceRGB)!
                return [color.redComponent, color.greenComponent, color.blueComponent].map { Int(($0 * 255).rounded()) }
            }
            let pixelMidY = frame.bounds.maxY - (CGFloat(row) + 0.5) / scaleY
            let inWindow = frame.convert(NSPoint(x: rect.midX, y: pixelMidY), to: nil)
            let screen = window.convertPoint(toScreen: inWindow).y
            return Line(screen: screen, top: window.frame.maxY - screen, color: rgb(row),
                        background: rgb(row - Int(5 * scaleY)))
        }
        let left = sample(tool, bottom: tool.convert(tool.bounds, to: frame).minY + 1, fraction: 0.04)
        let right = sample(bar, bottom: bar.convert(bar.bounds, to: frame).minY, fraction: 0.66)
        let label = "\(label) / \(Int(window.frame.width))pt / \(scale)×"
        readings.append(["case": label, "sidebarScreenY": left.screen, "editorScreenY": right.screen,
                         "sidebarFromTop": left.top, "editorFromTop": right.top,
                         "sidebarLine": left.color, "editorLine": right.color,
                         "sidebarBackground": left.background, "editorBackground": right.background])
        if left.screen != right.screen { failures.append("\(label): screen y \(left.screen) / \(right.screen)") }
        if left.color != right.color || left.background != right.background || left.color == left.background {
            failures.append("\(label): line \(left.color) / \(right.color), background \(left.background) / \(right.background)")
        }
    }

    for (name, mask): (String, NSWindow.StyleMask) in [
        ("unified", [.titled, .closable, .resizable, .fullSizeContentView]),
        ("no-titlebar", [.borderless, .resizable]),
    ] {
        for dark in [false, true] {
            NSApp.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            let suite = name + (dark ? "-dark" : "-light")
            let device = DeviceStore.preview()
            let model = ConversationWindowModel(application: device, kind: .workspace)
            let window = NSWindow(contentRect: .init(x: 80, y: 160, width: 1060, height: 710),
                                  styleMask: mask.union(.titled), backing: .buffered, defer: true)
            window.isReleasedWhenClosed = false
            window.isRestorable = false
            let shell = WorkspaceShell(window: window, model: model, previewEmpty: false)
            if !mask.contains(.titled) {
                window.toolbar = nil
                window.styleMask = mask
            }
            for zoom in [100, 125] {
                appearance.values.zoomPercent = zoom
                window.setContentSize(NSSize(width: 1060, height: 710))
                measure(window, suite: suite, scenario: "side-by-side", zoom: zoom)
                window.setContentSize(NSSize(width: 857, height: 710))
                measure(window, suite: suite, scenario: "narrow", zoom: zoom)
                model.tools.collapse(.left)
                RunLoop.main.run(until: Date().addingTimeInterval(0.15))
                precondition(shell.split.sidebarItem.isCollapsed, "sidebar must actually collapse")
                model.tools.showArea(.left)
                measure(window, suite: suite, scenario: "expanded", zoom: zoom)
            }
            model.split(.vertical)
            for zoom in [100, 125] {
                appearance.values.zoomPercent = zoom
                measure(window, suite: suite, scenario: "top-split", zoom: zoom)
                precondition(descendants(shell.split.view).compactMap { $0 as? TabBarView }.count == 2)
            }
            window.contentViewController = nil
            model.list.close()
            model.allTabs.forEach { $0.close() }
        }
    }
    NSApp.appearance = initialTheme
    appearance.values = initial
    if let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] {
        let path = URL(fileURLWithPath: output).appendingPathComponent("pane-header-check.txt")
        try! JSONSerialization.data(withJSONObject: readings, options: [.prettyPrinted, .sortedKeys]).write(to: path)
    }
    if !failures.isEmpty {
        FileHandle.standardError.write(Data((failures.joined(separator: "\n") + "\n").utf8))
        exit(1)
    }
    print("PASS pane headers: \(readings.count) AppKit window-coordinate and pixel comparisons")
    exit(0)
}
#endif
