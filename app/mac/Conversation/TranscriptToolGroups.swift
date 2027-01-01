import AppKit
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

extension TranscriptTableController {
    func showsToolGroup(_ id: String) -> Bool {
        expandedToolGroups.contains(id) || findToolGroups.contains(id)
    }

    // 「查看变更」已挂起，见 DESIGN.md「工作状态」。保留工具原始记录。
    private static let toolChangeReviewEnabled = false

    func reviewableEdits(for entry: Entry) -> [TranscriptToolEdit] {
        guard Self.toolChangeReviewEnabled else { return [] }
        switch entry {
        case .work(let turn, _, _, _):
            return turn.workSteps.flatMap { step -> [TranscriptToolEdit] in
                if case .toolGroup(let group) = step { return group.edits }
                return []
            }
        case .toolGroup(let group, _): return group.edits
        default: return []
        }
    }

    func showToolChanges(for entry: Entry) {
        let changes = reviewableEdits(for: entry)
        guard !changes.isEmpty, let cell = visibleCells[entry.id] else { return }
        let menu = NSMenu()
        for change in changes {
            let title = change.paths.isEmpty ? L10n.text("文件修改") : change.paths.joined(separator: L10n.text("、"))
            let item = NSMenuItem(title: title, action: #selector(revealToolChange(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = change.call.id
            menu.addItem(item)
        }
        menu.popUp(positioning: nil, at: NSPoint(x: cell.bounds.maxX - 100, y: cell.bounds.maxY), in: cell)
    }

    @objc private func revealToolChange(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String else { return }
        for item in input?.items ?? [] {
            guard case .work(let turn, let rows) = item else { continue }
            for step in turn.workSteps {
                guard case .toolGroup(let group) = step,
                      let call = group.calls.first(where: { $0.id == id }),
                      let row = rows.first(where: { $0.message.id == call.messageId })?.slice(call),
                      let block = row.message.blocks.first,
                      let key = RenderedMessage.disclosureKey(block, at: 0) else { continue }
                workIntent[turn.id] = true
                expandedToolGroups.insert(group.id)
                expandedBlocks[row.id, default: []].insert(key)
                rebuildEntries()
                scrollTo(row.id)
                return
            }
        }
    }
}
