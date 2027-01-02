#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings
import VeluneTranscriptModel

@MainActor func checkOutlineNavigation() {
    for running in [false, true] {
        for bottom in [false, true] {
            for hovered in [false, true] {
                let state = TranscriptBottomNavigation.state(running: running, atBottom: bottom, hovered: hovered)
                precondition(state.action == (bottom ? .previousMessage : .bottom))
                precondition(state.icon == (running && !hovered ? .loading : (bottom ? .up : .down)))
                precondition(state.label == (bottom ? L10n.text("前往上一条消息底部") : L10n.text("回到底部")))
            }
        }
    }

    let model = TranscriptModel()
    let controller = TranscriptTableController()
    let scroll = controller.view()
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 760, height: 420),
                          styleMask: .borderless, backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    window.contentView = scroll
    defer { controller.viewRemoved(); window.close() }
    scroll.layoutSubtreeIfNeeded()
    let messages: [DeliveredMessage] = (0..<24).map { index in
        DeliveredMessage(id: "message-\(index)", role: index % 3 == 1 ? .tool : (index % 3 == 0 ? .user : .assistant),
                         blocks: [.text(text: String(repeating: "Synthetic navigation message.\n", count: 4))])
    }
    func present(_ values: [DeliveredMessage], older: TranscriptOlderHistory? = nil, load: @escaping () -> Void = {}) {
        model.apply(TranscriptFixture(values), editing: .disabled)
        controller.update(TranscriptTableInput(conversationID: "navigation-fixture", items: model.items(for: .conversation),
            revision: model.contentRevision, workStatus: nil, outlineCollapsed: false, outlineAnchorID: nil,
            bottomRequest: 0, jump: nil, olderHistory: older, loadOlderHistory: load,
            followingChanged: { _ in }, outlineToggle: { _ in }, loadPayloads: { _ in },
            openConversation: { _ in }, openAgentURI: { _ in }, openArtifact: { _ in },
            editMessage: { _ in nil }, forkConversation: { _ in }, describeSettings: { _ in nil }))
    }
    present(messages)
    let expected = controller.indexByID["message-12"]!
    let tool = controller.indexByID["message-13"]!
    // Position just beyond a tool row. The preceding real message is the jump target.
    controller.commitExactHeights(in: controller.entries.indices, keeping: nil)
    controller.setFollowing(false)
    controller.setOrigin(controller.rowRect(tool).maxY + 2)
    controller.goToPreviousMessage()
    let bubbleBottom = controller.exactLayout(expected).elements.compactMap { element -> CGFloat? in
        if case .bubble(let frame) = element { return frame.maxY }
        return nil
    }.last ?? controller.heights[expected]
    let shown = controller.offsets[expected] + bubbleBottom - scroll.contentView.bounds.minY
    precondition(abs(shown - scroll.contentView.bounds.height / 3) < 2,
                 "上一条消息底边应落在可视区约三分之一处，跳过工具行")
    let anchor = controller.captureAnchor()!
    present(messages + [.init(id: "new-output", role: .assistant, blocks: [.text(text: "New output")])])
    precondition(!controller.isFollowing && controller.captureAnchor()?.id == anchor.id,
                 "跳转后新输出不得拉回底部")
    controller.setOrigin(0)
    precondition(!controller.canGoToPreviousMessage, "已到完整历史的开头时禁用")

    var requests = 0
    let ready = TranscriptOlderHistory(title: "loading", enabled: true, automatic: true)
    present(Array(messages.suffix(1)), older: ready) { requests += 1 }
    controller.setOrigin(0)
    controller.goToPreviousMessage()
    precondition(requests == 1 && controller.previousMessagePending)
    present(Array(messages.suffix(1)), older: .init(title: "loading", enabled: false, automatic: true))
    precondition(controller.previousMessagePending)
    present(messages)
    precondition(!controller.previousMessagePending && !controller.isFollowing
        && scroll.contentView.bounds.minY > 0, "上一条消息跨页后应继续定位")

    checkOutlineListPaging()
    FileHandle.standardError.write(Data("PASS outline navigation: state combinations, previous message geometry, paged jump, outline pagination and retry\n".utf8))
}

@MainActor private func checkOutlineListPaging() {
    let list = OutlineListView(sidebar: false)
    list.loadsInHiddenWindowForCheck = true
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 360, height: 180),
                          styleMask: .borderless, backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    window.contentView = list
    defer { window.close() }
    list.layoutSubtreeIfNeeded()
    let model = TranscriptModel()
    let message = DeliveredMessage(id: "sample", role: .user, timestampUnixMs: 1,
                                   blocks: [.text(text: "First line\nSecond line")])
    model.apply(TranscriptFixture([message], outline: [message.id]), editing: .disabled)
    let row = OutlineListView.row(model.userRows[0])
    precondition(row.help == message.text && row.trailing == MessageMetadata.time(message.timestampUnixMs))
    model.apply(TranscriptFixture([.init(id: "no-date", role: .user, blocks: [.text(text: "No date")])],
                                  outline: ["no-date"]), editing: .disabled)
    precondition(OutlineListView.row(model.userRows[0]).trailing == nil)
    let ready = TranscriptOlderHistory(title: L10n.text("正在加载较早消息…"), enabled: true, automatic: true)
    let loading = TranscriptOlderHistory(title: ready.title, enabled: false, automatic: true)
    let failed = TranscriptOlderHistory(title: L10n.text("重试加载较早消息"), enabled: true)
    let expired = TranscriptOlderHistory(title: L10n.text("刷新历史"), enabled: true)
    let newest = (20..<40).map { ToolTable.Row(id: "row-\($0)", title: row.title, trailing: row.trailing, help: row.help) }
    let older = (10..<20).map { ToolTable.Row(id: "row-\($0)", title: "Older") }
    let oldest = (0..<10).map { ToolTable.Row(id: "row-\($0)", title: "Oldest") }
    func apply(_ rows: [ToolTable.Row], _ paging: TranscriptOlderHistory?, reset: Bool = false) {
        list.apply(rows, earlier: paging, opening: false, reset: reset, readingID: nil)
        list.layoutSubtreeIfNeeded()
    }
    func drain() { RunLoop.main.run(until: Date().addingTimeInterval(0.05)) }
    func scrollTop() {
        list.scroll.contentView.scroll(to: .zero)
        list.scroll.reflectScrolledClipView(list.scroll.contentView)
    }

    var reads = 0
    list.loadOlder = { reads += 1; apply([], loading) }
    apply([], ready, reset: true)
    drain()
    precondition(reads == 1, "首页没有用户消息时继续翻页")
    apply([], ready)
    drain()
    precondition(reads == 2, "没有用户消息的整页不能终止自动翻页")
    apply([], failed)
    drain()
    precondition(reads == 2, "失败后等待显式重试")
    func retry(_ title: String) {
        guard let cell = list.table.view(atColumn: 0, row: 0, makeIfNecessary: true),
              let button = cell.subviews.compactMap({ $0 as? NSButton }).first else {
            fatalError("历史状态缺少可操作按钮")
        }
        precondition(button.title == title && button.isEnabled)
        button.performClick(nil)
    }
    retry(failed.title)
    precondition(reads == 3)
    apply([], expired)
    retry(expired.title)
    precondition(reads == 4)

    list.loadOlder = { reads += 1; apply(newest, loading) }
    apply(newest, ready)
    scrollTop()
    drain()
    let rowIndex = list.table.rows.firstIndex { $0.id == newest[0].id }!
    let cell = list.table.view(atColumn: 0, row: rowIndex, makeIfNecessary: true)!
    let labels = nativeCheckViews(cell).compactMap { $0 as? NSTextField }
    precondition(labels.contains { $0.stringValue == "First line Second line"
        && $0.maximumNumberOfLines == 1 && $0.lineBreakMode == .byTruncatingTail })
    precondition(labels.contains { $0.stringValue == row.trailing } && cell.toolTip == row.help)
    precondition(list.table.gridStyleMask.contains(.solidHorizontalGridLineMask)
        && list.table.rect(ofRow: rowIndex).height == list.table.rect(ofRow: rowIndex + 1).height)
    let offset = list.table.rect(ofRow: rowIndex).minY - list.scroll.contentView.bounds.minY
    apply(older + newest, ready)
    let nextIndex = list.table.rows.firstIndex { $0.id == newest[0].id }!
    let nextOffset = list.table.rect(ofRow: nextIndex).minY - list.scroll.contentView.bounds.minY
    precondition(abs(offset - nextOffset) < 1, "大纲向上插入时保留同一行的屏幕位置")
    let beforeLast = reads
    list.loadOlder = { reads += 1; apply(oldest + older + newest, nil) }
    scrollTop()
    drain()
    precondition(reads == beforeLast + 1 && list.table.rows.count == 40)
    scrollTop()
    drain()
    precondition(reads == beforeLast + 1, "到达会话开头停止加载")

    let complete = oldest + older + newest
    let appended = (40..<50).map { ToolTable.Row(id: "row-\($0)", title: "New") }
    let clip = list.scroll.contentView
    // Even a partially visible last row expresses the intent to follow the tail.
    let last = list.table.rect(ofRow: complete.count - 1)
    clip.scroll(to: NSPoint(x: 0, y: last.midY - clip.bounds.height))
    list.scroll.reflectScrolledClipView(clip)
    precondition(last.intersects(list.table.visibleRect) && last.maxY > list.table.visibleRect.maxY)
    apply(complete + appended, nil)
    let newLast = list.table.rect(ofRow: list.table.rows.count - 1)
    precondition(newLast.intersects(list.table.visibleRect), "末项可见时追加消息应跟随新的末项")

    list.table.scrollRowToVisible(12)
    let middleOrigin = clip.bounds.minY
    precondition(!newLast.intersects(list.table.visibleRect))
    apply(complete + appended + [.init(id: "row-50", title: "New")], nil)
    precondition(abs(middleOrigin - clip.bounds.minY) < 1, "阅读中间项目时追加消息不得移动视口")

    list.allowsAutomaticLoading = false
    apply([], ready, reset: true)
    drain()
    precondition(reads == beforeLast + 1, "关闭大纲后不再自动加载")
}
@MainActor func checkDockOutlineCount(_ model: ConversationWindowModel, tab: ConversationTab) {
    let outline = OutlineController(window: model, tab: tab, inPopover: false, sidebar: false)
    let history = tab.store.historyWindow
    defer { tab.store.historyWindow = history }
    tab.store.historyWindow = .complete
    let count = L10n.text("{value} 条用户消息", tab.store.transcript.userRows.count)
    func showsCount() -> Bool {
        nativeCheckViews(outline.view).compactMap { $0 as? NSTextField }.contains {
            !$0.isHiddenOrHasHiddenAncestor && $0.stringValue == count
        }
    }
    func hasGoButton() -> Bool {
        nativeCheckViews(outline.view).compactMap { $0 as? NSButton }.contains { $0.title == L10n.text("前往") }
    }
    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.1)) }
    precondition(showsCount() && hasGoButton())
    tab.store.historyWindow = .ready("outline-count-check")
    settle()
    precondition(!showsCount() && hasGoButton(), "历史未读完时隐藏停靠大纲总数，保留跳转操作")
    tab.store.historyWindow = .complete
    settle()
    precondition(showsCount(), "完整历史恢复总数")
}
#endif
