import AppKit

@MainActor final class TerminationAlert {
    private weak var active: NSAlert?

    static func makeAlert(_ prompt: TerminationConfirmation) -> NSAlert {
        let alert = NSAlert()
        let notice = prompt.actions == [.cancelQuit]
        alert.alertStyle = notice ? .informational : .warning
        alert.messageText = prompt.title
        alert.informativeText = prompt.summary
        if !prompt.rows.isEmpty {
            alert.accessoryView = QuitDetails(prompt, in: alert)
        }
        for action in prompt.actions {
            let button = alert.addButton(withTitle: action.title)
            button.hasDestructiveAction = action == .stop
        }
        alert.buttons.first?.keyEquivalent = "\r"
        return alert
    }

    func present(_ prompt: TerminationConfirmation, in app: NSApplication,
                 choose: @escaping TerminationCoordinator.Choose) {
        let alert = Self.makeAlert(prompt)
        let notice = prompt.actions == [.cancelQuit]
        let cancel = alert.buttons[prompt.actions.firstIndex { $0 == .cancel || $0 == .cancelQuit }!]
        let monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            guard event.window === alert.window else { return event }
            let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
            let key = event.charactersIgnoringModifiers
            guard (modifiers.isEmpty && key == "\u{1b}") || (modifiers == .command && key == ".") else { return event }
            cancel.performClick(nil)
            return nil
        }
        active = alert
        let complete: @MainActor (NSApplication.ModalResponse) -> Void = { [weak self] response in
            if let monitor { NSEvent.removeMonitor(monitor) }
            guard self?.active === alert else { return }
            self?.active = nil
            let index = response.rawValue - NSApplication.ModalResponse.alertFirstButtonReturn.rawValue
            choose(prompt.actions.indices.contains(index) ? prompt.actions[index] : .cancel)
        }
        if let key = app.keyWindow ?? app.mainWindow?.visibleParentForQuit {
            let parent = key.sheetParent ?? key
            if parent.attachedSheet != nil && !notice { alert.alertStyle = .critical }
            alert.beginSheetModal(for: parent, completionHandler: complete)
        } else {
            // A helper may request quit with no key window. The assessment
            // completes on the main dispatch queue. Never hold that queue
            // inside a nested modal loop while waiting for a person.
            RunLoop.main.perform(inModes: [.default, .modalPanel]) {
                MainActor.assumeIsolated {
                    guard self.active === alert else { complete(.cancel); return }
                    complete(alert.runModal())
                }
            }
        }
    }

    func dismiss() {
        guard let alert = active else { return }
        active = nil
        if let parent = alert.window.sheetParent {
            parent.endSheet(alert.window, returnCode: .cancel)
        } else if NSApp.modalWindow === alert.window {
            NSApp.abortModal()
        }
    }
}

private extension NSWindow {
    var visibleParentForQuit: NSWindow? {
        isVisible && !isMiniaturized && isOnActiveSpace ? self : nil
    }
}

@MainActor private final class QuitDetails: NSView {
    private weak var alert: NSAlert?
    private let toggle = NSButton()
    private let rows: [TerminationConfirmation.Row]
    private var list: QuitWorkList?
    private let headerHeight: CGFloat = 20

    override var isFlipped: Bool { true }

    init(_ prompt: TerminationConfirmation, in alert: NSAlert) {
        self.alert = alert
        rows = prompt.rows
        super.init(frame: NSRect(x: 0, y: 0, width: 228, height: headerHeight))
        toggle.isBordered = false
        toggle.controlSize = .small
        toggle.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .medium)
        toggle.alignment = .center
        toggle.contentTintColor = .linkColor
        toggle.target = self
        toggle.action = #selector(toggleList)
        addSubview(toggle)
        updateTitle()
    }

    required init?(coder: NSCoder) { nil }

    private func updateTitle() {
        toggle.title = list == nil ? L10n.text("展开详情") : L10n.text("收起详情")
        let width = min(bounds.width, ceil(toggle.fittingSize.width) + 16)
        toggle.frame = NSRect(x: bounds.midX - width / 2, y: 0, width: width, height: headerHeight)
    }

    @objc private func toggleList() {
        if let list {
            list.removeFromSuperview()
            self.list = nil
        } else {
            let scroll = QuitWorkList(rows: rows, width: bounds.width)
            scroll.setFrameOrigin(NSPoint(x: 0, y: headerHeight + 8))
            addSubview(scroll)
            list = scroll
        }
        updateTitle()
        setFrameSize(NSSize(width: bounds.width, height: list?.frame.maxY ?? headerHeight))
        alert?.layout()
        if let list, list.hasVerticalScroller { list.flashScrollers() }
    }
}

@MainActor private final class QuitWorkList: NSScrollView {
    private final class Document: NSStackView {
        override var isFlipped: Bool { true }
    }

    init(rows: [TerminationConfirmation.Row], width: CGFloat) {
        let content = Document()
        content.orientation = .vertical
        content.alignment = .leading
        content.spacing = 6
        let rowWidth = width - 14
        for row in rows {
            if !content.arrangedSubviews.isEmpty {
                let separator = NSBox()
                separator.boxType = .separator
                separator.widthAnchor.constraint(equalToConstant: rowWidth).isActive = true
                content.addArrangedSubview(separator)
            }
            content.addArrangedSubview(Self.line(row, width: rowWidth))
        }
        let height = ceil(content.fittingSize.height)
        content.frame = NSRect(x: 0, y: 0, width: rowWidth, height: height)
        content.layoutSubtreeIfNeeded()
        // Start at a whole row boundary even if the preceding title wrapped.
        let limit = min(height, 184)
        let last = content.arrangedSubviews.last { !($0 is NSBox) && $0.frame.maxY <= limit }
        let viewport = last.map { ceil($0.frame.maxY) } ?? limit
        super.init(frame: NSRect(x: 0, y: 0, width: width, height: viewport))
        drawsBackground = false
        borderType = .noBorder
        hasVerticalScroller = height > bounds.height
        autohidesScrollers = true
        documentView = content
    }

    required init?(coder: NSCoder) { nil }

    private static func line(_ row: TerminationConfirmation.Row, width: CGFloat) -> NSView {
        let icon = NSImageView()
        icon.image = NSImage(systemSymbolName: row.symbol, accessibilityDescription: nil)
        icon.contentTintColor = .secondaryLabelColor
        icon.symbolConfiguration = .init(pointSize: 14, weight: .regular)
        icon.setAccessibilityElement(false)
        icon.widthAnchor.constraint(equalToConstant: 22).isActive = true

        let labels = NSStackView()
        labels.orientation = .vertical
        labels.alignment = .leading
        labels.spacing = 1
        func add(_ value: String, secondary: Bool) {
            let label = NSTextField(wrappingLabelWithString: value)
            label.font = .systemFont(ofSize: secondary ? NSFont.smallSystemFontSize : NSFont.systemFontSize)
            label.textColor = secondary ? .secondaryLabelColor : .labelColor
            label.preferredMaxLayoutWidth = width - 30
            label.widthAnchor.constraint(equalToConstant: width - 30).isActive = true
            label.maximumNumberOfLines = secondary ? 0 : 2
            label.toolTip = value
            labels.addArrangedSubview(label)
        }
        add(row.title, secondary: false)
        if !row.statusParts.isEmpty {
            let font = NSFont.systemFont(ofSize: NSFont.smallSystemFontSize)
            // Prefer a line break between activities over splitting a short status.
            var lines = [String]()
            for part in row.statusParts {
                if let last = lines.last {
                    let joined = last + L10n.text("，") + part
                    if joined.size(withAttributes: [.font: font]).width <= width - 34 {
                        lines[lines.count - 1] = joined
                        continue
                    }
                }
                lines.append(part)
            }
            add(lines.joined(separator: "\n"), secondary: true)
        }
        let line = NSStackView(views: [icon, labels])
        line.alignment = .centerY
        line.spacing = 8
        return line
    }
}
