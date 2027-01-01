import AppKit
import Combine

/// Only for relationships where removing the last member also deletes the container.
struct RemovalImpact: Hashable {
    let key: RelatedEditorID
    let name: String
    let removed: Set<String>
    let remaining: Set<String>

    init?(key: RelatedEditorID, name: String, members: [String], removing: Set<String>) {
        let affected = removing.intersection(members)
        guard !affected.isEmpty else { return nil }
        self.key = key
        self.name = name
        removed = affected
        remaining = Set(members).subtracting(affected)
    }
}

@MainActor final class RemovalReviewPanel: NSPanel {
    enum Subject {
        case routes, rules

        var heading: String { self == .routes ? L10n.text("模型路由") : L10n.text("装配规则") }

        func outcome(_ count: Int) -> String {
            switch self {
            case .routes: count == 0 ? L10n.text("将删除路由") : L10n.text("剩 {value} 个模型", count)
            case .rules: count == 0 ? L10n.text("将删除规则") : L10n.text("剩 {value} 项资源", count)
            }
        }

        var note: String { self == .routes ? L10n.text("路由修改单独保存。") : L10n.text("规则修改单独保存。") }
    }

    typealias Editor = (RelatedEditorID, @escaping () -> Void) -> (any RelatedEditor)?
    private let subject: Subject
    private let editorSize: NSSize
    private let impacts: () -> [RemovalImpact]
    private let unavailable: () -> String?
    private let editor: Editor
    private let confirm: ([RemovalImpact]) -> Void
    private let heading = ToolUI.heading("")
    private let table: ToolTable
    private let note = ToolUI.label(secondary: true, lines: 0)
    private let editors = RelatedEditorWindows.shared
    private var presented: [RemovalImpact] = []
    private var hadImpacts = false
    private var finished = false
    var didEnd: (() -> Void)?
    private lazy var accept = ToolButton("") { [weak self] in self?.apply() }
    private lazy var observation = ToolObservation { [weak self] in self?.refresh() }
    private lazy var scroll = table.scrollHost()
    private lazy var listHeight = scroll.heightAnchor.constraint(equalToConstant: 1)
    private let stack = ToolUI.column([], spacing: 10)

    init<Source: ObservableObject>(in parent: NSWindow, title: String, detail: String, action: String,
                                   subject: Subject, editorSize: NSSize, observing source: Source,
                                   impacts: @escaping () -> [RemovalImpact], unavailable: @escaping () -> String?,
                                   editor: @escaping Editor, confirm: @escaping ([RemovalImpact]) -> Void)
    where Source.ObjectWillChangePublisher.Failure == Never {
        self.subject = subject
        self.editorSize = editorSize
        self.impacts = impacts
        self.unavailable = unavailable
        self.editor = editor
        self.confirm = confirm
        table = ToolTable(label: subject.heading)
        let width = min(466, max(320, parent.contentLayoutRect.width - 12))
        super.init(contentRect: NSRect(x: 0, y: 0, width: width, height: 300),
                   styleMask: [.titled, .fullSizeContentView], backing: .buffered, defer: false)
        appearance = parent.appearance
        self.title = title
        titlebarAppearsTransparent = true
        titleVisibility = .hidden
        isReleasedWhenClosed = false
        let question = ToolUI.label(title, lines: 0)
        question.font = .systemFont(ofSize: 15, weight: .semibold)
        let explanation = ToolUI.label(detail, secondary: true, lines: 0)
        for label in [question, explanation, note] { label.preferredMaxLayoutWidth = width - 40 }
        table.style = .plain
        table.rowHeight = 38
        table.intercellSpacing = .zero
        table.returnActivates = true
        table.setAccessibilityIdentifier("removal-impacts")
        table.activate = { [weak self] id in self?.open(id) }
        table.customCell = { [weak self] row in
            RemovalImpactCell(row) { [weak self] in self?.open(row.id) }
        }
        scroll.borderType = .bezelBorder
        listHeight.priority = .defaultHigh
        listHeight.isActive = true
        note.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        let cancel = ToolButton(L10n.text("取消"), key: "\u{1b}") { [weak self] in self?.finish() }
        accept.title = action
        accept.hasDestructiveAction = true
        accept.setAccessibilityIdentifier("removal-confirm")
        let intro = ToolUI.column([question, explanation], spacing: 4)
        for label in [question, explanation] { ToolUI.width(label, in: intro) }
        let footer = ToolUI.row(NSView(), cancel, accept)
        for row in [intro, heading, scroll, note, footer] as [NSView] {
            stack.addArrangedSubview(row)
            ToolUI.width(row, in: stack)
        }
        ToolUI.pin(stack, in: contentView!, inset: 20)
        observation.watch(source)
        observation.watch(editors)
        refresh()
        initialFirstResponder = presented.isEmpty ? cancel : table
        if NSApp.activationPolicy() != .prohibited {
            parent.beginSheet(self) { [self] result in complete(result) }
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func cancelOperation(_ sender: Any?) { finish() }

    private func finish(_ result: NSApplication.ModalResponse = .cancel) {
        guard !finished else { return }
        finished = true
        if let parent = sheetParent { parent.endSheet(self, returnCode: result) }
        else { complete(result) }
    }

    private func complete(_ result: NSApplication.ModalResponse) {
        didEnd?()
        if result == .OK { confirm(presented) }
    }

    private func apply() {
        guard !finished else { return }
        // A save may have arrived before the coalesced observation callback.
        let previous = presented
        refresh()
        guard accept.isEnabled, previous == presented else { return }
        finish(.OK)
    }

    private func refresh() {
        guard !finished else { return }
        presented = impacts().sorted {
            if $0.remaining.isEmpty != $1.remaining.isEmpty { return $0.remaining.isEmpty }
            return $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
        let rows = presented.map { item in
            ToolTable.Row(id: item.key.rowID, title: item.name,
                          detail: subject.outcome(item.remaining.count),
                          trailing: editors.window(for: item.key) == nil ? L10n.text("编辑…") : L10n.text("显示窗口"),
                          tint: item.remaining.isEmpty ? .systemRed : nil)
        }
        if rows != table.rows {
            let selected = table.selection.first
            let index = rows.firstIndex { $0.id == selected } ?? min(max(0, table.selectedRow), rows.count - 1)
            table.apply(rows, selection: index < 0 ? [] : [rows[index].id])
            if index >= 0 { table.scrollRowToVisible(index) }
        }
        if !rows.isEmpty { hadImpacts = true }
        heading.stringValue = L10n.text("{0}（{1}）", subject.heading, rows.count)
        heading.isHidden = rows.isEmpty
        scroll.isHidden = rows.isEmpty
        listHeight.constant = CGFloat(min(6, rows.count)) * table.rowHeight + 2
        let editing = presented.contains { editors.window(for: $0.key) != nil }
        let blocked = unavailable() ?? (editing ? L10n.text("请先保存或取消关联窗口中的编辑。") : nil)
        note.stringValue = blocked ?? (rows.isEmpty ? L10n.text("已解除所列关联。") : subject.note)
        note.isHidden = !hadImpacts && blocked == nil
        ToolUI.availability(accept, blocked: blocked)
        let height = ceil(stack.fittingSize.height) + 40
        if contentView?.bounds.height != height { setContentSize(NSSize(width: frame.width, height: height)) }
    }

    private func open(_ id: String) {
        guard !finished, let index = presented.firstIndex(where: { $0.key.rowID == id }) else { return }
        let item = presented[index]
        table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
        editors.open(item, title: L10n.text("{0}「{1}」", subject.heading, item.name), size: editorSize,
                     from: self) { dismiss in editor(item.key, dismiss) }
        refresh()
    }
}

@MainActor private final class RemovalImpactCell: NSTableCellView {
    private let status: NSTextField
    private let ink: NSColor

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { status.textColor = backgroundStyle == .emphasized ? .alternateSelectedControlTextColor : ink }
    }

    init(_ row: ToolTable.Row, perform: @escaping () -> Void) {
        ink = row.tint ?? .secondaryLabelColor
        status = ToolUI.label(row.detail ?? "")
        super.init(frame: .zero)
        let label = ToolUI.label(row.title)
        textField = label
        label.lineBreakMode = .byTruncatingMiddle
        label.toolTip = row.title
        status.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: row.tint == nil ? .regular : .medium)
        status.textColor = ink
        status.setContentHuggingPriority(.required, for: .horizontal)
        status.setContentCompressionResistancePriority(.required, for: .horizontal)
        let edit = ToolButton(row.trailing ?? "", perform: perform)
        edit.controlSize = .small
        edit.setContentCompressionResistancePriority(.required, for: .horizontal)
        edit.setAccessibilityLabel(L10n.text("{0}「{1}」", edit.title, row.title))
        edit.setAccessibilityIdentifier("removal-edit-" + row.id)
        let line = ToolUI.row(label, status, edit)
        line.distribution = .fill
        line.edgeInsets = NSEdgeInsets(top: 0, left: 10, bottom: 0, right: 10)
        ToolUI.pin(line, in: self)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }
}
