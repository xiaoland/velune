import AppKit
import QuartzCore
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

extension TranscriptTableController {

    func changeOutline(anchorID requested: String?) {
        let next = buildEntries()
        let collapsing = outlineCollapsed
        let master = collapsing ? entries : next
        let smaller = collapsing ? next : entries
        var changing = Array(repeating: true, count: master.count)
        var cursor = 0
        for index in master.indices where cursor < smaller.count && master[index].id == smaller[cursor].id {
            changing[index] = false
            cursor += 1
        }
        guard let scroll, cursor == smaller.count,
              let anchorID = outlineAnchor(requested, kept: smaller.map(\.id)),
              let anchorIndex = indexByID[anchorID] else { rebuildEntries(); return }
        let clip = scroll.contentView.bounds
        let startOffset = clip.minY - offsets[anchorIndex]
        let endOffset = collapsing ? min(startOffset, 0) : startOffset
        let wasFollowing = following
        following = false
        measureToken?.cancel()

        if NSWorkspace.shared.accessibilityDisplayShouldReduceMotion || scroll.window?.isVisible != true {
            rebuildEntries(anchor: (anchorID, endOffset))
            following = wasFollowing
            setFollowing(isAtBottom)
            return
        }
        let previousHeights = Dictionary(entries.indices.map { (entries[$0].id, heights[$0]) }, uniquingKeysWith: { first, _ in first })
        entries = master
        indexByID = Dictionary(master.indices.map { (master[$0].id, $0) }, uniquingKeysWith: { first, _ in first })
        var full = master.indices.map { previousHeights[master[$0].id] ?? fallbackHeight($0) }
        if let index = indexByID[anchorID] {
            let viewport = clip.height
            var above: CGFloat = 0
            for row in stride(from: index - 1, through: 0, by: -1) where !(collapsing && changing[row]) {
                if above > viewport * 0.5 - endOffset { break }
                full[row] = exactLayout(row).height; above += full[row]
            }
            var below: CGFloat = 0
            for row in index ..< master.count where !(collapsing && changing[row]) {
                if below > viewport * 1.5 + endOffset { break }
                full[row] = exactLayout(row).height; below += full[row]
            }
        }
        heights = master.indices.map { collapsing || !changing[$0] ? full[$0] : 0 }
        recomputeOffsets(from: 0)
        var value = OutlineTransition(target: next, changing: changing, full: full, collapsing: collapsing, anchorID: anchorID,
                                      startOffset: startOffset, endOffset: endOffset, wasFollowing: wasFollowing, start: CACurrentMediaTime())
        let link = scroll.displayLink(target: self, selector: #selector(stepTransition(_:)))
        link.add(to: .main, forMode: .common)
        value.link = link
        transition = value
        applyTransition(progress: 0)
    }

    func outlineAnchor(_ requested: String?, kept: [String]) -> String? {
        if let requested, indexByID[requested] != nil, kept.contains(requested) { return requested }
        guard let scroll else { return nil }
        let top = scroll.contentView.bounds.minY + 1
        let candidates = kept.compactMap { id in indexByID[id].map { (id, $0) } }.filter { _, index in
            if case .message(let row) = entries[index] { return row.message.role == .user }
            return false
        }
        return (candidates.last { offsets[$0.1] <= top } ?? candidates.first)?.0
    }

    @objc func stepTransition(_ link: CADisplayLink) {
        guard let transition else { return }
        let progress = CGFloat(min(1, (CACurrentMediaTime() - transition.start) / Self.transitionDuration))
        if progress >= 1 { finishTransition() } else { applyTransition(progress: progress) }
    }

    func applyTransition(progress: CGFloat) {
        guard var value = transition else { return }
        let eased = progress < 0.5 ? 4 * progress * progress * progress : 1 - pow(-2 * progress + 2, 3) / 2
        value.eased = eased
        transition = value
        var first: Int?
        for index in entries.indices where value.changing[index] {
            heights[index] = value.full[index] * (value.collapsing ? 1 - eased : eased)
            first = min(first ?? index, index)
        }
        if let first { recomputeOffsets(from: first) }
        if let index = indexByID[value.anchorID] {
            setOrigin(offsets[index] + value.startOffset + (value.endOffset - value.startOffset) * eased)
        }
        materializeTransitionRows(value)
    }

    func materializeTransitionRows(_ value: OutlineTransition) {
        guard let scroll, let document else { return }
        let fade = value.collapsing ? 1 - value.eased : value.eased
        let range = rows(in: scroll.contentView.bounds.insetBy(dx: 0, dy: -scroll.contentView.bounds.height * 0.5))
        let wanted = Set(range.map { entries[$0].id })
        for (id, cell) in visibleCells where !wanted.contains(id) { recycle(cell); visibleCells[id] = nil }
        for index in range {
            let id = entries[index].id
            let cell: TranscriptCellView
            if let existing = visibleCells[id] { cell = existing }
            else {
                cell = reusableCells.popLast() ?? TranscriptCellView()
                if cell.superview !== document { document.addSubview(cell) }
                cell.isHidden = false
                visibleCells[id] = cell
            }
            configure(cell, row: index)
            cell.clipsToBounds = true
            cell.alphaValue = value.changing[index] ? fade : 1
            let frame = rowRect(index)
            if cell.frame != frame { cell.frame = frame }
        }
        synchronizeMaterializedRowOrder()
    }

    func finishTransition() {
        guard let value = transition else { return }
        transition = nil
        value.link?.invalidate()
        for cell in visibleCells.values { cell.clipsToBounds = false; cell.alphaValue = 1 }
        let anchor: Anchor? = indexByID[value.anchorID] == nil ? nil : (value.anchorID, value.endOffset)
        var next: [CGFloat] = []
        var kept: [Entry] = []
        for index in entries.indices where !(value.collapsing && value.changing[index]) {
            kept.append(entries[index]); next.append(value.full[index])
        }
        setEntries(kept)
        heights = next
        recomputeOffsets(from: 0)
        prepareBand(around: anchor)
        commitExactHeights(in: entries.indices, keeping: anchor)
        following = value.wasFollowing
        setFollowing(isAtBottom)
        scheduleBackgroundMeasure()
        requestExpandedPayloads()
    }

    func requestExpandedPayloads() {
        let ids = expandedBlocks.merging(findBlocks, uniquingKeysWith: { $0.union($1) }).compactMap { rowID, keys -> String? in
            guard let index = indexByID[rowID], case .message(let row) = entries[index],
                  !keys.isDisjoint(with: RenderedMessage.deferredDisclosureKeys(row.message)) else { return nil }
            return row.message.id
        }
        if !ids.isEmpty { input?.loadPayloads(ids) }
    }

    func toggle(entryID: String, key: String) {
        finishTransition()
        guard let index = indexByID[entryID] else { return }
        let anchor = captureAnchor()
        let wasFollowing = following
        following = false
        if key == "changes" {
            showToolChanges(for: entries[index])
        } else if case .toolGroup(let group, _) = entries[index] {
            expandedToolGroups.formSymmetricDifference([group.id])
            findToolGroups.remove(group.id)
            rebuildEntries(anchor: anchor)
        } else if case .work(let turn, _, true, _) = entries[index] {
            workIntent[turn.id] = !showsWork(turn)
            findWork.remove(turn.id)
            rebuildEntries(anchor: anchor)
        } else {
            var blocks = expandedBlocks[entryID] ?? []
            if blocks.contains(key) { blocks.remove(key) } else { blocks.insert(key) }
            expandedBlocks[entryID] = blocks
            exactLayout(index)
            commitExactHeights(in: [index], keeping: anchor)
            requestExpandedPayloads()
        }
        following = wasFollowing
        setFollowing(isAtBottom)
    }

    func showsWork(_ turn: TranscriptModel.WorkPresentation) -> Bool {
        if findWork.contains(turn.id) { return true }
        if let choice = workIntent[turn.id] { return choice }
        if turn.workSteps.contains(where: {
            if case .toolGroup(let group) = $0 { return expandedToolGroups.contains(group.id) }
            return false
        }) { return true }
        return turn.isRunning || turn.outcome != .completed ? !collapsedRunningWork.contains(turn.id) : expandedWork.contains(turn.id)
    }

    static func workLabel(_ turn: TranscriptModel.WorkPresentation, hasWork: Bool) -> String {
        if turn.isRunning { return L10n.text("工作中") }
        guard let milliseconds = turn.durationMs else { return hasWork ? L10n.text("工作过程") : "" }
        let duration = Duration.milliseconds(Double(milliseconds)).formatted(.units(allowed: [.hours, .minutes, .seconds], width: .abbreviated, fractionalPart: .show(length: 1)))
        return hasWork ? L10n.text("工作了 {value}", duration) : L10n.text("用时 {value}", duration)
    }
}
