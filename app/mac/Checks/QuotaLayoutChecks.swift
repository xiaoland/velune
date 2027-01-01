#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

/// Layout invariants for a group of quota windows. They read geometry only: in one account every
/// track shares the same left and right edge whatever the numbers, and no track meets other content.
@MainActor func quotaLayoutInvariantChecks(controller: ConversationStatusDetailsController, window: NSWindow,
                                           account: ComposerQuotaEntry, settle: () -> Void) {
    func note(_ value: String) { FileHandle.standardError.write(Data((value + "\n").utf8)) }
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    let now = Int64(Date.now.timeIntervalSince1970 * 1_000)
    func current(_ used: [Double]) -> ComposerQuotaEntry {
        var entry = account
        for (index, value) in used.enumerated() {
            entry.observation.windows[index].usedPercent = value
            entry.observation.windows[index].observedAtMs = now - 60_000
            entry.observation.windows[index].expiresAtMs = now + 600_000
            entry.observation.windows[index].resetAtMs = now + 3_600_000 * Int64(index + 1)
        }
        return entry
    }
    /// Describe every way the tracks under root disagree; empty means the group is aligned.
    func violations(_ root: NSView, expecting count: Int) -> [String] {
        root.layoutSubtreeIfNeeded()
        let gauges = descendants(root).compactMap { $0 as? QuotaGauge }.filter { !$0.isHiddenOrHasHiddenAncestor }
        guard gauges.count == count else { return ["expected \(count) tracks, found \(gauges.count)"] }
        let frames = gauges.map { root.convert($0.bounds, from: $0) }
        var problems: [String] = []
        if let first = frames.first {
            for (index, frame) in frames.enumerated() where abs(frame.minX - first.minX) > 0.5 || abs(frame.maxX - first.maxX) > 0.5 {
                problems.append("track \(index) spans \(frame.minX)–\(frame.maxX), track 0 spans \(first.minX)–\(first.maxX)")
            }
        }
        for (gauge, frame) in zip(gauges, frames) {
            for other in descendants(root) where other !== gauge && !other.isHiddenOrHasHiddenAncestor
                && !gauge.isDescendant(of: other) && !other.isDescendant(of: gauge) && other.subviews.isEmpty
                && (other is NSTextField || other is NSButton) {
                let rect = root.convert(other.bounds, from: other)
                if rect.width > 0, rect.height > 0, rect.intersects(frame.insetBy(dx: 0.5, dy: 0.5)) {
                    problems.append("track \(frame) meets \(type(of: other)) \(rect)")
                }
            }
        }
        for field in descendants(root).compactMap({ $0 as? NSTextField }) where !field.isHiddenOrHasHiddenAncestor
            && field.maximumNumberOfLines == 1 && !field.stringValue.isEmpty {
            let needed = field.attributedStringValue.size().width
            if needed > field.bounds.width + 0.5 { problems.append("\"\(field.stringValue)\" is clipped: needs \(needed), has \(field.bounds.width)") }
        }
        return problems
    }
    let size = controller.initialPopoverSize()
    var failures: [String] = []
    for display in [UsageDisplay.remaining, .used] {
        for used in [[100.0, 0.0], [0.0, 100.0], [65.0, 80.0], [99.6, 9.4]] {
            for (width, expectCompact) in [(size.width, false), (CGFloat(360), false), (CGFloat(480), false), (CGFloat(240), true)] {
                controller.update(status: .init(), accounts: [current(used)], branch: nil,
                                  display: .used, quotaDisplay: display, quotaProblem: nil)
                window.setContentSize(NSSize(width: width, height: size.height))
                settle()
                let groups = descendants(controller.view).compactMap { $0 as? QuotaGroupView }
                if let group = groups.first, groups.count == 1 {
                    for problem in violations(group, expecting: 2) {
                        failures.append("popover \(display) used=\(used) width=\(width): \(problem)")
                    }
                } else {
                    failures.append("popover width=\(width): expected one quota group, found \(groups.count)")
                }
                // The whole group switches mode together, and the narrow mode really is narrower.
                if groups.count != 1 || groups[0].isCompact != expectCompact {
                    failures.append("popover width=\(width): compact=\(groups.map(\.isCompact)), expected \(expectCompact)")
                }
            }
        }
    }
    // The same rows in a settings form.
    for (used, width) in [([100.0, 0.0], CGFloat(370)), ([0.0, 100.0], 370), ([100.0, 0.0], 560), ([0.0, 100.0], 300)] {
        let form = SettingsFormView(grouped: true)
        let entry = current(used)
        QuotaPresentation.group(windows: entry.observation.windows, limits: [], freshness: .fresh, display: .remaining, in: form)
        let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: width, height: 260), styleMask: [.borderless],
                            backing: .buffered, defer: false)
        host.contentView = SettingsControls.scroll(form, inset: 12)
        settle()
        for problem in violations(form, expecting: 2) { failures.append("settings used=\(used) width=\(width): \(problem)") }
    }
    precondition(failures.isEmpty, "同一账户的额度条应共用左右边缘，且不与文字重叠或裁切：\n" + failures.prefix(12).joined(separator: "\n"))
    note("PASS quota tracks align across 0% and 100% readings (\(failures.count) violations)")
}
#endif
