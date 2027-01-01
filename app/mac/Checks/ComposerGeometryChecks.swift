#if VELUNE_DEV_CHECKS
import AppKit
import Combine
import VeluneBindings

@MainActor private func composerWrapChecks(_ text: ComposerTextView, in host: NSView) -> [String] {
    guard let scroll = text.enclosingScrollView else { fatalError("缺少正文滚动视图") }
    let clip = scroll.contentView
    let width = clip.bounds.width
    let line = scroll.frame.height - 2 * text.textContainerInset.height
    let twoLines = scroll.frame.height + line
    let threeLines = twoLines + line
    var failures: [String] = []
    var maxOffset: CGFloat = 0
    var minWidth = width
    var heights = [scroll.frame.height]
    func observe() {
        maxOffset = max(maxOffset, abs(clip.bounds.minY))
        minWidth = min(minWidth, clip.bounds.width, text.frame.width)
        if heights.last != scroll.frame.height { heights.append(scroll.frame.height) }
    }
    // 在编辑过程中采样。等到外框长高后，临时滚动和滚动条挤占的宽度都已复原。
    let center = NotificationCenter.default
    let bounds = center.publisher(for: NSView.boundsDidChangeNotification, object: clip).sink { _ in observe() }
    let frame = center.publisher(for: NSView.frameDidChangeNotification, object: text).sink { _ in observe() }
    let field = center.publisher(for: NSView.frameDidChangeNotification, object: scroll).sink { _ in observe() }
    func layout() {
        observe()
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.005))
        host.layoutSubtreeIfNeeded()
        observe()
    }
    func check(_ phase: String, height: CGFloat) {
        let travel = zip(heights, heights.dropFirst()).reduce(CGFloat.zero) { $0 + abs($1.1 - $1.0) }
        if maxOffset > 0.5 || width - minWidth > 0.5 || abs(scroll.frame.height - height) > 0.5 ||
            travel > abs(height - heights[0]) + 0.5 {
            failures.append("\(phase) 正文滚动 \(maxOffset)，宽度 \(width) → \(minWidth)，框高 \(heights)，预期 \(height)")
        }
        heights = [scroll.frame.height]
        maxOffset = 0
        minWidth = width
    }

    // 用实际字宽找到第二行末尾，同一处再经历退格、组字和上屏。
    for _ in 0..<160 {
        text.insertText("试", replacementRange: text.selectedRange())
        layout()
        if scroll.frame.height > twoLines + 0.5 { break }
    }
    check("自动折到第三行", height: threeLines)
    text.deleteBackward(nil)
    layout()
    check("退回第二行", height: twoLines)
    for marked in ["s", "sh", "shi"] {
        text.setMarkedText(marked, selectedRange: NSRange(location: marked.utf16.count, length: 0),
                           replacementRange: NSRange(location: NSNotFound, length: 0))
        layout()
    }
    check("拼音折到第三行", height: threeLines)
    precondition(text.hasMarkedText(), "自动折行时应保留输入法组字")
    text.insertText("试", replacementRange: text.markedRange())
    layout()
    check("确认组字", height: threeLines)
    withExtendedLifetime((bounds, frame, field)) {}
    text.selectAll(nil)
    text.insertText("", replacementRange: text.selectedRange())
    layout()
    return failures
}

// 多打一个字触发滚动，再退格，相同正文应该恢复原来的行数和位置。
@MainActor private func editorOverflowChecks(_ name: String, _ scroll: NSScrollView, prefix: String = "") -> [String] {
    let originalStyle = scroll.scrollerStyle
    defer { scroll.scrollerStyle = originalStyle }
    scroll.scrollerStyle = .legacy
    let failures = checkOverflowAndBackspace("\(name)（常驻滚动条）", scroll, prefix: prefix)
    scroll.scrollerStyle = .overlay
    return failures + checkOverflowAndBackspace("\(name)（悬浮滚动条）", scroll, prefix: prefix)
}

@MainActor private func checkOverflowAndBackspace(_ name: String, _ scroll: NSScrollView, prefix: String) -> [String] {
    guard let text = scroll.documentView as? NSTextView, let host = scroll.window?.contentView else {
        fatalError("缺少已挂载的正文框")
    }
    func layout() {
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.005))
        host.layoutSubtreeIfNeeded()
    }
    precondition(scroll.window?.makeFirstResponder(text) == true)
    defer {
        text.selectAll(nil)
        text.insertText("", replacementRange: text.selectedRange())
        layout()
    }
    layout()
    text.insertText(prefix + "试", replacementRange: text.selectedRange())
    layout()
    for _ in 0..<100 {
        let width = text.frame.width
        let height = scroll.frame.height
        let documentHeight = text.frame.height
        text.insertText("试", replacementRange: text.selectedRange())
        layout()
        guard scroll.documentVisibleRect.minY > 0.5 else { continue }
        let overflowWidth = text.frame.width
        text.deleteBackward(nil)
        layout()
        if abs(overflowWidth - width) > 0.5 || abs(text.frame.width - width) > 0.5 ||
            abs(text.frame.height - documentHeight) > 0.5 || abs(scroll.frame.height - height) > 0.5 ||
            abs(scroll.documentVisibleRect.minY) > 0.5 {
            return ["\(name) 多输入一字再退格，正文宽 \(width) → \(overflowWidth) → \(text.frame.width)，" +
                    "正文高 \(documentHeight) → \(text.frame.height)，框高 \(height) → \(scroll.frame.height)，" +
                    "残留滚动 \(scroll.documentVisibleRect.minY)"]
        }
        return []
    }
    return ["\(name) 输入到超出高度后未滚动到插入点"]
}

@MainActor func composerGeometryChecks(directory: URL) {
    let device = DeviceStore.preview()
    let workspace = ConversationWindowModel(application: device, kind: .workspace)
    let model = workspace.composer(for: workspace.focused)
    let composer = ComposerViewController(store: workspace.focused.store, model: model, layout: workspace,
        send: {}, steer: {}, submission: { ComposerContext(tab: workspace.focused, model: model).submission() }, resume: {})
    let host = composer.view
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 800, height: 600), styleMask: [.borderless], backing: .buffered, defer: false)
    window.contentViewController = composer
    var observations: [String] = []
    var failures: [String] = []
    var frameChanges = 0
    var primaryText: ComposerTextView?
    var settledHeights: [String: CGFloat] = [:]

    func capture(_ phase: String, host: NSView) {
        composerCheckBackground(host)
        host.layoutSubtreeIfNeeded(); host.display()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        host.display()
        guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fatalError("Missing native geometry bitmap") }
        host.cacheDisplay(in: host.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("geometry-\(phase).png"))
    }
    func sample(_ phase: String, secondHost: NSView? = nil, secondText: ComposerTextView? = nil, secondChanges: () -> Int = { 0 }) {
        var settled: [String: [(height: CGFloat, y: CGFloat, expected: CGFloat)]] = [:]
        let initialChanges = frameChanges
        let initialSecondChanges = secondChanges()
        var warmChanges = frameChanges
        var warmSecondChanges = secondChanges()
        for pass in 0..<30 {
            host.layoutSubtreeIfNeeded()
            secondHost?.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.015))
            func record(_ text: ComposerTextView, host: NSView, phase: String, changes: Int) {
                guard let scroll = text.enclosingScrollView, let container = text.textContainer, let manager = text.layoutManager else { fatalError("Missing production native scroll/text layout") }
                manager.ensureLayout(for: container)
                let usedHeight = manager.usedRect(for: container).height
                let expected = min(max(ceil(usedHeight + text.textContainerInset.height * 2), ComposerTextView.minimumHeight), ComposerTextView.maximumHeight)
                let y = host.convert(scroll.bounds, from: scroll).minY
                observations.append("\(phase),\(pass),\(scroll.frame.height),\(scroll.contentSize.width),\(text.frame.width),\(container.containerSize.width),\(usedHeight),\(y),\(changes)")
                if pass >= 10 { settled[phase, default: []].append((scroll.frame.height, y, expected)) }
            }
            if let text = primaryText ?? model.textView { record(text, host: host, phase: phase, changes: frameChanges - initialChanges) }
            if let secondHost, let secondText { record(secondText, host: secondHost, phase: phase + "-secondary", changes: secondChanges() - initialSecondChanges) }
            if pass == 9 { warmChanges = frameChanges; warmSecondChanges = secondChanges() }
        }
        for (name, frames) in settled {
            guard let last = frames.last else { continue }
            settledHeights[name] = last.height
            if frames.contains(where: { abs($0.height - last.height) > 0.5 || abs($0.y - last.y) > 0.5 }) {
                failures.append("\(name): geometry kept changing after initial settling")
            }
            if abs(last.height - last.expected) > 0.5 { failures.append("\(name): viewport \(last.height) disagrees with content \(last.expected)") }
        }
        if frameChanges - warmChanges > 2 { failures.append("\(phase): \(frameChanges - warmChanges) late native frame changes") }
        if secondChanges() - warmSecondChanges > 2 { failures.append("\(phase): \(secondChanges() - warmSecondChanges) late secondary native frame changes") }
        if ["typed-3", "deleted-1", "paste-long", "width-380"].contains(phase) { capture(phase, host: host) }
    }
    sample("empty")
    guard let text = model.textView, let scroll = text.enclosingScrollView else { fatalError("Missing inline production editor") }
    primaryText = text
    scroll.postsFrameChangedNotifications = true
    let observation = NotificationCenter.default.publisher(for: NSView.frameDidChangeNotification, object: scroll).sink { _ in frameChanges += 1 }
    precondition(window.makeFirstResponder(text))
    failures += composerWrapChecks(text, in: host)
    window.setContentSize(NSSize(width: 380, height: 600))
    sample("narrow-empty")
    failures += composerWrapChecks(text, in: host)
    let line = ComposerTextView.minimumHeight - 2 * text.textContainerInset.height
    let lines = Int((ComposerTextView.maximumHeight - 2 * text.textContainerInset.height) / line)
    failures += editorOverflowChecks("自动增高到上限", scroll, prefix: String(repeating: "\n", count: lines - 1))
    composer.setFillsHeight(true)
    window.setContentSize(NSSize(width: 380, height: composer.preferredHeight + line))
    failures += editorOverflowChecks("固定高度正文", scroll)
    composer.setFillsHeight(false)
    let fields: [(String, NSScrollView)] = [
        ("工具正文", ToolUI.text("", editable: true).scrollHost()),
        ("资源正文", ResourceTextEditor("", editable: true))
    ]
    for (name, field) in fields {
        let panel = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 300, height: 54), styleMask: .borderless,
                             backing: .buffered, defer: false)
        panel.contentView = field
        failures += editorOverflowChecks(name, field)
        panel.contentView = nil
    }
    window.setContentSize(NSSize(width: 800, height: 600))
    sample("empty-after-wrapping")
    for line in 1...5 {
        if line > 1 { text.insertText("\n", replacementRange: text.selectedRange()); sample("newline-\(line)") }
        for character in line == 1 ? "first line" : "line \(line)" {
            text.insertText(String(character), replacementRange: text.selectedRange())
            RunLoop.main.run(until: Date().addingTimeInterval(0.005))
        }
        sample("typed-\(line)")
    }
    for line in (1...4).reversed() {
        let string = text.string as NSString
        let range = string.range(of: "\n", options: .backwards)
        text.setSelectedRange(NSRange(location: range.location, length: string.length - range.location))
        text.insertText("", replacementRange: text.selectedRange())
        sample("deleted-\(line)")
    }
    composer.setFillsHeight(true)
    window.setContentSize(NSSize(width: 800, height: composer.preferredHeight))
    host.layoutSubtreeIfNeeded()
    let fixedHeight = scroll.frame.height
    text.insertText("\n第二行\n第三行", replacementRange: text.selectedRange())
    host.layoutSubtreeIfNeeded()
    if scroll.frame.height != fixedHeight || scroll.documentVisibleRect.minY <= 0 {
        failures.append("固定高度的输入框应滚动到新行并保持框高")
    }
    composer.setFillsHeight(false)
    window.setContentSize(NSSize(width: 800, height: 600))
    sample("back-to-inline")
    let board = NSPasteboard(name: .init("local.velune.geometry.\(UUID())"))
    defer { board.releaseGlobally() }
    board.setString(String(repeating: "Long synthetic wrapped content with native paste. ", count: 160), forType: .string)
    precondition(text.readSelection(from: board, type: .string))
    sample("paste-long")
    text.insertText("末", replacementRange: text.selectedRange())
    host.layoutSubtreeIfNeeded()
    if scroll.documentVisibleRect.maxY < text.bounds.maxY - text.textContainerInset.height {
        failures.append("正文达到高度上限后继续输入应滚动到末行")
    }
    for width: CGFloat in [380, 1000, 520, 800] {
        window.setContentSize(NSSize(width: width, height: 600))
        sample("width-\(Int(width))")
    }
    window.makeFirstResponder(nil); sample("blur")
    window.makeFirstResponder(text); sample("focus")
    model.captureDraft().clearIfUnchanged()
    text.insertText(String(repeating: "native wrapped words ", count: 12), replacementRange: text.selectedRange())
    sample("before-second-host")
    let secondComposer = ComposerViewController(store: workspace.focused.store, model: model, layout: workspace,
        send: {}, steer: {}, submission: { ComposerContext(tab: workspace.focused, model: model).submission() }, resume: {})
    let secondHost = secondComposer.view
    let secondWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 360, height: 600), styleMask: [.borderless], backing: .buffered, defer: false)
    secondWindow.contentViewController = secondComposer
    secondHost.layoutSubtreeIfNeeded()
    let secondText = secondComposer.editor.textView
    let secondScroll = secondComposer.editor.scrollView
    var secondaryFrameChanges = 0
    secondScroll.postsFrameChangedNotifications = true
    let secondaryObservation = NotificationCenter.default.publisher(for: NSView.frameDidChangeNotification, object: secondScroll).sink { _ in secondaryFrameChanges += 1 }
    for width: CGFloat in [360, 520, 420] {
        secondWindow.setContentSize(NSSize(width: width, height: 600))
        sample("second-host-\(Int(width))", secondHost: secondHost, secondText: secondText, secondChanges: { secondaryFrameChanges })
    }
    let preservedRange = NSRange(location: 3, length: 5)
    text.setSelectedRange(preservedRange)
    precondition(secondWindow.makeFirstResponder(secondText))
    precondition(secondText.selectedRange() == preservedRange, "移动后的输入框应保留选区")
    precondition(text.undoManager === secondText.undoManager, "同一份输入在移动后应保留撤销记录")
    sample("second-host-focused", secondHost: secondHost, secondText: secondText, secondChanges: { secondaryFrameChanges })
    precondition(window.makeFirstResponder(text))
    sample("first-host-refocused", secondHost: secondHost, secondText: secondText, secondChanges: { secondaryFrameChanges })
    capture("second-host-primary", host: host); capture("second-host-secondary", host: secondHost)
    secondWindow.contentViewController = nil
    secondWindow.contentView = nil
    sample("second-host-removed")
    let csv = "phase,pass,viewportHeight,viewportWidth,textWidth,containerWidth,usedHeight,viewportY,frameChanges\n" + observations.joined(separator: "\n")
    try! csv.write(to: directory.appendingPathComponent("geometry.csv"), atomically: true, encoding: .utf8)
    precondition(!window.isVisible && !secondWindow.isVisible && NSApp.activationPolicy() == .prohibited)
    _ = observation; _ = secondaryObservation
    if (settledHeights["typed-3"] ?? 0) <= (settledHeights["typed-1"] ?? 0) { failures.append("Third typed line did not grow inline editor") }
    if settledHeights["paste-long"] != ComposerTextView.maximumHeight { failures.append("Long native paste did not reach bounded scrolling height") }
    if (settledHeights["second-host-360-secondary"] ?? 0) <= (settledHeights["second-host-360"] ?? 0) { failures.append("Narrow simultaneous host did not get its own larger fitting height") }
    try! failures.joined(separator: "\n").write(to: directory.appendingPathComponent("geometry-failures.txt"), atomically: true, encoding: .utf8)
    if !failures.isEmpty {
        FileHandle.standardError.write(Data((failures.joined(separator: "\n") + "\n").utf8))
        exit(1)
    }
    FileHandle.standardError.write(Data("PASS 自动增高和固定高度正文、工具表单、资源库在常驻和悬浮滚动条下溢出后退格，折行宽度不变，原高度和位置恢复\n".utf8))
    FileHandle.standardError.write(Data("PASS inline native geometry: CJK and marked text wrap at two widths without transient scroll or reflow, typing/newlines/deletion/native paste/width/focus; simultaneous hosts fit independently at three widths, 30 layout passes per phase, no late native frame churn\n".utf8))
    window.contentViewController = nil
    window.contentView = nil
}

#endif
