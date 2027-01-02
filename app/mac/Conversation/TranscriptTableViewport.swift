import AppKit
import QuartzCore
import VeluneBindings
import VeluneTranscriptRendering

extension TranscriptTableController {
    func loadOlderNearTop() {
        guard !previousMessagePending, let scroll, let input, let older = input.olderHistory, older.automatic, older.enabled,
              case .olderHistory = entries.first,
              scroll.contentView.bounds.minY <= scroll.contentView.bounds.height, olderLoadRequest == nil else { return }
        let request = UUID()
        let conversation = input.conversationID
        olderLoadRequest = request
        DispatchQueue.main.async { [weak self] in
            guard let self, self.olderLoadRequest == request else { return }
            self.olderLoadRequest = nil
            let viewport = scroll.contentView.bounds
            guard !self.previousMessagePending, let current = self.input, current.conversationID == conversation,
                  current.olderHistory == older, viewport.minY <= viewport.height else { return }
            current.loadOlderHistory()
        }
    }

    var isFollowing: Bool { following }

    func captureAnchor(at origin: CGFloat? = nil) -> Anchor? {
        guard let y = origin ?? scroll?.contentView.bounds.minY, let index = row(at: y), entries.indices.contains(index) else { return nil }
        return (entries[index].id, y - offsets[index])
    }

    func captureHistoryAnchor() -> Anchor? {
        guard let anchor = captureAnchor(), entries.count > 1, case .olderHistory = entries[0],
              anchor.id == entries[0].id else { return nil }
        return (entries[1].id, anchor.offset - heights[0])
    }

    func restore(_ anchor: Anchor?) {
        if following { scrollToBottom(); return }
        guard let anchor, let index = indexByID[anchor.id] else { return }
        setOrigin(offsets[index] + anchor.offset)
    }

    func setOrigin(_ y: CGFloat) {
        guard let scroll else { return }
        let clip = scroll.contentView
        let desired = clip.constrainBoundsRect(NSRect(origin: NSPoint(x: clip.bounds.minX, y: y), size: clip.bounds.size)).origin
        guard abs(desired.y - clip.bounds.minY) > 0.25 else { return }
        programmatically {
            clip.setBoundsOrigin(desired)
            scroll.reflectScrolledClipView(clip)
        }
    }

    func scrollToBottom() { setOrigin(offsets.last ?? 0) }

    func scrollTo(_ id: String, alignBottom: Bool = false, offset: CGFloat = TranscriptRowLayout.rowInset - 8, bottomFraction: CGFloat = 1) {
        guard let index = indexByID[id], let scroll else { return }
        dockMotionAnchor = nil
        setFollowing(false)
        var filled: CGFloat = 0
        var first = index
        var last = index
        for row in index ..< entries.count {
            filled += exactLayout(row).height
            last = row
            if filled > scroll.contentView.bounds.height * 1.5 { break }
        }
        if alignBottom {
            filled = 0
            for row in stride(from: index, through: 0, by: -1) {
                filled += exactLayout(row).height
                first = row
                if filled > scroll.contentView.bounds.height * 1.5 { break }
            }
        }
        commitExactHeights(in: first ... last, keeping: nil)
        let target = exactLayout(index)
        let bottom = target.elements.compactMap { element -> CGFloat? in
            if case .bubble(let frame) = element { return frame.maxY }
            return nil
        }.last ?? target.height
        let origin = alignBottom ? bottom - scroll.contentView.bounds.height * bottomFraction : min(offset, max(0, target.height - 1))
        setOrigin(offsets[index] + origin)
        materializeVisibleRows()
    }

    func programmatically(_ body: () -> Void) {
        let size = scroll?.contentView.bounds.size
        programmatic += 1
        body()
        programmatic -= 1
        guard programmatic == 0, let scroll else { return }
        let viewport = scroll.contentView.bounds
        lastOrigin = viewport.minY
        // 文档变高时常驻滚动条会挤窄视口。程序化更新屏蔽了那次尺寸通知，
        // 等这一轮行高和锚点提交完，再按实际宽度排版。
        if viewport.size != size && viewport.size != clipSize {
            DispatchQueue.main.async { [weak self] in self?.clipFrameChanged() }
        }
    }

    var isAtBottom: Bool {
        guard let scroll else { return true }
        let clip = scroll.contentView
        let bottom = clip.constrainBoundsRect(NSRect(origin: NSPoint(x: 0, y: offsets.last ?? 0), size: clip.bounds.size)).minY
        return clip.bounds.minY >= bottom - 2
    }

    func setFollowing(_ value: Bool) {
        guard following != value else { return }
        following = value
        input?.followingChanged(value)
    }


    @objc func clipBoundsChanged() {
        guard input != nil, programmatic == 0, let scroll else { return }
        if scroll.contentView.bounds.height != clipSize.height {
            clipFrameChanged()
            return
        }
        finishTransition()
        let origin = scroll.contentView.bounds.minY
        if origin != lastOrigin {
            previousMessagePending = false
            lastOrigin = origin
            setFollowing(isAtBottom)
        }
        // 滚动条显隐与纵向滚动可能在同一轮发生，先接受用户的新位置再恢复锚点。
        if scroll.contentView.bounds.width != clipSize.width { clipFrameChanged() }
        measureVisibleBand()
        loadOlderNearTop()
    }

    func measureVisibleBand() {
        guard let scroll, !entries.isEmpty else { return }
        for _ in 0 ..< 3 {
            let clip = scroll.contentView.bounds
            let band = rows(in: clip.insetBy(dx: 0, dy: -clip.height * 0.75))
            var pending: [Int] = []
            for index in band where heights[index] != exactLayout(index).height { pending.append(index) }
            guard !pending.isEmpty else { break }
            commitExactHeights(in: pending, keeping: captureAnchor())
        }
        materializeVisibleRows()
    }

    @objc func clipFrameChanged() {
        guard input != nil, programmatic == 0, let scroll else { return }
        let size = scroll.contentView.bounds.size
        let clipWidth = size.width
        guard clipWidth > 0 else { return }
        if clipWidth != clipSize.width { finishTransition() }
        if size != clipSize {
            let anchor = dockMotionAnchor ?? captureAnchor(at: lastOrigin)
            clipSize = size
            restore(anchor)
        }
        guard needsReflow(at: clipWidth), !WorkspaceSplitController.areasMoving(in: scroll.window) else {
            materializeVisibleRows()
            return
        }
        scheduleSettle()
        let elapsed = CACurrentMediaTime() - lastReflow
        guard elapsed >= Self.reflowInterval else {
            scheduleReflow(after: Self.reflowInterval - elapsed)
            materializeVisibleRows()
            return
        }
        reflow(to: clipWidth)
    }

    func needsReflow(at clipWidth: CGFloat) -> Bool {
        clipWidth > 0 && TranscriptRowLayout.column(for: clipWidth).width != TranscriptRowLayout.column(for: width).width
    }

    func reflow(to clipWidth: CGFloat, keeping requestedAnchor: Anchor? = nil) {
        lastReflow = CACurrentMediaTime()
        #if VELUNE_DEV_CHECKS
        let start = lastReflow
        defer { didReflowForCheck?(CACurrentMediaTime() - start) }
        #endif
        let anchor = requestedAnchor ?? captureAnchor()
        width = clipWidth
        measureToken?.cancel()
        prepareBand(around: anchor)
        commitExactHeights(in: entries.indices, keeping: anchor)
    }

    func scheduleReflow(after delay: CFTimeInterval) {
        guard !reflowPending else { return }
        reflowPending = true
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
            guard let self else { return }
            self.reflowPending = false
            guard self.input != nil, let scroll = self.scroll, !WorkspaceSplitController.areasMoving(in: scroll.window) else { return }
            let clipWidth = scroll.contentView.bounds.width
            guard self.needsReflow(at: clipWidth) else { return }
            self.reflow(to: clipWidth)
        }
    }

    func scheduleSettle() {
        settleWork?.cancel()
        let work = DispatchWorkItem { [weak self] in self?.settleWidth() }
        settleWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.settleDelay, execute: work)
    }

    func settleWidth(keeping anchor: Anchor? = nil) {
        guard let scroll, !WorkspaceSplitController.areasMoving(in: scroll.window) else { return }
        let clipWidth = scroll.contentView.bounds.width
        if needsReflow(at: clipWidth) { reflow(to: clipWidth, keeping: anchor) }
        else if let anchor { restore(anchor) }
        if scroll.window?.inLiveResize != true { scheduleBackgroundMeasure() }
    }

    @objc func dockMotionStarted(_ notification: Notification) {
        guard let window = notification.object as? NSWindow, window === scroll?.window else { return }
        dockMotionAnchor = following ? nil : captureAnchor()
    }

    @objc func dockMotionEnded(_ notification: Notification) {
        guard let window = notification.object as? NSWindow, window === scroll?.window else { return }
        settleWork?.cancel()
        let anchor = dockMotionAnchor
        dockMotionAnchor = nil
        settleWidth(keeping: anchor)
    }

    @objc func liveScrollStarted() {
        previousMessagePending = false
        dockMotionAnchor = nil
        finishTransition()
    }

    @objc func liveResizeEnded(_ notification: Notification) {
        guard (notification.object as? NSWindow) === scroll?.window else { return }
        settleWidth()
    }

    func loadOlderHistory() {
        guard let input, input.olderHistory?.enabled == true else { return }
        setFollowing(false)
        if let selected = selectedIndex, case .olderHistory = entries[selected], entries.count > 1 {
            selectedID = entries[1].id
        }
        input.loadOlderHistory()
    }
}
