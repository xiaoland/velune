#if VELUNE_DEV_CHECKS
import AppKit

/// 执行设置入口的前导图标由 ComposerButton 的 image 与 imagePosition 决定；任何刷新后都必须仍然可见。
@MainActor func composerExecutionIconChecks(directory: URL) {
    let device = DeviceStore.preview()
    let workspace = ConversationWindowModel(application: device, kind: .workspace)
    let store = workspace.focused.store
    let model = workspace.composer(for: workspace.focused)
    let composer = ComposerViewController(store: store, model: model, layout: workspace,
        send: {}, steer: {}, submission: { .blocked }, resume: {})
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1120, height: 220),
                          styleMask: [.borderless], backing: .buffered, defer: false)
    window.contentViewController = composer
    let view = composer.view
    composerCheckBackground(view)
    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.15)); view.layoutSubtreeIfNeeded() }

    /// Counts dark glyph pixels in the leading icon slot; AppKit can lay the slot out yet draw nothing.
    func ink(_ button: NSButton) -> Int {
        let slot = button.cell?.imageRect(forBounds: button.bounds) ?? .zero
        guard slot.width > 0, let rep = button.bitmapImageRepForCachingDisplay(in: button.bounds) else { return -1 }
        button.cacheDisplay(in: button.bounds, to: rep)
        var count = 0
        for x in Int(slot.minX)..<min(rep.pixelsWide, Int(slot.maxX.rounded(.up))) {
            for y in 0..<rep.pixelsHigh {
                if let color = rep.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB), color.alphaComponent > 0.3, color.brightnessComponent < 0.7 { count += 1 }
            }
        }
        return count
    }

    func probe(_ label: String, wide: Bool) {
        settle()
        guard let who = composerCheckButton(in: view, id: "composer-agent-model") else { fatalError("\(label): missing 执行设置") }
        let rect = who.cell?.imageRect(forBounds: who.bounds) ?? .zero
        let line = "\(label): title=\(who.title) image=\(who.image != nil) position=\(who.imagePosition.rawValue) frame=\(who.frame) imageRect=\(rect) hidden=\(who.isHiddenOrHasHiddenAncestor)"
        FileHandle.standardError.write(Data((line + "\n").utf8))
        precondition(who.image != nil && who.imagePosition != .noImage, "\(label): 执行设置前导图标丢失")
        precondition(rect.width > 0 && who.bounds.contains(rect), "\(label): 图标不在按钮内 \(rect)")
        precondition(ink(who) > 0, "\(label): 图标槽位已布局但没有绘制出任何像素")
        if wide { precondition(who.imagePosition == .imageLeading, "\(label): 宽布局应为前导图标加标题") }
        FileHandle.standardError.write(Data("  ink=\(ink(who)) enabled=\(who.isEnabled) tint=\(String(describing: who.contentTintColor)) font=\(String(describing: who.font?.pointSize))\n".utf8))
    }

    do {
        window.setContentSize(NSSize(width: 1120, height: 220))
        settle()
        let who = composerCheckButton(in: view, id: "composer-agent-model")!
        func report(_ name: String) { FileHandle.standardError.write(Data("variant \(name): ink=\(ink(who))\n".utf8)) }
        report("as-is")
        who.imagePosition = .imageLeading; report("reassign-position")
        who.image = NSImage(systemSymbolName: "slider.horizontal.3", accessibilityDescription: nil); report("reassign-image")
        who.font = NSFont.systemFont(ofSize: 13); report("system-font")
        who.title = "x"; report("short-title")
        let paperclip = composerCheckButton(in: view, id: "composer-attach")!
        FileHandle.standardError.write(Data("paperclip ink=\(ink(paperclip))\n".utf8))
    }
    for width: CGFloat in [1120, 1400, 700, 1120] {
        window.setContentSize(NSSize(width: width, height: 220))
        view.needsLayout = true
        probe("initial \(Int(width))", wide: width >= 700)
        for round in 1...3 {
            composer.update(store: store, model: model)
            probe("refresh \(round) \(Int(width))", wide: width >= 700)
            store.objectWillChange.send()
            probe("store change \(round) \(Int(width))", wide: width >= 700)
            device.objectWillChange.send()
            probe("device change \(round) \(Int(width))", wide: width >= 700)
        }
    }
    FileHandle.standardError.write(Data("PASS Composer execution entry keeps its leading icon across refreshes\n".utf8))
}
#endif
