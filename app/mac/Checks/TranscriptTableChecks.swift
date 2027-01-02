#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings
import VeluneTranscriptModel

extension TranscriptTableController {
    static func checkMaterializedRowOrder() {
        let model = TranscriptModel()
        let controller = TranscriptTableController()
        let scroll = controller.view()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 800), styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        guard let document = scroll.documentView else { fatalError("合成消息列表未创建原生document") }
        func cells(_ ids: [String]) -> [TranscriptCellView] {
            document.subviews.compactMap { $0 as? TranscriptCellView }.filter { $0.rowID.map(ids.contains) == true }
        }
        func olderButton() -> NSButton? {
            cells(["transcript-older-history"]).first?.subviews.compactMap { $0 as? NSButton }
                .first { $0.accessibilityIdentifier() == "transcript-load-older-history" && !$0.isHidden }
        }
        func rowID(of element: Any) -> String? {
            var view = element as? NSView ?? (element as? NSCell)?.controlView
            while let current = view {
                if let cell = current as? TranscriptCellView { return cell.rowID }
                view = current.superview
            }
            return nil
        }
        func present(_ ids: [String], conversation: String = "synthetic-native-order",
                     earlier: TranscriptOlderHistory? = nil, refresh: UInt64 = 0,
                     loadEarlier: @escaping () -> Void = {}) {
            let messages = ids.map { id in
                let text = id == "long" ? String(repeating: "长回复中的一个段落。\n\n", count: 100) : "native order \(id)"
                return DeliveredMessage(id: id, role: id == "N" ? .client : .assistant, blocks: [.text(text: text)])
            }
            model.apply(TranscriptFixture(messages), editing: .asReported)
            let items = model.items(for: .conversation)
            precondition(items.map(\.id) == ids, "权威消息模型顺序必须保持")
            controller.update(TranscriptTableInput(conversationID: conversation, items: items, revision: model.contentRevision,
                workStatus: nil, outlineCollapsed: false, outlineAnchorID: nil, bottomRequest: 0, jump: nil,
                olderHistory: earlier, latestHistoryRefresh: refresh, loadOlderHistory: loadEarlier,
                followingChanged: { _ in }, outlineToggle: { _ in }, loadPayloads: { _ in }, openConversation: { _ in }, openAgentURI: { _ in }, openArtifact: { _ in },
                editMessage: { _ in nil }, forkConversation: { _ in }, describeSettings: { _ in nil }))
        }
        func apply(_ ids: [String]) {
            present(ids)
            controller.materializeVisibleRows(extra: document.bounds)
            let materialized = cells(ids)
            precondition(materialized.map(\.rowID) == ids.map(Optional.some), "原生cell子视图必须与消息顺序一致")
            precondition(zip(materialized, materialized.dropFirst()).allSatisfy { $0.0.frame.minY < $0.1.frame.minY }, "原生cell几何顺序必须一致")
            let axIDs = NSAccessibility.unignoredChildren(from: document.subviews).compactMap(rowID).filter(ids.contains).reduce(into: [String]()) {
                if $0.last != $1 { $0.append($1) }
            }
            precondition(axIDs == ids, "AppKit可访问性顺序不能把中间插入的消息堆到末尾")
        }
        precondition(scroll.bounds.isEmpty)
        present(["A", "C"])
        window.contentView = scroll
        scroll.layoutSubtreeIfNeeded()
        precondition(cells(["A", "C"]).map(\.rowID) == ["A", "C"],
                     "先收到快照再获得视口时，原生布局应自行物化已有消息")
        apply(["A", "C"])
        let kept = Dictionary(uniqueKeysWithValues: cells(["A", "C"]).map { ($0.rowID!, ObjectIdentifier($0)) })
        controller.focusFromKeyboard()
        precondition(controller.selectionOutlineIsFrontmostForCheck)
        apply(["A", "N", "C"])
        precondition(cells(["A", "C"]).allSatisfy { kept[$0.rowID!] == ObjectIdentifier($0) }, "中间插入不能重建已有cell")
        precondition(controller.selectionOutlineIsFrontmostForCheck, "selection overlay必须保留在所有cells之上")
        apply(["A", "C"])
        precondition(cells(["A", "C"]).allSatisfy { kept[$0.rowID!] == ObjectIdentifier($0) })
        let unchanged = document.subviews.map(ObjectIdentifier.init)
        controller.materializeVisibleRows(extra: document.bounds)
        precondition(document.subviews.map(ObjectIdentifier.init) == unchanged, "稳定物化不能改变子视图顺序或身份")
        let preferences = AppearancePreferences.shared
        let originalAppearance = preferences.values
        let originalRevision = model.contentRevision
        let originalHeight = cells(["A"]).first!.frame.height
        controller.viewRemoved()
        preferences.values.zoomPercent = originalAppearance.zoomPercent < 150 ? 150 : 100
        precondition(cells(["A", "C"]).count == 2, "外观变化不能清除后台标签的行")
        let reattached = controller.view()
        precondition(reattached === scroll, "返回标签时复用原生列表")
        apply(["A", "C"])
        precondition(model.contentRevision == originalRevision, "本地外观变化不推进消息版本")
        precondition(cells(["A"]).first!.frame.height != originalHeight, "重新挂载后按新字号排版")
        preferences.values = originalAppearance

        let newest = (0..<120).map { "new-\($0)" }
        let older = (0..<12).map { "old-\($0)" }
        let pager = TranscriptOlderHistory(title: "正在加载较早消息…", enabled: true, automatic: true)
        var clicks = 0
        func drain() { RunLoop.main.run(until: Date().addingTimeInterval(0.05)) }
        present(newest, earlier: pager, refresh: 1) { clicks += 1 }
        drain()
        precondition(controller.isFollowing && scroll.contentView.bounds.minY > 0, "最新一页打开在消息末尾")
        precondition(clicks == 0, "离顶部超过一屏时不预取较早消息")
        precondition(olderButton().map { !$0.isBordered && !$0.isEnabled } ?? true, "自动加载只显示状态，不提供按钮")
        scroll.contentView.scroll(to: .zero)
        scroll.reflectScrolledClipView(scroll.contentView)
        controller.materializeVisibleRows()
        let oldTop = cells([newest[0]]).first!.frame.minY - scroll.contentView.bounds.minY
        let loadDeadline = Date().addingTimeInterval(2)
        while clicks == 0, Date() < loadDeadline { drain() }
        drain()
        precondition(clicks == 1 && !controller.isFollowing, "滚到顶部附近自动翻页一次：\(clicks) following=\(controller.isFollowing) y=\(scroll.contentView.bounds.minY)")
        present(older + newest, refresh: 1)
        let newTop = cells([newest[0]]).first!.frame.minY - scroll.contentView.bounds.minY
        precondition(abs(newTop - oldTop) < 1 && scroll.contentView.bounds.minY > 0,
                     "向上追加后首条已读消息保留原来的位置：\(oldTop) → \(newTop)")
        present(newest, earlier: pager, refresh: 2) { clicks += 1 }
        precondition(controller.isFollowing && scroll.contentView.bounds.minY > 0, "刷新重新打开最新窗口的末尾")
        var retries = 0
        let failed = TranscriptOlderHistory(title: "重试加载较早消息", enabled: true)
        present(newest, earlier: failed, refresh: 3) { retries += 1 }
        scroll.contentView.scroll(to: .zero)
        scroll.reflectScrolledClipView(scroll.contentView)
        controller.materializeVisibleRows()
        drain()
        precondition(retries == 0, "读取失败后不自动重试")
        let retry = olderButton()!
        precondition(retry.isBordered && retry.isEnabled, "读取失败保留重试按钮")
        retry.performClick(nil)
        precondition(retries == 1, "重试按钮触发一次翻页")
        var fills = 0
        present(["short-0", "short-1"], earlier: pager, refresh: 4) { fills += 1 }
        drain()
        precondition(fills == 1 && controller.isFollowing, "内容不足一屏时自动补页并保持跟随末尾")

        present(["long"] + newest)
        // 首屏在末尾，等待离屏长回复完成原生排版再验证段落内的像素偏移。
        scroll.layoutSubtreeIfNeeded()
        let deadline = Date().addingTimeInterval(2)
        while controller.currentLayout(0) == nil && Date() < deadline { drain() }
        let first = controller.rowRect(0)
        precondition(controller.currentLayout(0)?.height == first.height && first.height > scroll.contentView.bounds.height + 330,
                     "首条长回复应覆盖滚动后的整个视口，首行 \(first)，视口 \(scroll.contentView.bounds)")
        let initialClip = controller.clipSize
        scroll.contentView.scroll(to: NSPoint(x: 0, y: 330))
        scroll.reflectScrolledClipView(scroll.contentView)
        let anchor = controller.readingAnchorForCheck!
        precondition(anchor.id == "long" && abs(anchor.offset - 330) < 1 && !controller.isFollowing,
                     "滚到长回复中段应停在指定段落，锚点 \(anchor)，原尺寸 \(initialClip)，视口 \(scroll.contentView.bounds)，跟随 \(controller.isFollowing)")
        drain()
        precondition(controller.clipSize == scroll.contentView.bounds.size && abs(scroll.contentView.bounds.minY - anchor.offset) < 1,
                     "滚动条显隐后的延迟排版不能把用户带回末尾")
        controller.focusFromKeyboard()
        precondition(controller.selectedID == anchor.id && abs(scroll.contentView.bounds.minY - anchor.offset) < 1,
                     "从长回复中途聚焦正文应保留当前阅读位置")
        present(["other"], conversation: "other")
        controller.restoring = "synthetic-native-order"
        present(["long"] + newest)
        let restored = controller.readingAnchorForCheck!
        precondition(restored.id == anchor.id && abs(restored.offset - anchor.offset) < 1 && !controller.isFollowing,
                     "会话后退应恢复长回复内的偏移，\(anchor) → \(restored)，跟随 \(controller.isFollowing)")
        var pageLoads = 0
        present(newest, earlier: pager, refresh: 5) { pageLoads += 1 }
        controller.focusFromKeyboard()
        controller.page(down: false)
        controller.page(down: false)
        precondition(controller.selectedIndex.map { controller.rowRect($0).intersects(scroll.contentView.bounds) } == true,
                     "键盘翻页后选择必须留在当前屏幕")
        for _ in newest where scroll.contentView.bounds.minY > scroll.contentView.bounds.height {
            controller.page(down: false)
        }
        drain()
        precondition(pageLoads == 1, "键盘向上翻页应和滚轮一样加载较早消息")

        let find = TranscriptFind()
        find.isShown = true
        find.query = "native"
        precondition(find.refresh(in: model, conversationID: "a") == newest[0])
        precondition(find.step(1) == newest[1])
        present(older + newest + ["new-match"])
        precondition(find.refresh(in: model, conversationID: "a") == nil && find.index == older.count + 1,
                     "后台增加查找结果时更新序号，不得向已选结果再次跳转")
        precondition(find.step(1) == newest[2])
        find.query = "late-match"
        precondition(find.refresh(in: model, conversationID: "a") == nil)
        present(newest + ["late-match"])
        precondition(find.refresh(in: model, conversationID: "a") == "late-match", "首个迟到的匹配仍需定位")
        controller.viewRemoved()
        window.contentView = nil
        checkToolGroupPresentation()
        checkOutlineNavigation()
        checkNativeFindFieldEditor(in: window)
        checkReplyAlignmentAfterTabReturn()
        FileHandle.standardError.write(Data("PASS native transcript: row and AX order, stable cells, and background-tab zoom refresh at the same message revision\n".utf8))
        FileHandle.standardError.write(Data("PASS native transcript history: latest window, infinite scroll near the top, failure retry, short-page fill, stable prepend anchor and latest refresh\n".utf8))
    }

    private static func checkReplyAlignmentAfterTabReturn() {
        let device = DeviceStore.preview()
        let model = ConversationWindowModel(application: device, kind: .workspace)
        model.start(.open(WindowSeed(conversationID: "sample-0")))
        let original = model.focused
        // 共享底部输入区时，切换标签不会改变正文视口的最终尺寸。
        model.choose(.place(.docked(.bottom)), for: .composer)
        let size = NSSize(width: 1060, height: 720)
        let host = NSWindow(contentRect: NSRect(origin: .zero, size: size),
                            styleMask: [.titled, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
        host.isReleasedWhenClosed = false
        host.isRestorable = false
        let shell = WorkspaceShell(window: host, model: model, previewEmpty: false)
        host.setContentSize(size)
        func settle() {
            shell.split.view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.2))
            shell.split.view.layoutSubtreeIfNeeded()
        }
        func publish(_ text: String) {
            // 两版等高，避免后续行高变化碰巧把正文移回正中。
            let body = String(repeating: text + " 这是正文，用来测试消息渲染。", count: 180)
            let reply = DeliveredMessage(id: "updated", role: .assistant, blocks: [.text(text: body)])
            original.store.transcript.apply(TranscriptFixture([reply]), editing: .disabled)
        }
        func visibleText(in view: NSView) -> [NSTextView] {
            if view.isHidden { return [] }
            if let text = view as? NSTextView { return [text] }
            return view.subviews.flatMap(visibleText)
        }
        func checkReply(_ text: String, _ step: String) {
            settle()
            guard let scroll = original.reading.table.scrollForCheck, scroll.window === host,
                  let reply = visibleText(in: scroll).first(where: { $0.string.contains(text) })
            else { fatalError("\(step)找不到已更新的回复") }
            let clip = scroll.contentView
            let viewport = clip.bounds
            let frame = reply.convert(reply.bounds, to: clip)
            precondition(frame.intersects(viewport) && frame.minX >= viewport.minX && frame.maxX <= viewport.maxX
                         && abs(frame.midX - viewport.midX) <= 0.5, "\(step)正文应在视口中完整居中，视口 \(viewport)，正文 \(frame)")
        }

        settle()
        publish("旧回复")
        checkReply("旧回复", "切走前")
        model.openInNewTab(device.address(of: "sample-1"))
        let other = model.focused
        settle()
        precondition(other !== original && other.reading.table.scrollForCheck?.window === host, "新标签应先显示另一会话")
        publish("新回复")
        model.selectTab(original.id)
        checkReply("新回复", "后台收到消息后返回")
        model.selectTab(other.id)
        settle()
        model.selectTab(original.id)
        checkReply("新回复", "再次切换同尺寸标签")
        FileHandle.standardError.write(Data("PASS transcript alignment after background update and repeated tab switches\n".utf8))
    }

    private static func checkNativeFindFieldEditor(in window: NSWindow) {
        let find = TranscriptFindBar()
        let host = NSView(frame: NSRect(x: 0, y: 0, width: 600, height: 200))
        window.contentView = host
        let prior = NSTextView(frame: NSRect(x: 0, y: 0, width: 220, height: 60))
        host.addSubview(prior)
        find.frame = NSRect(x: 0, y: 100, width: 400, height: 40)
        host.addSubview(find)
        precondition(window.makeFirstResponder(prior))
        defer { window.contentView = nil }
        find.apply(query: "", count: 0, index: 0, hasEarlierMessages: true)
        guard let controls = find.subviews.compactMap({ $0 as? NSStackView }).first,
              let search = controls.arrangedSubviews.compactMap({ $0 as? NSSearchField }).first,
              find.focusSearch(), let editor = search.currentEditor() as? NSTextView, editor.isFieldEditor
        else { fatalError("查找栏必须由原生搜索框取得场编辑器") }
        for label in ["上一个", "下一个"] {
            let button = controls.arrangedSubviews.compactMap { $0 as? NSButton }.first { $0.accessibilityLabel() == label }
            precondition(button?.toolTip == label, "查找箭头保留与辅助功能名称相同的提示")
        }

        var queries: [String] = []
        var steps: [Int] = []
        var closes = 0
        find.queryChanged = { queries.append($0) }
        find.navigate = { steps.append($0) }
        find.close = { closes += 1 }

        let noReplacement = NSRange(location: NSNotFound, length: 0)
        let change = Notification(name: NSControl.textDidChangeNotification, object: search)
        editor.setMarkedText("ni", selectedRange: NSRange(location: 2, length: 0), replacementRange: noReplacement)
        precondition(editor.hasMarkedText(), "查找栏保留输入法临时文本")
        find.controlTextDidChange(change)
        precondition(queries.isEmpty, "临时组字不得搜索或移动正文")
        let enter = #selector(NSResponder.insertNewline(_:))
        let escape = #selector(NSResponder.cancelOperation(_:))
        precondition(!find.control(search, textView: editor, doCommandBy: enter), "组字过程中 Return 留给场编辑器")
        precondition(!find.control(search, textView: editor, doCommandBy: escape), "组字过程中 Escape 留给场编辑器")
        precondition(steps.isEmpty && closes == 0)

        editor.insertText("你", replacementRange: editor.markedRange())
        find.controlTextDidChange(change)
        precondition(queries.last == "你", "确认组字后更新搜索")
        precondition(find.control(search, textView: editor, doCommandBy: enter) && steps == [1], "Return 查找下一个结果")
        precondition(find.control(search, textView: editor, doCommandBy: escape) && closes == 1, "查找栏处理 Escape")
        find.relinquishFocus()
        precondition(window.firstResponder === prior, "关闭查找栏应回到之前的文本输入框")
        FileHandle.standardError.write(Data("PASS transcript find field editor: marked text, committed query, Return and Escape\n".utf8))
    }
}
#endif
