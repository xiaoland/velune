#if VELUNE_DEV_CHECKS
import AppKit

/// 停靠面板跟随的会话必须来自窗口里最后聚焦的分组，并且标题栏标识与面板内容取自同一次快照。
@MainActor func dockFocusChecks() -> Never {
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    func fail(_ message: String) -> Never { note("FAIL dock focus: \(message)"); exit(1) }
    func require(_ value: @autoclosure () -> Bool, _ message: String) { if !value() { fail(message) } }
    _ = NSApplication.shared
    if NSApp.activationPolicy() != .prohibited { _ = NSApp.setActivationPolicy(.prohibited) }
    MacNativePersistenceGate.close()
    let device = DeviceStore.preview()
    let model = ConversationWindowModel(application: device, kind: .workspace)
    model.start(.open(WindowSeed()))
    func run(_ seconds: TimeInterval = 0.06) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
        require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive, "离屏检查必须持续禁止激活")
    }
    model.tools.move(.outline, to: .docked(.right))
    model.tools.move(.agents, to: .docked(.right))
    model.tools.move(.backgroundTasks, to: .docked(.right))
    model.tools.move(.sessionInfo, to: .docked(.right))
    let dock = DockAreaViewController(window: model, side: .right)
    dock.view.frame = NSRect(x: 0, y: 0, width: 340, height: 720)
    for _ in 0..<6 { dock.view.layoutSubtreeIfNeeded(); run() }
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }

    struct Snapshot { var followed: [UUID] = []; var subjects: [UUID?] = []; var empty = 0; var shown = 0 }
    func snapshot() -> Snapshot {
        run()
        var result = Snapshot()
        for view in descendants(dock.view) {
            if let id = view.identifier?.rawValue, id.hasPrefix("tool-following:"), let uuid = UUID(uuidString: String(id.dropFirst(15))) {
                result.followed.append(uuid)
            }
            if let header = view as? ToolHeaderView, [.outline, .agents, .backgroundTasks, .sessionInfo].contains(header.kind) {
                result.subjects.append(header.subjectTabID)
                if header.subjectText != nil { result.shown += 1 }
            }
            if view.identifier?.rawValue == "tool-empty-target", !view.isHidden { result.empty += 1 }
        }
        return result
    }
    /// 四个面板（含会话信息）的内容和标题栏标识都必须指向 `expected`；expected 为 nil 时必须全部显示空状态而不沿用旧会话。
    func expectFollowing(_ expected: UUID?, _ step: String) {
        let seen = snapshot()
        if let expected {
            require(model.focusedEditor.id == expected, "\(step)：测试前提错误，聚焦的不是预期标签")
            require(seen.followed.count == 4 && seen.followed.allSatisfy { $0 == expected },
                    "\(step)：面板内容没有跟随聚焦分组的会话 \(seen.followed) 期望 \(expected)")
            require(seen.subjects.count == 4 && seen.subjects.allSatisfy { $0 == expected },
                    "\(step)：标题栏标识与面板内容不属于同一会话 \(seen.subjects) 期望 \(expected)")
            require(seen.empty == 0, "\(step)：有会话时不得显示空状态")
        } else {
            require(seen.followed.isEmpty, "\(step)：没有会话可跟随时面板仍沿用旧会话 \(seen.followed)")
            require(seen.empty == 4 && seen.shown == 0, "\(step)：没有会话时应显示明确的空状态且隐藏会话标识")
        }
        note("PASS dock focus: \(step)")
    }

    let groupA = model.focusedPaneID
    let tabA = model.focused.id
    expectFollowing(tabA, "单个分组")
    model.split(.horizontal)
    let groupB = model.focusedPaneID
    let tabB = model.focused.id
    require(groupA != groupB && tabA != tabB, "拆分应创建带独立会话的新分组")
    expectFollowing(tabB, "拆分后聚焦新分组")
    model.focus(groupA)
    expectFollowing(tabA, "切回左侧分组，面板须读左侧会话而非右侧会话")
    model.focusConversation(model.allTabs.compactMap { $0 as? ConversationTab }.first { $0.id == tabB }!)
    expectFollowing(tabB, "点击右侧会话内容后面板跟随右侧")
    model.focus(groupA)
    model.openInNewTab()
    let tabA2 = model.focused.id
    require(tabA2 != tabA && model.focusedPaneID == groupA, "新标签应在聚焦的分组里打开")
    expectFollowing(tabA2, "在左侧分组打开新标签")
    model.selectTab(tabA)
    expectFollowing(tabA, "在左侧分组切回原标签，右侧分组的选择不受影响")
    model.focus(groupB)
    require(model.focused.id == tabB, "左侧分组的标签切换不得改写右侧分组的选择")
    expectFollowing(tabB, "回到右侧分组仍是它自己的会话")

    model.insertTab(ArtifactTab(document: .mermaid(source: "flowchart LR; A-->B", conversationID: nil, sourceID: "dock-focus")), in: groupB)
    require(!(model.focusedEditor is ConversationTab), "测试前提：右侧分组应聚焦文档标签")
    expectFollowing(nil, "聚焦分组没有会话（文档标签）")
    model.focus(groupA)
    expectFollowing(tabA, "离开无会话分组后恢复跟随")
    model.focus(groupB)
    model.selectTab(tabB)
    expectFollowing(tabB, "选回会话标签")

    for kind in [ToolWindowKind.outline, .agents, .backgroundTasks] {
        let popover = ToolContentFactory.make(kind, window: model, presentation: .popover)
        popover.view.frame = NSRect(origin: .zero, size: popover.preferredContentSize)
        func checkSubject() {
            popover.view.layoutSubtreeIfNeeded(); run()
            let label = descendants(popover.view).first { $0.identifier?.rawValue == "tool-popover-subject" } as? NSTextField
            if kind == .outline {
                require(label == nil, "大纲弹窗只显示列表")
                require(popover.view.identifier?.rawValue == model.toolTarget.map { "tool-following:\($0.tab.id.uuidString)" },
                        "大纲弹窗没有跟随当前会话")
            } else {
                let named = label.flatMap { $0.isHidden || $0.frame.height < 10 ? nil : $0.stringValue }
                require(named == model.toolTarget?.subject && named?.isEmpty == false, "\(kind) 弹窗没有标明所属会话")
            }
        }
        checkSubject()
        model.focus(groupA)
        model.focused.store.selectConversation(id: "sample-0")
        checkSubject()
        require(model.toolTarget?.tab.id == tabA, "\(kind) 弹窗没有随聚焦分组更新")
        if let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"],
           let bitmap = popover.view.bitmapImageRepForCachingDisplay(in: popover.view.bounds) {
            popover.view.cacheDisplay(in: popover.view.bounds, to: bitmap)
            try? bitmap.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: output).appendingPathComponent("popover-\(kind.rawValue).png"))
        }
        model.focus(groupB)
    }
    note("PASS dock focus: 弹窗跟随所属会话")

    model.closePane(groupB)
    expectFollowing(model.focused.id, "关闭聚焦分组后跟随剩余分组")
    require(model.focused.id == tabA || model.focused.id == tabA2, "关闭右侧分组后应回到左侧会话")
    note("PASS dock focus")
    exit(0)
}
#endif
