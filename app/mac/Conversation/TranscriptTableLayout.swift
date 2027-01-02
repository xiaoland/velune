import AppKit
import QuartzCore
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

extension TranscriptTableController {
    @discardableResult
    func prepareBand(around anchor: Anchor?) -> Range<Int> {
        guard let scroll else { return 0..<0 }
        let viewport = scroll.contentView.bounds.height
        if following || anchor == nil {
            var filled: CGFloat = 0
            var first = entries.count
            for index in entries.indices.reversed() {
                first = index
                filled += exactLayout(index).height
                if filled > viewport * 1.5 { break }
            }
            return first..<entries.count
        }
        guard let anchor, let start = indexByID[anchor.id] else { return 0..<0 }
        var above = -anchor.offset
        var first = start
        for index in (0..<start).reversed() {
            guard above > 0 else { break }
            first = index
            above -= exactLayout(index).height
        }
        var filled = -anchor.offset
        var last = start
        for index in start ..< entries.count {
            last = index
            filled += exactLayout(index).height
            if filled > viewport * 1.5 { break }
        }
        return first..<(last + 1)
    }

    func content(_ index: Int) -> TranscriptRowContent {
        switch entries[index] {
        case .olderHistory(let status): return .olderHistory(status)
        case .message(let row):
            let actions = row.copies ? TranscriptRowContent.Actions(edit: row.edit, fork: row.fork != nil) : nil
            return .message(row.message, .delivered(revision: row.contentRevision,
                expanded: (expandedBlocks[row.id] ?? []).union(findBlocks[row.id] ?? []), actions: actions,
                live: row.id == liveStepID || activeStandaloneToolIDs.contains(row.id),
                nested: workChildParents[row.id].flatMap { workChildParents[$0] } != nil))
        case .submission(let preview):
            let message = DeliveredMessage(id: preview.id, role: .user, blocks: preview.blocks)
            return .message(message, .submission(preview.status))
        case .work(let turn, let label, let expandable, let settings):
            let summary = L10n.transcriptSummary(showsWork(turn) ? [] : turn.workStatus)
            let title = summary.isEmpty ? label : L10n.text("{0}，{1}", label, summary)
            let liveReasoning = if case .step? = turn.live { true } else { false }
            return .work(label: title, expanded: expandable ? showsWork(turn) : nil, settings: settings,
                         changes: !reviewableEdits(for: entries[index]).isEmpty, live: liveReasoning && !showsWork(turn))
        case .toolGroup(let group, _):
            return .work(label: L10n.transcriptSummary(group.summary), expanded: showsToolGroup(group.id),
                         settings: nil, changes: !reviewableEdits(for: entries[index]).isEmpty, live: !group.activeCallIds.isEmpty)
        case .workStatus(let workStatus): return .workStatus(workStatus)
        case .end: return .end
        }
    }

    func currentLayout(_ index: Int) -> TranscriptRowLayout? {
        guard let value = measured[entries[index].id], value.width == width, value.key == content(index).key else { return nil }
        return value.layout
    }

    func fallbackHeight(_ index: Int) -> CGFloat {
        currentLayout(index)?.height ?? lastKnown[entries[index].id] ?? TranscriptRowLayout.estimate(content(index), width: width)
    }

    @discardableResult
    func exactLayout(_ index: Int) -> TranscriptRowLayout {
        if let layout = currentLayout(index) { return layout }
        let content = content(index)
        let key = content.key
        let id = entries[index].id
        var renderedMessage: RenderedMessage?
        if case .message(let message, let presentation) = content {
            let revision = presentation.revision
            if let cached = rendered[id], cached.revision == revision { renderedMessage = cached.value }
            else {
                let value = RenderedMessage(message)
                rendered[id] = (revision, value)
                renderedMessage = value
            }
        }
        let layout = TranscriptRowLayout.make(content, rendered: renderedMessage, width: width, measurer: measurer)
        measured[id] = Measured(key: key, width: width, layout: layout)
        lastKnown[id] = layout.height
        return layout
    }

    func recomputeOffsets(from start: Int) {
        let delta = heights.count + 1 - offsets.count
        if delta > 0 { offsets.append(contentsOf: repeatElement(0, count: delta)) }
        if delta < 0 { offsets.removeLast(-delta) }
        var y = start == 0 ? 0 : offsets[start]
        for index in start ..< heights.count {
            offsets[index] = y
            y += heights[index]
        }
        offsets[heights.count] = y
        if let document, document.frame.height != y {
            programmatically { document.setFrameSize(NSSize(width: document.frame.width, height: y)) }
        }
    }

    func rowRect(_ index: Int) -> NSRect {
        NSRect(x: columnShift, y: offsets[index], width: width, height: heights[index])
    }

    var columnShift: CGFloat {
        guard let shown = document?.bounds.width, shown != width else { return 0 }
        let column = TranscriptRowLayout.column(for: width)
        return floor((shown - column.width) / 2) - column.x
    }

    func row(at y: CGFloat) -> Int? {
        guard !heights.isEmpty else { return nil }
        var low = 0, high = heights.count - 1
        while low < high {
            let middle = (low + high + 1) / 2
            if offsets[middle] <= y { low = middle } else { high = middle - 1 }
        }
        return low
    }

    func rows(in rect: NSRect) -> Range<Int> {
        guard let first = row(at: max(rect.minY, 0)), let last = row(at: rect.maxY) else { return 0 ..< 0 }
        return first ..< last + 1
    }

    func commitExactHeights(in indices: some Sequence<Int>, keeping anchor: Anchor?) {
        applyExactHeights(in: indices, keeping: anchor)
        materializeVisibleRows()
    }

    func applyExactHeights(in indices: some Sequence<Int>, keeping anchor: Anchor?) {
        var first: Int?
        for index in indices {
            guard let layout = currentLayout(index), heights[index] != layout.height else { continue }
            heights[index] = layout.height
            first = min(first ?? index, index)
        }
        if let first { recomputeOffsets(from: first) }
        restore(anchor)
    }

    func scheduleBackgroundMeasure() {
        guard input != nil, !measureScheduled else { return }
        measureScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.measureScheduled = false
            self.startBackgroundMeasure()
        }
    }

    func startBackgroundMeasure() {
        measureToken?.cancel()
        guard input != nil, let scroll, !entries.isEmpty else { return }
        let center = row(at: scroll.contentView.bounds.midY) ?? entries.count - 1
        let order = entries.indices.sorted { abs($0 - center) < abs($1 - center) }
        var jobs: [MeasureJob] = []
        for index in order where currentLayout(index) == nil {
            let content = content(index)
            var cached: RenderedMessage?
            if case .message(let row) = entries[index], let value = rendered[row.id], value.revision == row.contentRevision { cached = value.value }
            jobs.append(MeasureJob(id: entries[index].id, content: content, rendered: cached))
        }
        guard !jobs.isEmpty else { return }
        let token = MeasureToken()
        measureToken = token
        let width = self.width
        measureQueue.async { [weak self] in
            let measurer = TextMeasurer()
            var batch: [MeasureResult] = []
            var batchStart = DispatchTime.now()
            for job in jobs {
                if token.cancelled { return }
                var renderedMessage = job.rendered
                var revision: UInt64?
                if case .message(let message, let presentation) = job.content {
                    revision = presentation.revision
                    if renderedMessage == nil { renderedMessage = RenderedMessage(message) }
                }
                let layout = TranscriptRowLayout.make(job.content, rendered: renderedMessage, width: width, measurer: measurer)
                batch.append(MeasureResult(id: job.id, key: job.content.key, revision: revision, rendered: renderedMessage, layout: layout))
                if batch.count >= 64 || DispatchTime.now().uptimeNanoseconds - batchStart.uptimeNanoseconds > 12_000_000 {
                    let results = batch
                    batch = []; batchStart = .now()
                    DispatchQueue.main.async { self?.apply(results, width: width, token: token) }
                }
            }
            let results = batch
            if !results.isEmpty { DispatchQueue.main.async { self?.apply(results, width: width, token: token) } }
        }
    }

    func apply(_ results: [MeasureResult], width: CGFloat, token: MeasureToken) {
        guard !token.cancelled, width == self.width, transition == nil else { return }
        var changed: [Int] = []
        for result in results {
            guard let index = indexByID[result.id], content(index).key == result.key else { continue }
            if let revision = result.revision, let value = result.rendered, rendered[result.id]?.revision != revision { rendered[result.id] = (revision, value) }
            measured[result.id] = Measured(key: result.key, width: width, layout: result.layout)
            lastKnown[result.id] = result.layout.height
            changed.append(index)
        }
        guard !changed.isEmpty else { return }
        commitExactHeights(in: changed, keeping: captureAnchor())
    }
}
