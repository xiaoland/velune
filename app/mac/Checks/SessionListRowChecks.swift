#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func sessionRowChecks(output: URL) {
    checkBackgroundAndUnreadMarks()
    let names = ["根会话", "一个标题很长的分支会话", "核对请求", "同步进度", "最深的分支", "同级会话", "另一个根会话"]
    let rows = zip(names, [nil, 0, 1, 2, 3, 0, nil]).map { name, parent in
        Conversation(id: name, title: name, runtimeID: "synthetic", forkParentID: parent.map { names[$0] }, unread: true)
    }
    let nodes = ConversationForkTree(conversations: rows, deviceID: "local", collapsed: [], searchActive: false,
                                     activity: { _ in .init() }).nodes
    for dark in [false, true] {
        let canvas = SidebarCheckCanvas()
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)!
        canvas.appearance = appearance
        checkHoveredActions(appearance, output: output, dark: dark)
        let width: CGFloat = 206
        var top: CGFloat = 0
        var rootMarker: CGFloat?
        var titleStarts: [CGFloat] = []
        var frames: [NSRect] = []
        for (i, node) in nodes.enumerated() {
            let secondary = i == 1 || i == 6
            let cell = SessionListRowCell(frame: NSRect(x: 0, y: top, width: width, height: secondary ? 42 : 29))
            canvas.addSubview(cell)
            cell.configure(.init(title: names[i], subtitle: secondary ? "测试设备" : nil, sourceName: nil,
                                 unread: true, failed: i == 2, activity: .init(waiting: i == 1, running: i == 3, indicator: i == 1 ? .waiting : i == 3 ? .running : .none),
                                 request: i == 2 ? "归档" : nil, requestRunning: false, fork: node,
                                 searchActive: false, canMarkRead: true, canArchive: true),
                           id: .init(section: "local", conversation: node.id), toggle: {}, read: {}, archive: {})
            cell.layoutSubtreeIfNeeded()
            let title = cell.subviews.compactMap { $0 as? NSTextField }.first { $0.stringValue == names[i] }!
            let status = cell.subviews.first { $0.identifier?.rawValue == "conversation-list-status" }!
            let branch = cell.subviews.first { $0.identifier?.rawValue == "conversation-list-branch" }!
            if i == 0 { rootMarker = status.frame.midX }
            precondition(status.frame.midX == rootMarker && abs(status.frame.midY - title.frame.midY) <= 1,
                         "各层未读和失败标记须与首行标题对齐并保持同列")
            titleStarts.append(title.alignmentRect(forFrame: title.frame).minX)
            if i == 1 {
                canvas.selection = cell.frame
                cell.backgroundStyle = .emphasized
            }
            if node.hasChildren {
                let toggle = branch.frame
                cell.setHovered(true)
                cell.layoutSubtreeIfNeeded()
                precondition(branch.frame == toggle && toggle.maxX == width,
                             "悬停时分支按钮不能让位给归档操作")
                cell.setHovered(false)
                cell.layoutSubtreeIfNeeded()
            }
            if i == 3 {
                cell.frame.size.width = 158
                cell.setHovered(true)
                cell.layoutSubtreeIfNeeded()
                let buttons = cell.subviews.compactMap { $0 as? NSButton }.filter { !$0.isHidden }
                precondition(buttons.count == 2 && buttons.contains { $0.identifier?.rawValue == "conversation-list-more" }
                             && title.frame.width >= 25 && buttons.allSatisfy { $0.frame.minX >= title.frame.maxX })
                cell.setHovered(false)
                cell.frame.size.width = width
            }
            frames.append(cell.frame)
            top += cell.frame.height
        }
        precondition(titleStarts[0] == titleStarts[6] && titleStarts[1] == titleStarts[5]
                     && titleStarts[0] < titleStarts[1] && titleStarts[1] < titleStarts[2]
                     && titleStarts[2] < titleStarts[3] && titleStarts[3] == titleStarts[4])
        canvas.frame.size = NSSize(width: width, height: top)
        canvas.layoutSubtreeIfNeeded()
        let bitmap = canvas.bitmapImageRepForCachingDisplay(in: canvas.bounds)!
        appearance.performAsCurrentDrawingAppearance { canvas.cacheDisplay(in: canvas.bounds, to: bitmap) }
        let name = dark ? "branches-dark.png" : "branches-light.png"
        try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent(name))
        let scale = CGFloat(bitmap.pixelsWide) / width
        func contrast(_ x: CGFloat, _ y: CGFloat) -> CGFloat {
            bitmap.rowContrast(x: Int(x * scale), y: Int(y * scale))
        }
        // Check actual pixels on both sides of row boundaries, including the shared deepest column.
        let trunk = titleStarts[0] + 3.5
        precondition(frames[1...5].allSatisfy { contrast(trunk, $0.minY - 1) > 0.18 && contrast(trunk, $0.minY) > 0.18 },
                     "祖先连线必须跨行连续、清晰可见")
        precondition(contrast(titleStarts[2] + 3.5, frames[3].maxY - 1) > 0.18 && contrast(trunk, frames[5].maxY - 1) < 0.05,
                     "达到缩进上限时仍须连接后代，末尾不能延伸到下一组")
    }
}

@MainActor private func checkBackgroundAndUnreadMarks() {
    var fact = ConversationActivityFact(contextRuntimeId: "runtime", conversationId: "background",
        runState: .idle, parentConversationId: nil, needsAttention: false, attentionCount: 0,
        nativeOnlyAttentionCount: 0, running: true, ownRunning: false, backgroundRunning: true,
        blocksIdleSubmission: false, stopTarget: nil, canStopBackground: true, resumable: false,
        backgroundTasksRunning: true)
    let cell = SessionListRowCell(frame: NSRect(x: 0, y: 0, width: 260, height: 29))
    func configure(_ status: ConversationActivityStatus) -> CGFloat {
        let indicator = conversationListIndicator(activity: fact, status: status)
        cell.configure(.init(title: "后台检查", subtitle: nil, sourceName: nil, unread: indicator.unread,
                             failed: false, activity: .init(running: true, indicator: indicator.activity),
                             request: nil, requestRunning: false, fork: nil, searchActive: false,
                             canMarkRead: indicator.unread, canArchive: false),
                       id: .init(section: "test", conversation: "background"), toggle: {}, read: {}, archive: {})
        cell.layoutSubtreeIfNeeded()
        return cell.subviews.compactMap { $0 as? NSTextField }.first { $0.stringValue == "后台检查" }!.frame.width
    }
    let unreadWidth = configure(.unread)
    let unread = cell.subviews.first { $0.identifier?.rawValue == "conversation-list-status" } as! NSImageView
    let background = cell.subviews.first { $0.identifier?.rawValue == "conversation-list-activity" } as! NSImageView
    precondition(unread.image != nil && background.image != nil && !background.isHidden)
    precondition(background.toolTip == L10n.text("后台任务正在运行"))
    precondition(cell.subviews.compactMap { $0 as? NSProgressIndicator }.allSatisfy(\.isHidden))
    precondition(configure(.read) == unreadWidth && unread.image == nil && !background.isHidden)
    fact.needsAttention = true
    fact.attentionCount = 1
    precondition(configure(.unread) == unreadWidth && unread.image != nil && !background.isHidden)
    precondition(background.toolTip == L10n.text("等待你处理"))
    precondition(cell.subviews.compactMap { $0 as? NSProgressIndicator }.allSatisfy(\.isHidden))
    let group = ConversationGroupSignals(waiting: 0, running: 0, failed: 0, unread: 1, backgroundRunning: 1)
    precondition(ConversationListGroupStatus.present(group) == [.background, .unread])
}

@MainActor private func checkHoveredActions(_ appearance: NSAppearance, output: URL, dark: Bool) {
    let canvas = SidebarCheckCanvas(frame: NSRect(x: 0, y: 0, width: 235, height: 71))
    canvas.appearance = appearance
    for secondary in [false, true] {
        let frame = NSRect(x: 0, y: secondary ? 29 : 0, width: canvas.frame.width, height: secondary ? 42 : 29)
        let row = SessionListRowCell(frame: frame)
        canvas.addSubview(row)
        row.configure(.init(title: "iPad app 体验优化", subtitle: secondary ? "测试设备" : nil, sourceName: nil,
                            unread: true, failed: false, activity: .init(), request: nil, requestRunning: false,
                            fork: nil, searchActive: false, canMarkRead: true, canArchive: true),
                      id: .init(section: "test", conversation: "hover"), toggle: {}, read: {}, archive: {})
        row.setHovered(true)
    }
    canvas.layoutSubtreeIfNeeded()
    let bitmap = canvas.bitmapImageRepForCachingDisplay(in: canvas.bounds)!
    appearance.performAsCurrentDrawingAppearance { canvas.cacheDisplay(in: canvas.bounds, to: bitmap) }
    let name = dark ? "actions-dark.png" : "actions-light.png"
    try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent(name))
    let scale = CGFloat(bitmap.pixelsWide) / canvas.bounds.width
    for row in canvas.subviews {
        func inkBounds(_ view: NSView) -> CGRect {
            let rect = view.convert(view.bounds, to: canvas)
            let ys = Int(rect.minY * scale)..<Int(rect.maxY * scale)
            let xs = Int(rect.minX * scale)..<Int(rect.maxX * scale)
            let ink = ys.filter { y in xs.contains { x in bitmap.rowContrast(x: x, y: y) > 0.15 } }
            guard let first = ink.first, let last = ink.last else { fatalError("操作图标不可见") }
            return CGRect(x: rect.minX, y: CGFloat(first) / scale, width: rect.width, height: CGFloat(last + 1 - first) / scale)
        }
        let buttons = row.subviews.compactMap { $0 as? NSButton }.filter { !$0.isHidden }
        let marker = row.subviews.first { $0.identifier?.rawValue == "conversation-list-status" }!
        let icons = buttons.map(inkBounds)
        let dot = inkBounds(marker)
        precondition(icons.count == 2 && abs(icons[0].maxY - icons[1].maxY) < 1 &&
                     abs(icons[0].midY - icons[1].midY) <= 0.5 && icons.allSatisfy { abs($0.midY - dot.midY) <= 1 },
                     "操作图标下沿和首行未读点须对齐：\(icons)，\(dot)")
    }
}

private extension NSBitmapImageRep {
    func rowContrast(x: Int, y: Int) -> CGFloat {
        let pixel = colorAt(x: x, y: y)!.usingColorSpace(.deviceRGB)!
        let background = colorAt(x: 0, y: y)!.usingColorSpace(.deviceRGB)!
        return max(abs(pixel.redComponent - background.redComponent), abs(pixel.greenComponent - background.greenComponent),
                   abs(pixel.blueComponent - background.blueComponent))
    }
}
#endif
