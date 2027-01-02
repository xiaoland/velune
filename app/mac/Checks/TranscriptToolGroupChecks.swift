#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings
import VeluneTranscriptModel

extension TranscriptTableController {
    /// A still pointer sends no mouse event, so scrolling itself must end the hover.
    private static func checkHoverEndsWhenContentScrollsAway() {
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 200, height: 100))
        let content = NSView(frame: NSRect(x: 0, y: 0, width: 200, height: 600))
        let row = NSView(frame: NSRect(x: 0, y: 40, width: 200, height: 24))
        content.addSubview(row)
        scroll.documentView = content
        let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = scroll
        defer { window.close() }
        scroll.contentView.scroll(to: .zero)
        var hovered = false
        let hover = HoverTracking(row) { hovered = $0 }
        for _ in 0..<3 { hover.update() }
        precondition(row.trackingAreas.filter { $0.owner === hover }.count == 1, "滚动重算时不能重复创建 hover 监听区")
        let pointer = row.convert(NSPoint(x: 20, y: 12), to: nil)
        hover.pointerForCheck = pointer
        hover.mouseEntered(with: NSEvent.enterExitEvent(with: .mouseEntered, location: pointer, modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil, eventNumber: 0, trackingNumber: 0, userData: nil)!)
        scroll.contentView.scroll(to: NSPoint(x: 0, y: 4))
        precondition(hovered, "指针仍在行内时应保留 hover")
        scroll.contentView.scroll(to: NSPoint(x: 0, y: 30))
        precondition(!hovered, "内容滚离静止的指针后应立即结束 hover")
    }

    static func checkToolGroupPresentation() {
        let model = TranscriptModel()
        let controller = TranscriptTableController()
        let scroll = controller.view()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 650),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = scroll
        scroll.layoutSubtreeIfNeeded()
        let groupID = "tools:read:0"
        let read = TranscriptBlockRange(id: "read:0", messageId: "read", start: 0, end: 1)
        let command = TranscriptBlockRange(id: "command:0", messageId: "command", start: 0, end: 1)
        let border = TranscriptBlockRange(id: "thought:0", messageId: "thought", start: 0, end: 1)
        let diff = TranscriptBlockRange(id: "edit:0", messageId: "edit", start: 0, end: 1)
        let messages: [DeliveredMessage] = [
            .init(id: "user", role: .user, blocks: [.text(text: "检查工作过程。")]),
            .init(id: "read", role: .tool, blocks: [.tool(toolId: "read", title: "读取 README", state: .completed, output: nil, linkedConversationId: nil)]),
            .init(id: "command", role: .tool, blocks: [.tool(toolId: "command", title: "curl --version", state: .failed, output: .inline(text: "synthetic error"), linkedConversationId: nil)]),
            .init(id: "thought", role: .assistant, blocks: [.text(text: "接下来检查变更。")]),
            .init(id: "edit", role: .tool, blocks: [.tool(toolId: "edit", title: "修改文件", state: .completed, output: .inline(text: "-before\n+after"), linkedConversationId: nil)]),
        ]
        func present(running: Bool, includeFailure: Bool) {
            let summary: [TranscriptSummaryPart] = includeFailure
                ? [.init(template: "1 次失败", args: []), .init(template: "读取 1 个文件", args: [])]
                : [.init(template: "正在运行：{value}", args: ["读取 README"])]
            let group = TranscriptToolGroup(id: groupID, calls: includeFailure ? [read, command] : [read],
                summary: summary, activeTitle: running ? "读取 README" : nil,
                activeCallIds: running ? [read.id] : [], failed: includeFailure ? 1 : 0,
                declined: 0, waitingApproval: 0, interrupted: 0, edits: [])
            let edited = TranscriptToolGroup(id: "tools:edit:0", calls: [diff],
                summary: [.init(template: "编辑 1 个文件", args: [])], activeTitle: nil, failed: 0, declined: 0,
                waitingApproval: 0, interrupted: 0, edits: [.init(call: diff, paths: ["src/lib.rs"], hasDiff: true)])
            let steps: [TranscriptWorkStep] = includeFailure ? [.toolGroup(group: group), .blocks(range: border), .toolGroup(group: edited)]
                : [.toolGroup(group: group)]
            let turn = TranscriptTurn(id: "t", userMessageId: "user", segments: [TranscriptSegment(id: "t", workMessageIds: includeFailure ? ["read", "command", "thought", "edit"] : ["read"], workSteps: steps, workStatus: includeFailure ? [summary[0]] : [], live: nil, reply: nil, isRunning: running, showsTurnDetails: true)], durationMs: running ? nil : 500, isRunning: running, canFork: false, outcome: running ? nil : .completed, settings: nil, usage: nil)
            model.apply(TranscriptFixture(messages, turns: [turn], items: [
                .message(id: "user", messageId: "user"), .work(turnId: "t", segmentId: "t")
            ]), editing: .disabled)
            controller.update(TranscriptTableInput(conversationID: "tool-group-fixture", items: model.items(for: .conversation),
                revision: model.contentRevision,
                workStatus: running ? .init(text: L10n.text("等待工具调用结束"), isLive: true, hidesWhenToolVisible: true) : nil,
                outlineCollapsed: false, outlineAnchorID: nil, bottomRequest: 0, jump: nil,
                followingChanged: { _ in }, outlineToggle: { _ in }, loadPayloads: { _ in }, openConversation: { _ in },
                openAgentURI: { _ in }, openArtifact: { _ in }, editMessage: { _ in nil }, forkConversation: { _ in },
                describeSettings: { _ in nil }))
            controller.materializeVisibleRows()
        }
        func button(_ id: String, matching label: String) -> FullRowButton {
            guard let cell = controller.visibleCells[id],
                  let button = nativeCheckViews(cell).compactMap({ $0 as? FullRowButton }).first(where: {
                      !$0.isHidden && $0.attributedTitle.string.contains(label)
                  }) else { fatalError("Missing disclosure for \(id)") }
            return button
        }
        func click(_ id: String, matching label: String) { button(id, matching: label).performClick(nil) }
        func checkNoChangeReview(_ id: String) {
            guard let cell = controller.visibleCells[id] else { fatalError("Missing header for \(id)") }
            let buttons = nativeCheckViews(cell).compactMap { $0 as? NSButton }
            precondition(!buttons.contains { !$0.isHiddenOrHasHiddenAncestor && $0.attributedTitle.string == L10n.text("查看变更") },
                         "The suspended change review must not appear on \(id), even for a recorded patch")
        }
        func capture(_ name: String) {
            guard let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] else { return }
            SettingsRedesignCheck.capture(window, to: URL(fileURLWithPath: output, isDirectory: true), as: name)
        }
        present(running: true, includeFailure: false)
        precondition(controller.indexByID[groupID] == nil && controller.indexByID[read.id] != nil,
                     "A single tool is shown directly")
        let singleton = button(read.id, matching: "读取 README")
        precondition(singleton.accessibilityValue() as? String == L10n.text("进行中"),
                     "A running singleton exposes its state on the tool itself")
        let status = controller.visibleCells["transcript-work-status"]!
        precondition(!status.isAccessibilityElement(), "The visible running tool replaces the footer announcement")
        present(running: true, includeFailure: true)
        let groupButton = button(groupID, matching: "1 次失败")
        precondition(groupButton.accessibilityValue() as? String == L10n.text("进行中"))
        capture("tool-groups-running")
        let runningWorkID = controller.workChildParents[groupID]!
        checkNoChangeReview(runningWorkID)
        checkNoChangeReview("tools:edit:0")
        click(runningWorkID, matching: L10n.text("工作中"))
        checkNoChangeReview(runningWorkID)
        precondition(controller.visibleCells["transcript-work-status"]!.isAccessibilityElement(),
                     "The footer explains the wait when the running group is hidden")
        click(runningWorkID, matching: L10n.text("工作中"))
        let originalCell = controller.visibleCells[groupID]
        click(groupID, matching: "1 次失败")
        precondition(controller.indexByID[read.id] != nil)
        present(running: false, includeFailure: true)
        precondition(button(groupID, matching: "1 次失败").accessibilityValue() == nil)
        precondition(controller.visibleCells[groupID] === originalCell && controller.indexByID[command.id] != nil,
                     "A manually opened batch remains open on completion")
        precondition(controller.indexByID[diff.id] == nil, "A different batch keeps its default collapsed state")
        checkNoChangeReview(controller.workChildParents[groupID]!)
        checkNoChangeReview("tools:edit:0")
        capture("tool-groups-completed-expanded")
        let appearance = AppearancePreferences.shared
        let original = appearance.values
        for zoom in [100, 125] {
            appearance.values.zoomPercent = zoom
            present(running: false, includeFailure: true)
            controller.visibleCells.values.forEach { $0.layoutSubtreeIfNeeded() }
            let group = controller.indexByID[groupID]!
            let first = controller.indexByID[read.id]!
            let second = controller.indexByID[command.id]!
            let primary = controller.indexByID[border.id]!
            let firstTop = button(read.id, matching: "读取 README").convert(NSPoint.zero, to: controller.visibleCells[read.id]!).y
            let secondTop = button(command.id, matching: "curl --version").convert(NSPoint.zero, to: controller.visibleCells[command.id]!).y
            let primaryCell = controller.visibleCells[border.id]!
            let text = nativeCheckViews(primaryCell).compactMap { $0 as? TranscriptTextView }.first!
            let primaryTop = text.convert(NSPoint.zero, to: primaryCell).y
            precondition(firstTop == secondTop && secondTop <= primaryTop / 2, "Nested disclosure rows must read as one group at \(zoom)%")
            let header = controller.rowRect(group)
            let children = controller.rowRect(first).height + controller.rowRect(second).height
            let expandedY = controller.rowRect(primary).minY
            click(groupID, matching: "1 次失败")
            precondition(controller.rowRect(controller.indexByID[groupID]!) == header)
            let collapsedY = controller.rowRect(controller.indexByID[border.id]!).minY
            precondition(abs(expandedY - collapsedY - children) < 1, "Collapsing removes exactly the nested rows")
            click(groupID, matching: "1 次失败")
            if zoom == 100 { capture("nested-work-light") }
        }
        appearance.values = original
        present(running: false, includeFailure: true)
        click(command.id, matching: "curl --version")
        let call = controller.visibleCells[command.id]!
        call.layoutSubtreeIfNeeded()
        let title = nativeCheckViews(call).compactMap { $0 as? NSTextField }.first { $0.stringValue == "curl --version" }!
        let output = nativeCheckViews(call).compactMap { $0 as? TranscriptTextView }.first { $0.string == "synthetic error" }!
        precondition(title.convert(title.bounds, to: call).minX == output.convert(output.bounds, to: call).minX,
                     "Tool status icons must leave the disclosure title aligned with its output")
        capture("tool-output-disclosure-expanded")
        click(command.id, matching: "curl --version")
        let workID = controller.workChildParents[groupID]!
        click(workID, matching: "工作了")
        click(workID, matching: "工作了")
        click(groupID, matching: "1 次失败")
        precondition(controller.indexByID[command.id] == nil)
        let disclosure = button(groupID, matching: "1 次失败")
        capture("tool-groups-completed-collapsed")
        disclosure.setHoveredForCheck(true)
        capture("tool-groups-hover")
        disclosure.setHoveredForCheck(false)
        checkHoverEndsWhenContentScrollsAway()
        precondition(window.makeFirstResponder(disclosure) && window.firstResponder === disclosure)
        capture("tool-groups-focus")
        controller.setFindQuery("synthetic error")
        precondition(controller.revealFindResult("command") == command.id)
        precondition(controller.indexByID[command.id] != nil && !controller.expandedToolGroups.contains(groupID))
        capture("tool-groups-search")
        controller.setFindQuery("")
        precondition(controller.indexByID[command.id] == nil, "Clearing search restores the manual collapse")
        click("tools:edit:0", matching: "编辑 1 个文件")
        click(diff.id, matching: "修改文件")
        let edit = controller.visibleCells[diff.id]!
        precondition(nativeCheckViews(edit).contains { ($0 as? TranscriptTextView)?.string == "-before\n+after" },
                     "The original tool output remains available while change review is suspended")
        window.contentView = nil
        FileHandle.standardError.write(Data("PASS native tool groups: singleton, live completion, click disclosure and search restore\n".utf8))
    }
}
#endif
