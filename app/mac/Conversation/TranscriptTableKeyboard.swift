import AppKit
import QuartzCore
import VeluneBindings
import VeluneTranscriptRendering

extension TranscriptTableController {
    func focusFromKeyboard() {
        guard let document, let window = document.window else { return }
        finishTransition()
        selectVisibleRow(fromBottom: following)
        document.takesKeyboard = true
        window.makeFirstResponder(document)
        updateSelectionOutline()
    }

    private func canSelectRow(_ index: Int) -> Bool {
        switch entries[index] {
        case .olderHistory(let status): status.enabled && !status.automatic
        case .message, .work, .toolGroup: true
        default: false
        }
    }

    private func isDisclosure(_ entry: Entry) -> Bool {
        switch entry {
        case .work(_, _, true, _), .toolGroup: true
        default: false
        }
    }

    private func selectVisibleRow(fromBottom: Bool) {
        guard let visible = scroll?.contentView.bounds else { return }
        if let index = selectedIndex, canSelectRow(index), visible.intersects(rowRect(index)) { return }
        let candidates = rows(in: visible).filter { canSelectRow($0) && visible.intersects(rowRect($0)) }
        let full = candidates.filter { offsets[$0] >= visible.minY && offsets[$0 + 1] <= visible.maxY }
        let choices = full.isEmpty ? candidates : full
        selectedID = (fromBottom ? choices.last : choices.first).map { entries[$0].id }
    }

    var selectedIndex: Int? { selectedID.flatMap { indexByID[$0] } }

    func handleKey(_ event: NSEvent) -> Bool {
        let modifiers = event.modifierFlags.intersection([.command, .shift, .option, .control])
        let key = event.charactersIgnoringModifiers?.lowercased()
        finishTransition()
        let choices = entries.indices.filter { canSelectRow($0) }
        guard !choices.isEmpty else { return false }
        let position = selectedIndex.flatMap { choices.firstIndex(of: $0) }
        let users = choices.filter { if case .message(let row) = entries[$0] { row.message.role == .user } else { false } }
        switch (event.keyCode, modifiers) {
        case (126, []): select(position.map { choices[max($0 - 1, 0)] } ?? choices.last)
        case (125, []): select(position.map { choices[min($0 + 1, choices.count - 1)] } ?? choices.last)
        case (126, .option): select(users.last { $0 < (selectedIndex ?? entries.count) })
        case (125, .option): select(users.first { $0 > (selectedIndex ?? -1) })
        case (126, .command), (115, []): select(choices.first)
        case (125, .command), (119, []): select(choices.last)
        case (36, []), (76, []), (49, []):
            if let index = selectedIndex, case .olderHistory = entries[index] {
                loadOlderHistory()
                return true
            }
            guard let index = selectedIndex, isDisclosure(entries[index]) else {
                guard event.keyCode == 49 else { return false }
                page(down: true)
                return true
            }
            toggle(entryID: entries[index].id, key: "")
            revealSelection()
        case (49, .shift): page(down: false)
        case (116, []): page(down: false)
        case (121, []): page(down: true)
        case (_, [.command, .option]) where key == "c": copySelected(codeOnly: true)
        case (_, []) where key == "e":
            guard let index = selectedIndex, case .message(let row) = entries[index], let edit = input?.editMessage(row.message.id) else { NSSound.beep(); return true }
            edit()
        default: return false
        }
        return true
    }

    func select(_ index: Int?) {
        guard let index else { NSSound.beep(); return }
        selectedID = entries[index].id
        revealSelection()
    }

    func revealSelection() {
        guard let index = selectedIndex, let scroll else { return updateSelectionOutline() }
        previousMessagePending = false
        dockMotionAnchor = nil
        commitExactHeights(in: [index], keeping: captureAnchor())
        let visible = scroll.contentView.bounds
        let row = rowRect(index)
        if row.minY < visible.minY || row.height > visible.height { setOrigin(row.minY - 8) }
        else if row.maxY > visible.maxY { setOrigin(row.maxY - visible.height + 8) }
        setFollowing(isAtBottom)
        materializeVisibleRows()
        loadOlderNearTop()
    }

    func page(down: Bool) {
        guard let scroll else { return }
        let viewport = scroll.contentView.bounds
        scrollReading(to: viewport.minY + (down ? 1 : -1) * pageDistance(in: viewport))
        selectVisibleRow(fromBottom: down)
        updateSelectionOutline()
    }

    private func pageDistance(in viewport: NSRect) -> CGFloat { max(viewport.height - 40, 40) }

    func scrollPreview(withKeyCode keyCode: UInt16) -> Bool {
        guard let scroll else { return false }
        let viewport = scroll.contentView.bounds
        let line = TranscriptRowLayout.rowInset
        let destination: CGFloat
        switch keyCode {
        case 115: destination = 0
        case 116: destination = viewport.minY - pageDistance(in: viewport)
        case 119: destination = offsets.last ?? 0
        case 121: destination = viewport.minY + pageDistance(in: viewport)
        case 125: destination = viewport.minY + line
        case 126: destination = viewport.minY - line
        default: return false
        }
        finishTransition()
        scrollReading(to: destination)
        return true
    }

    private func scrollReading(to y: CGFloat) {
        previousMessagePending = false
        dockMotionAnchor = nil
        setOrigin(y)
        setFollowing(isAtBottom)
        materializeVisibleRows()
        loadOlderNearTop()
    }

    func updateSelectionOutline() {
        guard let document, let index = selectedIndex, document.window?.firstResponder === document,
              let bounds = currentLayout(index)?.focusBounds else { selectionOutline.isHidden = true; return }
        let origin = rowRect(index).origin
        selectionOutline.frame = bounds.offsetBy(dx: origin.x, dy: origin.y).insetBy(dx: -8, dy: -4)
        selectionOutline.isHidden = false
        if document.subviews.last !== selectionOutline { document.addSubview(selectionOutline, positioned: .above, relativeTo: nil) }
    }

    func copySelected(codeOnly: Bool) {
        guard let index = selectedIndex, case .message(let row) = entries[index] else { NSSound.beep(); return }
        var text = row.message.copiedText
        if codeOnly {
            let pattern = try? NSRegularExpression(pattern: "```[^\\n]*\\n([\\s\\S]*?)```")
            let whole = NSRange(location: 0, length: (text as NSString).length)
            guard let match = pattern?.matches(in: text, range: whole).last else { NSSound.beep(); return }
            text = (text as NSString).substring(with: match.range(at: 1))
        }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }
}
