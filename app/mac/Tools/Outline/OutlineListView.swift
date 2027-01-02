import AppKit
import VeluneTranscriptModel

/// The same fixed-height table and viewport behaviour are used for every outline placement.
@MainActor final class OutlineListView: NSView {
    private static let historyID = "outline-older-history"
    let table: ToolTable
    let scroll: NSScrollView
    private let empty = ToolUI.label(secondary: true)
    private var earlier: TranscriptOlderHistory?
    private var pageScheduled = false
    private var initialRow: String?
    var loadOlder: (() -> Void)?
    var allowsAutomaticLoading = true
    #if VELUNE_DEV_CHECKS
    var loadsInHiddenWindowForCheck = false
    #endif

    init(sidebar: Bool) {
        table = ToolTable(label: L10n.text("会话大纲"), sidebar: sidebar)
        scroll = table.scrollHost()
        super.init(frame: .zero)
        table.rowHeight = 30
        table.usesAutomaticRowHeights = false
        table.gridStyleMask = .solidHorizontalGridLineMask
        table.gridColor = .separatorColor
        table.floatsGroupRows = false
        table.trailingWidthFraction = 0.65
        table.returnActivates = true
        table.customCell = { [weak self] row in
            guard row.id == Self.historyID, let self, let earlier else { return nil }
            let cell = NSTableCellView()
            let control: NSView
            if earlier.automatic || !earlier.enabled {
                control = ToolUI.label(earlier.title, secondary: true)
            } else {
                control = ToolButton(earlier.title) { [weak self] in self?.loadOlder?() }
            }
            control.translatesAutoresizingMaskIntoConstraints = false
            cell.addSubview(control)
            NSLayoutConstraint.activate([
                control.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                control.centerXAnchor.constraint(equalTo: cell.centerXAnchor),
                control.widthAnchor.constraint(lessThanOrEqualTo: cell.widthAnchor),
            ])
            return cell
        }
        fill(with: scroll)
        addSubview(empty)
        empty.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            empty.centerXAnchor.constraint(equalTo: centerXAnchor),
            empty.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        scroll.contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(self, selector: #selector(scrolled),
            name: NSView.boundsDidChangeNotification, object: scroll.contentView)
        NotificationCenter.default.addObserver(self, selector: #selector(windowVisibilityChanged(_:)),
            name: NSWindow.didChangeOcclusionStateNotification, object: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    static func row(_ message: TranscriptRow) -> ToolTable.Row {
        let text = message.message.text.isEmpty ? L10n.text("用户消息") : message.message.text
        return ToolTable.Row(id: message.id, title: text,
            trailing: MessageMetadata.time(message.message.timestampUnixMs), help: text)
    }

    func apply(_ messages: [ToolTable.Row], earlier: TranscriptOlderHistory?, opening: Bool,
               reset: Bool, readingID: String?) {
        // Record a real message (not the paging row) and its pixel offset before reload.
        let top = scroll.contentView.bounds.minY
        let anchor = table.rows.indices.first { index in
            table.rows[index].id != Self.historyID && table.rect(ofRow: index).maxY > top
        }.map { (table.rows[$0].id, top - table.rect(ofRow: $0).minY) }
        let previousLast = table.rows.last.flatMap { $0.id == Self.historyID ? nil : $0.id }
        let hadMessages = previousLast != nil
        let lastWasVisible = hadMessages && table.rect(ofRow: table.rows.count - 1).intersects(table.visibleRect)
        self.earlier = earlier
        let pager = earlier.map { [ToolTable.Row(id: Self.historyID, title: $0.title, group: true, muted: !$0.enabled)] } ?? []
        table.apply(pager + messages, selection: reset ? [] : nil)
        scroll.layoutSubtreeIfNeeded()
        if reset || !hadMessages {
            initialRow = messages.first(where: { $0.id == readingID })?.id ?? messages.last?.id
            positionInitialRow()
        } else {
            if let anchor, let index = table.rows.firstIndex(where: { $0.id == anchor.0 }) {
                scrollTo(table.rect(ofRow: index).minY + anchor.1)
            }
            // Preserve the reading anchor for prepends, while a reader at the
            // newest message continues to see the tail as new messages arrive.
            if lastWasVisible, !messages.isEmpty {
                let last = table.rows.count - 1
                if messages.last?.id != previousLast || !table.rect(ofRow: last).intersects(table.visibleRect) {
                    table.scrollRowToVisible(last)
                }
            }
        }
        empty.isHidden = !messages.isEmpty || earlier != nil
        empty.stringValue = opening ? L10n.text("正在打开会话…") : L10n.text("没有用户消息")
        schedulePage()
    }

    private func scrollTo(_ y: CGFloat) {
        let clip = scroll.contentView
        var bounds = clip.bounds
        bounds.origin.y = y
        clip.scroll(to: clip.constrainBoundsRect(bounds).origin)
        scroll.reflectScrolledClipView(clip)
    }

    private func positionInitialRow() {
        guard let initialRow, scroll.contentView.bounds.height > 0,
              let index = table.rows.firstIndex(where: { $0.id == initialRow }) else { return }
        self.initialRow = nil
        table.scrollRowToVisible(index)
    }

    override func layout() {
        super.layout()
        positionInitialRow()
        schedulePage()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        schedulePage()
    }

    @objc private func scrolled() { schedulePage() }

    @objc private func windowVisibilityChanged(_ notification: Notification) {
        if (notification.object as? NSWindow) === window { schedulePage() }
    }

    private var shouldPage: Bool {
        guard let window, allowsAutomaticLoading, !isHiddenOrHasHiddenAncestor else { return false }
        #if VELUNE_DEV_CHECKS
        guard window.isVisible || loadsInHiddenWindowForCheck else { return false }
        #else
        guard window.isVisible else { return false }
        #endif
        return earlier?.automatic == true && earlier?.enabled == true
            && scroll.contentView.bounds.height > 0
            && (table.rows.count <= 1 || scroll.contentView.bounds.minY <= scroll.contentView.bounds.height)
    }

    private func schedulePage() {
        guard shouldPage, !pageScheduled else { return }
        pageScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            pageScheduled = false
            if shouldPage { loadOlder?() }
        }
    }
}
