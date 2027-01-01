#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    static func checkRouteReorder(_ table: RouteMemberTable, window: NSWindow, output: URL) {
        let original = table.members
        let reversed = Array(original.reversed())
        let weights = table.weights
        guard let root = window.contentView, original.count == 2 else { fail("重排检查需要两个模型") }

        func grip(_ key: String) -> NSImageView {
            guard let handle = nativeCheckControl(table, "model-route-handle-" + key, as: NSImageView.self) else {
                fail("每个可排序的模型都需要手柄")
            }
            return handle
        }
        func center(_ view: NSView) -> NSPoint {
            view.convert(NSPoint(x: view.bounds.midX, y: view.bounds.midY), to: table)
        }
        func mouse(_ type: NSEvent.EventType, at point: NSPoint) -> NSEvent {
            NSEvent.mouseEvent(with: type, location: table.convert(point, to: nil), modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                eventNumber: 1, clickCount: 1, pressure: type == .leftMouseUp ? 0 : 1)!
        }
        func menu(at point: NSPoint) -> NSMenu {
            guard let menu = table.menu(for: mouse(.rightMouseDown, at: point)) else { fail("右键点按手柄应能查看移动操作") }
            return menu
        }
        func arrow(up: Bool, move: Bool) {
            let symbol = String(UnicodeScalar(up ? NSUpArrowFunctionKey : NSDownArrowFunctionKey)!)
            let key = listCheckKey(window, code: up ? 126 : 125, text: symbol, flags: move ? [.option, .function] : .function)
            window.firstResponder?.keyDown(with: key)
            settle(window)
        }
        for (row, key) in original.enumerated() {
            let handle = grip(key)
            let indices = IndexSet(integer: row)
            guard let weight = nativeCheckControl(table, "model-route-weight-\(row)", as: ToolField.self),
                  let modelName = (table.view(atColumn: 0, row: row, makeIfNecessary: false) as? NSTableCellView)?.textField else {
                fail("重排检查需要模型名和权重")
            }
            let target = handle.convert(handle.bounds, to: table)
            let rowRect = table.rect(ofRow: row)
            require(handle.image != nil && handle.visibleRect.width >= 20 && handle.visibleRect.height >= 20 &&
                    target.maxX < center(weight).x && abs(target.midY - rowRect.midY) <= 1,
                    "排序手柄应位于行首并垂直居中，拖动区域应大于图形")
            require(table.canDragRows(with: indices, at: center(handle)) &&
                    !table.canDragRows(with: indices, at: center(weight)) &&
                    !table.canDragRows(with: indices, at: center(modelName)),
                    "只有手柄才能启动排序，编辑权重和选择模型时不能拖动整行")
        }

        let point = center(grip(original[1]))
        guard let field = nativeCheckControl(table, "model-route-weight-0", as: ToolField.self),
              window.makeFirstResponder(field), let hit = root.hitTest(table.convert(point, to: root.superview)) else {
            fail("无法从权重编辑转到另一行的手柄")
        }
        NSApp.postEvent(mouse(.leftMouseUp, at: point), atStart: true)
        hit.mouseDown(with: mouse(.leftMouseDown, at: point))
        settle(window)
        require(window.firstResponder === table && table.selectedRow == 1 && table.members == original,
                "单击手柄应从权重编辑进入对应行，保持原有顺序。命中 \(type(of: hit))，选择 \(table.selectedRow)，列表焦点 \(window.firstResponder === table)")
        let firstMenu = menu(at: center(grip(original[0])))
        require(firstMenu.items.map(\.title) == ["上移", "下移"] &&
                firstMenu.items.map(\.isEnabled) == [false, true], "第一行手柄只应允许下移")
        let lastMenu = menu(at: center(grip(original[1])))
        require(lastMenu.items.map(\.isEnabled) == [true, false] &&
                lastMenu.items.map(\.keyEquivalent) == [NSUpArrowFunctionKey, NSDownArrowFunctionKey].map { String(UnicodeScalar($0)!) } &&
                lastMenu.items.allSatisfy { $0.keyEquivalentModifierMask.contains(.option) },
                "末行只应允许上移，菜单须标出两种键盘操作")
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        lastMenu.performActionForItem(at: 0)
        settle(window)
        require(table.members == reversed && table.selectedRow == 0 && window.firstResponder === table &&
                table.weights == weights && !table.reorderHint.isHidden &&
                nativeCheckText(in: root).contains(where: { $0.contains("取自「长上下文推理模型」") }),
                "菜单必须移动右键点到的模型，保留权重和焦点，并更新首个模型的提示")
        SettingsRedesignCheck.capture(window, to: output, as: "settings-route-reordered")

        arrow(up: false, move: false)
        require(table.members == reversed && table.selectedRow == 1, "方向键应只移动选择")
        arrow(up: true, move: true)
        arrow(up: true, move: true)
        require(table.members == original && table.selectedRow == 0, "⌥↑ 应保持选中移动的模型并停在首行")
        arrow(up: false, move: true)
        arrow(up: false, move: true)
        require(table.members == reversed && table.selectedRow == 1, "⌥↓ 应保持选中移动的模型并停在末行")

        let handle = grip(original[0])
        let actions = handle.accessibilityCustomActions() ?? []
        require(handle.accessibilityRole() == .handle && actions.map(\.name) == ["上移"] &&
                actions.first?.handler?() == true, "辅助功能应报告手柄和当前可用的移动操作")
        settle(window)
        require(table.members == original && table.weights == weights, "辅助功能应移动对应模型并保留权重")

        let drag = RouteCheckDrag(table)
        defer { drag.draggingPasteboard.releaseGlobally() }
        func dragSource(_ index: Int) {
            guard let item = table.tableView(table, pasteboardWriterForRow: index) else { fail("模型缺少拖动数据") }
            drag.draggingPasteboard.clearContents()
            require(drag.draggingPasteboard.writeObjects([item]), "无法写入隔离的拖放数据")
        }
        dragSource(0)
        require(table.tableView(table, validateDrop: drag, proposedRow: 1, proposedDropOperation: .above).isEmpty,
                "拖回原位置不应表示顺序会改变")
        require(table.tableView(table, validateDrop: drag, proposedRow: 1, proposedDropOperation: .on) == .move &&
                table.members == original, "拖到下一行中间应能下移，松手前不能修改顺序")
        require(table.tableView(table, acceptDrop: drag, row: 2, dropOperation: .above), "拖至末尾应能改变顺序")
        settle(window)
        require(table.members == reversed && table.selectedRow == 1 && table.weights == weights,
                "拖动后应保留选择和权重")
        dragSource(1)
        require(table.tableView(table, acceptDrop: drag, row: 0, dropOperation: .on) && table.members == original,
                "拖到第一行中间应能上移")
        settle(window)
        drag.draggingSource = nil
        require(!table.tableView(table, acceptDrop: drag, row: 2, dropOperation: .above) && table.members == original,
                "其他表格的拖动不能修改当前路由")
        guard let name = nativeCheckControl(root, "model-route-name", as: ToolField.self) else { fail("找不到路由名称") }
        require(window.makeFirstResponder(name) && table.reorderHint.isHidden, "回到名称编辑时应收起排序提示")
        print("PASS 路由排序：手柄拖放、右键菜单、键盘和辅助功能均保留模型及权重")
    }

    static func checkLongRoute(store: DeviceStore, keys: [String], window: NSWindow, output: URL) {
        let route = ModelRoute(recordKey: "long-route", name: "跨服务分配", members: keys, strategy: .weight,
                               weights: [keys[0]: 5], sticky: false)
        store.saveModelRoute(route)
        defer { store.deleteModelRoute(route.recordKey) }
        let editor = ModelRouteEditorController(store: store, route: route, dismiss: {})
        let size = window.contentView!.bounds.size
        window.contentViewController = editor
        window.setContentSize(size)
        settle(window)
        guard let table = nativeCheckControl(editor.view, "model-route-members", as: RouteMemberTable.self),
              let remove = nativeCheckControl(editor.view, "model-route-remove", as: NSButton.self),
              window.makeFirstResponder(table) else { fail("多模型路由未能聚焦列表") }
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        for _ in keys.dropFirst() {
            let down = listCheckKey(window, code: 125, text: String(UnicodeScalar(NSDownArrowFunctionKey)!), flags: [.function, .option])
            window.firstResponder?.keyDown(with: down)
            settle(window)
        }
        SettingsRedesignCheck.capture(window, to: output, as: "settings-route-scrolled")
        let last = keys.count - 1
        checkRouteColumns(in: editor.view, table: table, rows: [last - 1, last])
        let firstVisible = table.rows(in: table.visibleRect).location
        require(firstVisible != NSNotFound && table.rect(ofRow: firstVisible).minY >= table.visibleRect.minY - 1,
                "按键移到末行时，不应在标准窗口上沿只剩半行模型名。可见区域 \(table.visibleRect)")
        require(table.selectedRow == last && table.members == Array(keys.dropFirst()) + [keys[0]] &&
                table.weights?[keys[0]] == 5 && window.firstResponder === table, "连续下移应将同一个模型移到末尾")
        require(table.visibleRect.intersection(table.rect(ofRow: last)).height >= table.rowHeight - 1 &&
                remove.visibleRect.height >= remove.bounds.height - 1 && !remove.visibleRect.isEmpty,
                "长列表移到末尾时，选中行和列表操作应留在视野内。可见 \(table.visibleRect) 末行 \(table.rect(ofRow: last)) 移除 \(remove.visibleRect)")
        window.firstResponder?.keyDown(with: listCheckKey(window, code: 51, text: "\u{7f}", flags: []))
        settle(window)
        require(table.members == Array(keys.dropFirst()) && table.selectedRow == last - 1,
                "删除最后选中的模型应将选择移到相邻模型")
    }
}

/// Exercise the table's drag source and destination without opening a system drag session on the desktop.
@MainActor private final class RouteCheckDrag: NSObject, NSDraggingInfo {
    var draggingSource: Any?
    let draggingPasteboard = NSPasteboard(name: .init("local.velune.route-check.\(UUID())"))
    init(_ table: RouteMemberTable) { draggingSource = table }

    var draggingDestinationWindow: NSWindow? { (draggingSource as? NSView)?.window }
    var draggingSourceOperationMask: NSDragOperation { .move }
    var draggingLocation: NSPoint { .zero }
    var draggedImageLocation: NSPoint { .zero }
    nonisolated var draggedImage: NSImage? { nil }
    var draggingSequenceNumber: Int { 1 }
    var draggingFormation: NSDraggingFormation = .default
    var animatesToDestination = false
    var numberOfValidItemsForDrop = 1
    var springLoadingHighlight: NSSpringLoadingHighlight { .none }
    func resetSpringLoading() {}
    func slideDraggedImage(to screenPoint: NSPoint) {}
    func enumerateDraggingItems(options: NSDraggingItemEnumerationOptions, for view: NSView?, classes: [AnyClass],
                                searchOptions: [NSPasteboard.ReadingOptionKey: Any],
                                using block: @escaping (NSDraggingItem, Int, UnsafeMutablePointer<ObjCBool>) -> Void) {}
}
#endif
