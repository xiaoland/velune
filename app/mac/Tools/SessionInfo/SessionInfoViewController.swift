import AppKit
import VeluneBindings

private final class SessionInfoFlippedView: NSView {
    override var isFlipped: Bool { true }
}

/// Renders one `SessionInfo` projection. Wording, formatting and availability come from Rust; this view only lays rows out and copies values.
/// The popover and the docked tool share it: a pinned id keeps one conversation, no id follows the store's selection.
@MainActor final class SessionInfoViewController: NSViewController {
    private let store: ConversationStore
    private let pinnedID: String?
    private let pasteboard: NSPasteboard
    private let stack = NSStackView()
    private let empty = ToolUI.label(L10n.text("会话载入后可查看信息"), secondary: true)
    private var observation: ToolObservation?
    private var rendered: SessionInfo?
    private var requested: String?
    private var announcements: Task<Void, Never>?
    private var fetching = false
    private var stale = false
    private var copyButtons: [String: NSButton] = [:]
    private var showsIdentity = false
    private var copiedRow: String?
    private var copiedReset: DispatchWorkItem?
    private var cacheClock: Task<Void, Never>?
    private var cacheLabel: (PromptCache, NSTextField)?

    override func viewDidAppear() {
        super.viewDidAppear()
        cacheClock?.cancel()
        cacheClock = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                if let (cache, label) = self?.cacheLabel {
                    label.stringValue = cache.countdown()
                    label.setAccessibilityLabel(L10n.text("提示缓存") + "：" + label.stringValue)
                }
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        cacheClock?.cancel()
        cacheClock = nil
    }

    init(store: ConversationStore, conversationID: String? = nil, preferredWidth: CGFloat = 0, pasteboard: NSPasteboard = .general) {
        self.store = store
        self.pasteboard = pasteboard
        pinnedID = conversationID
        super.init(nibName: nil, bundle: nil)
        if preferredWidth > 0 { preferredContentSize = NSSize(width: preferredWidth, height: 460) }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private var conversationID: String? { pinnedID ?? store.selectedConversationID }

    override func loadView() {
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.drawsBackground = false
        scroll.identifier = .init("session-info")
        let document = SessionInfoFlippedView()
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        document.addSubview(stack)
        empty.translatesAutoresizingMaskIntoConstraints = false
        document.addSubview(empty)
        scroll.documentView = document
        document.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
            stack.leadingAnchor.constraint(equalTo: document.leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: document.trailingAnchor, constant: -12),
            stack.topAnchor.constraint(equalTo: document.topAnchor, constant: 10),
            stack.bottomAnchor.constraint(equalTo: document.bottomAnchor, constant: -12),
            empty.centerXAnchor.constraint(equalTo: document.centerXAnchor),
            empty.topAnchor.constraint(equalTo: document.topAnchor, constant: 24),
        ])
        view = scroll
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(store)
        observation = changes
        announcements = Task { @MainActor [weak self] in
            guard let changes = self?.store.device.dataChanges([.sessionInfo]) else { return }
            for await _ in changes {
                guard let self, !Task.isCancelled, let id = conversationID, let conversation = store.conversation(id: id) else { continue }
                fetch(runtime: conversation.runtimeID, id: id)
            }
        }
        refresh()
    }

    deinit { announcements?.cancel() }

    /// The host assembles the whole projection; this window never builds one from its own copy of the conversation.
    private func refresh() {
        guard let id = conversationID, let conversation = store.conversation(id: id) else {
            rendered = nil
            requested = nil
            empty.isHidden = false
            clear()
            return
        }
        if id != requested {
            requested = id
            fetch(runtime: conversation.runtimeID, id: id)
        }
        if let shown = rendered, shown.conversationId == id { empty.isHidden = true } else { empty.isHidden = false; clear() }
    }

    /// One read when a conversation is shown and one per host announcement; a read already under way is followed by one more, not a queue.
    private func fetch(runtime: String, id: String) {
        guard !fetching else { stale = true; return }
        guard let transport = store.device.transport else { return }
        fetching = true
        DispatchQueue.global(qos: .utility).async { [weak self] in
            let info = try? transport.sessionInfo(runtimeID: runtime, conversationID: id)
            DispatchQueue.main.async {
                guard let self else { return }
                self.fetching = false
                if let info, self.conversationID == id { self.show(info) }
                if self.stale {
                    self.stale = false
                    if let current = self.conversationID, let conversation = self.store.conversation(id: current) {
                        self.fetch(runtime: conversation.runtimeID, id: current)
                    }
                }
            }
        }
    }

    #if VELUNE_DEV_CHECKS
    func renderForCheck(_ info: SessionInfo) {
        loadViewIfNeeded()
        show(info)
    }
    #endif

    private func show(_ info: SessionInfo) {
        empty.isHidden = true
        guard info != rendered else { return }
        if rendered?.conversationId != info.conversationId {
            showsIdentity = false
            copiedRow = nil
            copiedReset?.cancel()
        }
        rendered = info
        clear()
        let labels = info.sections.map { section in
            section.rows.map { ToolUI.label(L10n.text($0.label), secondary: true, lines: 0) }
        }
        let width = ceil(labels.joined().map { $0.attributedStringValue.size().width }.max() ?? 0) + 2
        for (section, names) in zip(info.sections, labels) {
            if section.id == "identity", info.sections.count > 1 {
                let rows = ToolUI.column([], spacing: 6)
                for (row, label) in zip(section.rows, names) { add(row, label: label, width: width, to: rows) }
                let records = DisclosureSectionView(title: L10n.text(section.title), content: rows, expanded: showsIdentity)
                records.identify("session-info-records")
                records.onChange = { [weak self] in self?.showsIdentity = $0 }
                stack.addArrangedSubview(records)
                ToolUI.width(records, in: stack)
            } else {
                let heading = ToolUI.heading(L10n.text(section.title))
                stack.addArrangedSubview(heading)
                stack.setCustomSpacing(4, after: heading)
                for (row, label) in zip(section.rows, names) { add(row, label: label, width: width, to: stack) }
            }
            if let last = stack.arrangedSubviews.last { stack.setCustomSpacing(14, after: last) }
        }
    }

    private func clear() {
        for view in stack.arrangedSubviews {
            stack.removeArrangedSubview(view)
            view.removeFromSuperview()
        }
        copyButtons = [:]
        copied = [:]
        cacheLabel = nil
    }

    private func add(_ row: SessionInfoRow, label: NSTextField, width: CGFloat, to group: NSStackView) {
        let preferred = label.widthAnchor.constraint(equalToConstant: width)
        preferred.priority = .defaultHigh
        preferred.isActive = true
        let text: String
        switch row.value {
        case .text(let value): text = value
        case .localized(let value): text = L10n.text(value)
        case .promptCache(let cache): text = cache.countdown()
        }
        let display = row.id == "location.cwd" && row.copyText != nil ? TargetPathDisplay.path(text) : text
        let value = ToolUI.label(display, lines: 0)
        if case .promptCache(let cache) = row.value { cacheLabel = (cache, value) }
        if display != text { value.toolTip = text }
        value.isSelectable = row.copyText == nil
        value.setAccessibilityLabel(L10n.text(row.label) + "：" + text)
        let line = ToolUI.row(label, value, NSView())
        line.alignment = .firstBaseline
        if let copy = row.copyText {
            let button = NSButton()
            button.isBordered = false
            button.bezelStyle = .accessoryBarAction
            button.imagePosition = .imageOnly
            button.image = Self.copyImage(copied: copiedRow == row.id)
            button.contentTintColor = .secondaryLabelColor
            button.toolTip = L10n.text("复制{value}", L10n.text(row.label))
            button.setAccessibilityLabel(L10n.text("复制{value}", L10n.text(row.label)))
            button.identifier = .init("session-info-copy-\(row.id)")
            button.setContentHuggingPriority(.required, for: .horizontal)
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
            button.target = self
            button.action = #selector(copyValue(_:))
            copied[button] = (row.id, copy)
            copyButtons[row.id] = button
            line.addArrangedSubview(button)
        }
        group.addArrangedSubview(line)
        label.widthAnchor.constraint(lessThanOrEqualTo: line.widthAnchor, multiplier: 0.4).isActive = true
        ToolUI.width(line, in: group)
    }

    private var copied: [NSButton: (id: String, text: String)] = [:]

    private static func copyImage(copied: Bool) -> NSImage? {
        NSImage(systemSymbolName: copied ? "checkmark" : "doc.on.doc", accessibilityDescription: nil)
    }

    @objc private func copyValue(_ sender: NSButton) {
        guard let entry = copied[sender] else { return }
        pasteboard.clearContents()
        pasteboard.setString(entry.text, forType: .string)
        if let previous = copiedRow { copyButtons[previous]?.image = Self.copyImage(copied: false) }
        copiedRow = entry.id
        sender.image = Self.copyImage(copied: true)
        copiedReset?.cancel()
        let reset = DispatchWorkItem { [weak self] in
            guard let self, copiedRow == entry.id else { return }
            copiedRow = nil
            copyButtons[entry.id]?.image = Self.copyImage(copied: false)
        }
        copiedReset = reset
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5, execute: reset)
    }
}
