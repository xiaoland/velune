#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func checkSessionOrder() {
    let device = DeviceStore.preview()
    let titles = ["整理本周发布计划", "还原邮件搜索条件", "发布前检查清单", "修复同步进度提示", "整理会话分组"]
    let rows: [ListedConversation] = ["a", "b", "c", "d", "e"].enumerated().map { index, id in
        let group: ConversationGroupKey = index < 3 ? .pinned : .all
        var row = listCheckRow(id, group: group)
        row.conversation.title = .native(titles[index])
        row.conversation.updatedAtUnixMs = Int64(5 - index)
        row.conversation.createdAtUnixMs = Int64(5 - index)
        if index < 3 {
            row.positions = ConversationPositions(pinned: UInt32(2 - index), project: nil, runtime: nil)
        }
        return row
    }
    seedList(device, rows, groups: [.pinned, .all], grouping: .none)
    let model = ConversationWindowModel(application: device, kind: .workspace)
    let list = SessionListViewController(window: model)
    defer { model.noteWindowClosed() }
    let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 318, height: 454),
                        styleMask: [.nonactivatingPanel], backing: .buffered, defer: false)
    panel.isReleasedWhenClosed = false
    panel.contentView = list.view
    defer { panel.close() }
    func capture(_ name: String) {
        guard let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] else { return }
        list.view.layoutSubtreeIfNeeded()
        Wave4SettingsCheck.capture(panel, to: URL(fileURLWithPath: output, isDirectory: true), as: name)
    }
    let automatic = rows.map { row in
        var copy = row
        copy.positions = nil
        return copy
    }
    seedList(device, automatic, groups: [.pinned, .all], grouping: .none)
    model.aggregated.rebuildSections()
    list.refresh()
    NativeCheck.require(list.snapshot.items.compactMap { $0.id.selection?.conversation } == ["a", "b", "c", "d", "e"],
                        "未拖动前不应该改变时间顺序")
    capture("order-automatic")
    seedList(device, rows, groups: [.pinned, .all], grouping: .none)
    model.aggregated.rebuildSections()
    list.refresh()
    capture("order-pinned")
    let ids = list.snapshot.items.compactMap { $0.id.selection }
    NativeCheck.require(ids.map(\.conversation) == ["c", "b", "a", "d", "e"],
                        "置顶按保存顺序显示，最近会话仍按时间排列")
    let middle = NativeCheck.unwrap(list.conversationOrder(for: ids[1]), "置顶会话不能拖动")
    let first = NativeCheck.unwrap(list.snapshot.rowIndex[.row(ids[0])], "置顶首行不存在")
    let last = NativeCheck.unwrap(list.snapshot.rowIndex[.row(ids[2])], "置顶末行不存在")
    let above = NativeCheck.unwrap(middle.drop(at: first, operation: .on), "不能拖到第一行")
    let below = NativeCheck.unwrap(middle.drop(at: last, operation: .on), "不能拖到最后一行")
    NativeCheck.require(above.gap == first && above.destination == middle.neighbour(-1))
    NativeCheck.require(below.gap == last + 1 && below.destination == middle.neighbour(1))
    NativeCheck.require(middle.drop(at: below.gap, operation: .above)?.destination == below.destination,
                        "放下时的插入线与拖动预览不一致")
    NativeCheck.require(middle.drop(at: first + 1, operation: .on) == nil, "拖回原位不应保存")
    NativeCheck.require(list.conversationOrder(for: ids[3]) == nil, "最近会话不应提供拖动排序")
    let menu = NativeCheck.unwrap(list.contextMenu(row: first), "置顶会话缺少右键菜单")
    let sort = NativeCheck.unwrap(menu.items.first { $0.title == L10n.text("调整顺序") }?.submenu, "右键菜单缺少排序入口")
    NativeCheck.require(sort.items.contains { $0.title == L10n.text("恢复自动排序") })
    NativeCheck.require(sort.items.first { $0.title == L10n.text("上移") }?.isEnabled == false)
    NativeCheck.require(sort.items.first { $0.title == L10n.text("下移") }?.isEnabled == true)
    seedList(device, Array(rows[1...]), groups: [.pinned, .all], grouping: .none)
    model.aggregated.rebuildSections()
    list.refresh()
    NativeCheck.require(!list.commitOrder(middle, to: below.destination), "列表变化后不能错移另一行")
}

@MainActor func checkToolbarCustomization() {
    let suite = "app.velune.check.toolbar.\(UUID().uuidString)"
    let defaults = NativeCheck.unwrap(UserDefaults(suiteName: suite), "无法创建隔离设置")
    defer { defaults.removePersistentDomain(forName: suite) }
    let model = ToolbarSettings(defaults: defaults)
    NativeCheck.require(model.isDefault && !model.isShown(.split), "初次启动应隐藏拆分")
    let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 360, height: 320),
                        styleMask: [.nonactivatingPanel], backing: .buffered, defer: false)
    panel.isReleasedWhenClosed = false
    defer { panel.close() }
    let scroll = NSScrollView(frame: panel.contentView!.bounds)
    panel.contentView = scroll
    let table = ToolbarButtonTable(model: model)
    table.frame = scroll.contentView.bounds
    scroll.documentView = table
    table.reloadData()
    scroll.layoutSubtreeIfNeeded()
    let index = NativeCheck.unwrap(model.order.firstIndex(of: .split), "工具栏设置中找不到拆分")
    let row = NativeCheck.unwrap(table.view(atColumn: 0, row: index, makeIfNecessary: true) as? SettingsOrderCell, "拆分所在行没有生成")
    row.layoutSubtreeIfNeeded()
    let handle = row.handle.convert(row.handle.bounds, to: table)
    let frame = table.rect(ofRow: index)
    NativeCheck.require(abs(handle.midY - frame.midY) <= 1 && handle.width > 0, "拖动柄应对齐行中心")
    let region = IndexSet(integer: index)
    NativeCheck.require(table.canDragRows(with: region, at: NSPoint(x: handle.midX, y: handle.midY)))
    NativeCheck.require(!table.canDragRows(with: region, at: NSPoint(x: frame.midX, y: frame.midY)),
                        "点击开关或标题不应触发排序")
    func toggle(in view: NSView) -> NSButton? {
        (view as? NSButton) ?? view.subviews.lazy.compactMap { toggle(in: $0) }.first
    }
    let split = NativeCheck.unwrap(toggle(in: row), "行中缺少拆分开关")
    split.performClick(nil)
    NativeCheck.require(ToolbarSettings(defaults: defaults).isShown(.split), "重开后应保留用户开启的拆分")
    table.selectRowIndexes(region, byExtendingSelection: false)
    table.keyDown(with: listCheckKey(panel, code: 126, text: String(UnicodeScalar(NSUpArrowFunctionKey)!), flags: .option))
    NativeCheck.require(table.selectedRow == index - 1 && ToolbarSettings(defaults: defaults).order[index - 1] == .split,
                        "键盘移动后选择和已保存的顺序应跟随该按钮")
    model.reset()
    let reset = ToolbarSettings(defaults: defaults)
    NativeCheck.require(reset.isDefault && !reset.isShown(.split), "恢复默认后应再次隐藏拆分")
}
#endif
