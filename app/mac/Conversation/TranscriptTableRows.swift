import AppKit
import QuartzCore
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

func transcriptRowEndVisible(_ frame: NSRect, in bounds: NSRect) -> Bool {
    frame.maxY >= bounds.minY && frame.maxY <= bounds.maxY
}

extension TranscriptTableController {
    func buildEntries() -> [Entry] {
        if !outlineCollapsed {
            let closing = Set((input?.items ?? []).compactMap { item -> String? in
                if case .work(let turn, _) = item, turn.segment.reply != nil { return turn.id }
                return nil
            })
            for entry in entries {
                if case .work(let turn, _, true, _) = entry, turn.isRunning,
                   turn.segment.reply == nil, closing.contains(turn.id), workIntent[turn.id] == nil {
                    workIntent[turn.id] = showsWork(turn)
                }
            }
            let liveTurns = Set((input?.items ?? []).compactMap { item -> String? in
                if case .work(let turn, _) = item { return turn.id }
                return nil
            })
            expandedWork.formIntersection(liveTurns)
            collapsedRunningWork.formIntersection(liveTurns)
        }
        var next = input?.olderHistory.map { [Entry.olderHistory($0)] } ?? []
        workChildParents.removeAll(keepingCapacity: true)
        displayedWorkRows.removeAll(keepingCapacity: true)
        liveStepID = nil
        activeStandaloneToolIDs.removeAll(keepingCapacity: true)
        for item in input?.items ?? [] {
            switch item {
            case .message(let row): next.append(.message(row))
            case .work(let turn, let rows):
                let workID = TranscriptModel.Item.workID(for: turn)
                if case .step(let id)? = turn.live { liveStepID = id }
                next.append(.work(turn, label: Self.workLabel(turn, hasWork: !rows.isEmpty), expandable: !rows.isEmpty,
                                  settings: turn.segment.showsTurnDetails ? input?.describeSettings(turn.turn) : nil))
                guard showsWork(turn) else { continue }
                guard !turn.workSteps.isEmpty else {
                    for row in rows {
                        workChildParents[row.id] = workID
                        next.append(.message(row))
                    }
                    continue
                }
                let byMessage = Dictionary(uniqueKeysWithValues: rows.map { ($0.message.id, $0) })
                for step in turn.workSteps {
                    switch step {
                    case .blocks(let range):
                        if let source = byMessage[range.messageId], let row = source.slice(range) {
                            workChildParents[row.id] = workID
                            displayedWorkRows[source.id] = row.id
                            next.append(.message(row))
                        }
                    case .toolGroup(let group):
                        workChildParents[group.id] = workID
                        if let call = group.calls.only, group.edits.isEmpty, group.waitingApproval == 0,
                           let source = byMessage[call.messageId], let row = source.slice(call) {
                            workChildParents[row.id] = workID
                            displayedWorkRows[source.id] = row.id
                            if group.activeCallIds.contains(call.id) { activeStandaloneToolIDs.insert(row.id) }
                            next.append(.message(row))
                            continue
                        }
                        next.append(.toolGroup(group, turnID: turn.id))
                        let expanded = showsToolGroup(group.id)
                        for call in group.calls {
                            guard let source = byMessage[call.messageId] else { continue }
                            if expanded, let row = source.slice(call) {
                                workChildParents[row.id] = group.id
                                displayedWorkRows[source.id] = row.id
                                next.append(.message(row))
                            } else { displayedWorkRows[source.id] = group.id }
                        }
                    }
                }
            }
        }
        next.append(contentsOf: (input?.previews ?? []).map(Entry.submission))
        if let workStatus = input?.workStatus { next.append(.workStatus(workStatus)) }
        if !next.isEmpty { next.append(.end) }
        return next
    }

    func setEntries(_ next: [Entry]) {
        entries = next
        indexByID = Dictionary(next.indices.map { (next[$0].id, $0) }, uniquingKeysWith: { first, _ in first })
        let live = Set(indexByID.keys)
        if !outlineCollapsed {
            rendered = rendered.filter { live.contains($0.key) }
            measured = measured.filter { live.contains($0.key) }
            lastKnown = lastKnown.filter { live.contains($0.key) }

        }
        for (id, cell) in visibleCells where !live.contains(id) { recycle(cell); visibleCells[id] = nil }
    }

    func rebuildEntries(anchor requested: Anchor? = nil) {
        guard input != nil else { needsEntryRebuild = true; return }
        needsEntryRebuild = false
        let previousParents = workChildParents
        let captured = requested ?? captureAnchor()
        let next = buildEntries()
        let ids = Set(next.map(\.id))
        let anchor = captured.map { value in
            var parent = value.id
            while !ids.contains(parent), let ancestor = previousParents[parent] {
                parent = ancestor
            }
            return ids.contains(parent) && parent != value.id ? (id: parent, offset: CGFloat.zero) : value
        }
        let prefix = zip(entries, next).prefix { $0.0.id == $0.1.id }.count
        let previousHeights = Dictionary(entries.indices.dropFirst(prefix).map { (entries[$0].id, heights[$0]) },
                                         uniquingKeysWith: { first, _ in first })
        var nextHeights = Array(heights.prefix(prefix))
        setEntries(next)
        nextHeights.append(contentsOf: entries.indices.dropFirst(prefix).map { index in
            previousHeights[entries[index].id] ?? fallbackHeight(index)
        })
        heights = nextHeights
        recomputeOffsets(from: prefix)
        let band = prepareBand(around: anchor)
        commitExactHeights(in: band, keeping: anchor)
        scheduleBackgroundMeasure()
        requestExpandedPayloads()
    }

    func materializeVisibleRows(extra rect: NSRect? = nil) {
        if let transition { materializeTransitionRows(transition); return }
        guard let scroll, let document else { return }
        func area() -> NSRect { scroll.contentView.bounds.insetBy(dx: 0, dy: -scroll.contentView.bounds.height * 0.5) }
        while true {
            let pending = rows(in: area()).filter { heights[$0] != exactLayout($0).height }
            guard !pending.isEmpty else { break }
            applyExactHeights(in: pending, keeping: captureAnchor())
        }
        var range = Array(rows(in: area()))
        if let rect {
            let core = Set(range)
            range += rows(in: rect).filter { !core.contains($0) && currentLayout($0)?.height == heights[$0] }
        }
        let wanted = Set(range.map { entries[$0].id })
        for (id, cell) in visibleCells where !wanted.contains(id) { recycle(cell); visibleCells[id] = nil }
        let images = range.compactMap { index -> String? in
            guard case .message(let row) = entries[index], row.message.hasDeferredImage else { return nil }
            return row.message.id
        }
        if !images.isEmpty { input?.loadPayloads(images) }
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
            let frame = rowRect(index)
            if cell.frame != frame { cell.frame = frame }
        }
        if let status = visibleCells["transcript-work-status"], input?.workStatus?.hidesWhenToolVisible == true {
            let viewport = scroll.contentView.bounds
            let toolVisible = rows(in: viewport).contains { index in
                let origin = rowRect(index).origin
                return currentLayout(index)?.elements.contains {
                    guard case .disclosure(_, _, _, _, let frame, true) = $0 else { return false }
                    return frame.offsetBy(dx: origin.x, dy: origin.y).intersects(viewport)
                } == true
            }
            status.setWorkStatusQuiet(toolVisible)
        }
        synchronizeMaterializedRowOrder()
        updateSelectionOutline()
        observeDisplayedRead()
    }

    func observeDisplayedRead() {
        guard hasCurrentReadLayout, transition == nil, let input, let location = input.displayedReadLocation,
              let bounds = scroll?.contentView.bounds, !bounds.isEmpty else { return }
        let displayed = location.rowID.flatMap { indexByID[$0] == nil ? displayedWorkRows[$0] : $0 }
            ?? location.workID
        guard let displayed, let cell = visibleCells[displayed],
              transcriptRowEndVisible(cell.frame, in: bounds) else { return }
        input.displayedRead()
    }

    func synchronizeMaterializedRowOrder() {
        guard let document else { return }
        let views = document.subviews
        var previous = -1
        var sawOverlay = false
        var needsOrdering = false
        for view in views {
            guard let cell = view as? TranscriptCellView else { sawOverlay = true; continue }
            if sawOverlay { needsOrdering = true }
            if let id = cell.rowID, let index = indexByID[id] {
                if index < previous { needsOrdering = true }
                previous = index
            }
        }
        guard needsOrdering else { return }
        func position(_ view: NSView, original: Int) -> (Int, Int) {
            guard let cell = view as? TranscriptCellView else { return (2, original) }
            guard let id = cell.rowID, let index = indexByID[id] else { return (1, original) }
            return (0, index)
        }
        let ordered = views.enumerated().sorted {
            position($0.element, original: $0.offset) < position($1.element, original: $1.offset)
        }.map(\.element)
        var ranks = Dictionary(uniqueKeysWithValues: ordered.enumerated().map { (ObjectIdentifier($0.element), $0.offset) })
        withUnsafeMutablePointer(to: &ranks) { context in
            document.sortSubviews({ first, second, context in
                guard let context else { return .orderedSame }
                let ranks = context.assumingMemoryBound(to: [ObjectIdentifier: Int].self).pointee
                let a = ranks[ObjectIdentifier(first)] ?? .max
                let b = ranks[ObjectIdentifier(second)] ?? .max
                return a == b ? .orderedSame : a < b ? .orderedAscending : .orderedDescending
            }, context: context)
        }
    }

    func recycle(_ cell: TranscriptCellView) {
        cell.prepareForReuse()
        cell.isHidden = true
        reusableCells.append(cell)
    }

    func configure(_ cell: TranscriptCellView, row: Int) {
        let entry = entries[row]
        let layout = exactLayout(row)
        var toggles = false
        if outlineCollapsed, case .message(let message) = entry { toggles = message.message.role == .user }
        let token = TranscriptCellView.Configuration(content: content(row).key, width: width, outlineToggle: toggles)
        guard cell.configurationToken != token || cell.rowID != entry.id else { return }
        var outlineToggle: (() -> Void)?
        var toggleHelp: String?
        if toggles {
            outlineToggle = { [weak self] in self?.input?.outlineToggle(entry.id) }
            toggleHelp = L10n.text("展开完整会话并停在此消息")
        }
        let sourceID: String
        if case .message(let row) = entry { sourceID = row.message.id } else { sourceID = entry.id }
        var fork: (() -> Void)?
        if case .message(let row) = entry, let forkID = row.fork {
            fork = { [weak self] in self?.input?.forkConversation(forkID) }
        }
        var edit: (() -> Void)?
        if case .message(let row) = entry, row.edit {
            let id = row.message.id
            if input?.editMessage(id) != nil {
                edit = { [weak self] in self?.input?.editMessage(id)?() }
            }
        }
        cell.apply(layout, rowID: entry.id, outlineToggle: outlineToggle, edit: edit, fork: fork, toggleHelp: toggleHelp, textDelegate: self, openAttachment: { [weak self] index in
            guard let self, let current = self.indexByID[entry.id], case .message(let row) = self.entries[current] else { return }
            self.input?.openFile(row.message, .attachment(blockIndex: UInt32(row.blockOffset + index)))
        }, resolveAttachment: { [weak self] index, reply in
            guard let self, let current = self.indexByID[entry.id], case .message(let row) = self.entries[current] else { return }
            self.input?.resolveAttachment(row.message, UInt32(row.blockOffset + index), reply)
        }, loadOlderHistory: { [weak self] in self?.loadOlderHistory() }, openArtifact: { [weak self] source in
            guard let input = self?.input else { return }
            input.openArtifact(.mermaid(source: source, conversationID: input.conversationID, sourceID: sourceID))
        }) { [weak self] key in
            self?.toggle(entryID: entry.id, key: key)
        }
        cell.contextMenu = { [weak self] in
            guard let self, let index = self.indexByID[entry.id], case .message(let row) = self.entries[index] else { return nil }
            return self.messageMenu(row)
        }
        if case .message = entry { cell.highlight(findQuery) } else { cell.highlight("") }
        cell.setAccessibilityIdentifier(entry.id)
        cell.configurationToken = token
    }
}
