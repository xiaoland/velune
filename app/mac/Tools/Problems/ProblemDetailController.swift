import AppKit
import VeluneBindings

@MainActor final class ProblemDetailController: NSViewController {
    private let entry: MergedProblem
    private let onClose: (() -> Void)?
    private let pasteboard: NSPasteboard
    private let cageRecoveryFeedback = ReloadFeedback()
    private let cageRecoveryFailure = ToolUI.label(secondary: true, lines: 0)
    private var observation: ToolObservation?
    private var problem: AppProblem { entry.problem }
    private let isLog: Bool
    private var appearance: AppearanceValues { AppearancePreferences.shared.values }
    private weak var contentScroll: NSScrollView?

    init(entry: MergedProblem, onClose: (() -> Void)? = nil, pasteboard: NSPasteboard = .general) {
        self.entry = entry
        let prefix = entry.problem.localizedDetail.prefix(121)
        isLog = prefix.count > 120 || prefix.contains(where: \.isNewline)
        self.onClose = onClose
        self.pasteboard = pasteboard
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        let header = makeHeader()
        let body = makeBody()
        let content = ToolUI.column([header, body], spacing: 12)
        ToolUI.width(header, in: content)
        ToolUI.width(body, in: content)
        for button in recoveryButtons() { content.addArrangedSubview(button) }
        cageRecoveryFailure.isHidden = true
        content.addArrangedSubview(cageRecoveryFailure)
        ToolUI.width(cageRecoveryFailure, in: content)
        let metadata = makeMetadata()
        content.addArrangedSubview(metadata)
        ToolUI.width(metadata, in: content)
        let scroll = ToolUI.scroll(content, inset: 16)
        contentScroll = scroll
        scroll.autohidesScrollers = true
        if isLog {
            // Give the log the remaining height. Scroll the whole document only if the
            // minimum log and the uncompressed fields cannot fit together.
            let fit = content.heightAnchor.constraint(equalTo: scroll.contentView.heightAnchor, constant: -32)
            fit.priority = .init(249)
            fit.isActive = true
        }
        let divider = NSBox()
        divider.boxType = .separator
        let footer = NSView()
        ToolUI.pin(makeActions(), in: footer, inset: 12)
        let stack = ToolUI.column([scroll, divider, footer], spacing: 0)
        for child in [scroll, divider, footer] { ToolUI.width(child, in: stack) }
        ToolUI.pin(stack, in: view)
    }

    // The core picks the actions; the problem window offers those it can perform without the original call site.
    private func recoveryButtons() -> [NSButton] {
        guard problem.isOpen, let recovery = problem.userFacing?.recovery else { return [] }
        let store = entry.store
        let listRead = problem.activityKey.map { $0.hasPrefix("history:") || $0.hasPrefix("executable:") || $0.hasSuffix(":configuration-list") } ?? false
        var buttons: [NSButton] = []
        var refresh = false
        var conversations: Set<String> = []
        for action in recovery {
            switch action {
            case .retry where listRead, .refresh, .reconnect:
                refresh = true
            case .retry, .copyDiagnostics:
                break
            case .openSettings(let target):
                if problem.phase == "cage_environment", problem.code == "share.unmounted" {
                    buttons.append(cageRecoveryButton(environmentID: target))
                } else if let button = settingsAction(runtimeID: target, signIn: false) {
                    buttons.append(button)
                }
            case .signIn(let target):
                if let button = settingsAction(runtimeID: target, signIn: true) { buttons.append(button) }
            case .viewConversation(let id), .stopWork(let id):
                guard conversations.insert(id).inserted else { continue }
                buttons.append(ToolButton(L10n.text("查看会话")) { [weak self] in
                    store.showConversation(id)
                    self?.onClose?()
                })
            }
        }
        if refresh {
            let button = ToolButton(listRead ? L10n.text("重新读取会话列表") : L10n.text("刷新")) {
                store.retryConfiguration(feedback: store.problemRefreshFeedback)
            }
            button.observeFeedback(store.problemRefreshFeedback)
            let changes = ToolObservation { [weak button, weak store] in
                guard let button, let store else { return }
                button.isEnabled = !store.isShuttingDown && store.transport != nil
            }
            changes.watch(store)
            button.isEnabled = !store.isShuttingDown && store.transport != nil
            observation = changes
            buttons.append(button)
        }
        return buttons
    }

    private func cageRecoveryButton(environmentID: String) -> NSButton {
        let title = L10n.text("重新连接 Cage 共享")
        let button = ToolButton(title) { [weak self] in
            guard let self else { return }
            let store = self.entry.store
            ToolUI.confirm(in: self.view.window, title: title,
                           detail: L10n.text("Cage 的下载共享已断开。重新连接需要重启 Cage，会中断正在运行的会话。"),
                           action: L10n.text("重启 Cage"), destructive: true) { [weak self] in
                guard let self, cageRecoveryFeedback.phase != .reading else { return }
                cageRecoveryFailure.isHidden = true
                cageRecoveryFeedback.begin()
                store.catalogOperation(.write, source: "重新连接 Cage 共享", operation: {
                    try $0.controlAgentRuntime(runtimeId: environmentID, action: .restart)
                }) { [weak self] result in
                    switch result {
                    case .success(let report):
                        store.applyProbeReport(report)
                        self?.cageRecoveryFeedback.finish(succeeded: true)
                    case .failure(let error):
                        store.recordProblem(error, source: title)
                        self?.cageRecoveryFailure.stringValue = AppProblem.failure(error, source: title).localizedDetail
                        self?.cageRecoveryFailure.isHidden = false
                        self?.cageRecoveryFeedback.finish(succeeded: false)
                    }
                }
            }
        }
        button.observeFeedback(cageRecoveryFeedback)
        button.setAccessibilityIdentifier("cage-share-reconnect")
        return button
    }

    private func settingsAction(runtimeID id: String, signIn: Bool) -> NSButton? {
        let store = entry.store
        guard let runtime = store.runtimeInstances.first(where: { $0.id == id }) else { return nil }
        let health = store.historyFailures.first { $0.runtimeId == id && $0.health != nil }?.health ?? store.executableHealth[id]
        let field = health?.redetectField.flatMap { field in
            store.runtimeTypes.first { $0.id == runtime.typeId }?.fields.contains {
                $0.key == field.settingKey && $0.executableDiscovery != nil
            } == true ? field : nil
        }
        let account = runtime.settings["cohubAgentOf"] ?? runtime.id
        let label = signIn ? L10n.text("登录") : field != nil ? L10n.text("打开设置并重新检测") : L10n.text("打开设置")
        let button = ToolButton(label) { [weak self] in
            guard let self else { return }
            AuxiliaryWindows.shared.showExecutableSettings(peer: store.peerID, id: account, field: field, signIn: signIn)
            self.onClose?()
        }
        button.setAccessibilityIdentifier("history-open-and-redetect-\(id)")
        return button
    }

    func initialHeight() -> CGFloat {
        view.layoutSubtreeIfNeeded()
        guard !isLog, let scroll = contentScroll, let document = scroll.documentView else { return view.bounds.height }
        let unused = max(0, scroll.contentSize.height - document.frame.height)
        return ceil(view.bounds.height - unused)
    }

    private func makeHeader() -> NSView {
        let recovered = !problem.isOpen
        let icon = NSImageView()
        let symbol = recovered ? "checkmark.circle.fill" : "exclamationmark.triangle.fill"
        icon.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 16, weight: .regular))
        icon.contentTintColor = recovered ? .systemGreen : .systemOrange
        icon.setAccessibilityElement(false)
        icon.setContentCompressionResistancePriority(.required, for: .horizontal)
        icon.setContentHuggingPriority(.required, for: .horizontal)
        let title = ToolUI.label(problem.headline, lines: 0)
        title.font = appearance.uiFont(size: 13, weight: .semibold)
        title.setAccessibilityRole(.init(rawValue: "AXHeading"))
        let labels = ToolUI.column([title], spacing: 3)
        ToolUI.width(title, in: labels)
        if !entry.device.isEmpty {
            let device = ToolUI.label(entry.device, secondary: true, lines: 0)
            device.font = appearance.uiFont(size: 12)
            device.isSelectable = true
            labels.addArrangedSubview(device)
            ToolUI.width(device, in: labels)
        }
        let state = ToolUI.label(recovered ? L10n.text("已恢复") : L10n.text("未恢复"), secondary: true)
        state.font = appearance.uiFont(size: 12)
        state.setContentCompressionResistancePriority(.required, for: .horizontal)
        state.setContentHuggingPriority(.required, for: .horizontal)
        let row = ToolUI.row(icon, labels, NSView(), state, spacing: 10)
        if onClose == nil {
            let open = WorkspaceActionButton(symbol: "macwindow", label: L10n.text("在独立窗口中打开"))
            open.perform = { [entry] in ProblemDetailWindows.shared.present(entry) }
            row.addArrangedSubview(open)
        }
        row.alignment = .top
        return row
    }

    private func makeBody() -> NSView {
        guard let explanation = problem.explanation else { return makeDetail() }
        let message = ToolUI.label(explanation, lines: 0)
        message.font = appearance.uiFont(size: 13)
        message.isSelectable = true
        let caption = ToolUI.label(L10n.text("诊断详情"), secondary: true)
        caption.font = appearance.uiFont(size: 12, weight: .medium)
        let detail = makeDetail()
        let column = ToolUI.column([message, caption, detail], spacing: 6)
        column.setCustomSpacing(12, after: message)
        for child in [message, caption, detail] { ToolUI.width(child, in: column) }
        return column
    }

    private func makeDetail() -> NSView {
        if !isLog {
            let message = ToolUI.label(problem.localizedDetail, lines: 0)
            message.font = appearance.uiFont(size: 13)
            message.isSelectable = true
            return message
        }
        let log = ToolUI.text(problem.localizedDetail, monospaced: true)
        log.font = appearance.uiFont(size: 12, monospaced: true)
        log.setAccessibilityLabel(L10n.text("诊断详情"))
        let box = log.scrollHost()
        box.heightAnchor.constraint(greaterThanOrEqualToConstant: 68).isActive = true
        return box
    }

    private func makeMetadata() -> NSGridView {
        var rows: [(String, NSView)] = []
        var actions: [NSView] = []
        func identifier(_ name: String, value id: String, action: String, hint: String) {
            let number = ToolUI.label(id, lines: 0)
            number.isSelectable = true
            number.font = appearance.uiFont(size: 12, monospaced: true)
            number.lineBreakMode = .byCharWrapping
            let copy = ProblemCopyButton(action, pasteboard: pasteboard, iconOnly: true) { id }
            number.setAccessibilityLabel(name)
            number.toolTip = hint
            number.setAccessibilityHelp(hint)
            copy.setAccessibilityHelp(hint)
            rows.append((name, number))
            actions.append(copy)
        }
        identifier(L10n.text("问题编号"), value: problem.id, action: L10n.text("复制问题编号"),
                   hint: L10n.text("标识本机的这条问题记录。"))
        if let id = problem.operationID, !id.isEmpty {
            identifier(L10n.text("操作编号"), value: id, action: L10n.text("复制操作编号"),
                       hint: L10n.text("用于在日志中查找这次操作。"))
        }
        func field(_ name: String, _ text: String?) {
            guard let text, !text.isEmpty else { return }
            let value = ToolUI.label(text, lines: 0)
            value.font = appearance.uiFont(size: 12)
            value.isSelectable = true
            rows.append((name, value))
            actions.append(NSGridCell.emptyContentView)
        }
        field(L10n.text("时间"), problem.occurredAt.formatted(date: .numeric, time: .standard))
        if problem.occurrences > 1 {
            field(L10n.text("末次发生"), problem.lastOccurredAt?.formatted(date: .numeric, time: .standard))
            field(L10n.text("发生次数"), String(problem.occurrences))
        }
        field(L10n.text("来源"), problem.subject)
        field(problem.status == .superseded ? L10n.text("结束时间") : L10n.text("恢复时间"), problem.resolvedAt?.formatted(date: .numeric, time: .standard))
        field(L10n.text("类别"), problem.failureClass.map { String(describing: $0) })
        field(L10n.text("代码"), problem.code)
        field(L10n.text("阶段"), problem.phase)
        let grid = ToolUI.form(rows, labelFont: appearance.uiFont(size: 12))
        let copyColumn = grid.addColumn(with: actions)
        copyColumn.width = 22
        copyColumn.xPlacement = .fill
        grid.column(at: 0).xPlacement = .leading
        grid.columnSpacing = 10
        grid.rowSpacing = 4
        return grid
    }

    private func makeActions() -> NSView {
        let copy = ProblemCopyButton(L10n.text("复制诊断"), pasteboard: pasteboard) { [entry] in entry.diagnosticText }
        let clear = ToolButton(L10n.text("清除此记录")) { [weak self] in
            guard let self else { return }
            if problem.coreFailure != nil { entry.store.problemLog.clearProblem(problem) }
            else if entry.store.problemLog.operationNotice?.id == problem.id { entry.store.problemLog.clearNotice() }
            onClose?()
        }
        clear.hasDestructiveAction = true
        clear.isHidden = problem.coreFailure == nil && entry.store.problemLog.operationNotice?.id != problem.id
        clear.controlSize = .small
        let footer = ToolUI.row(copy, NSView(), clear)
        if let onClose {
            let close = ToolButton(L10n.text("关闭"), key: "\u{1b}", perform: onClose)
            close.controlSize = .small
            footer.addArrangedSubview(close)
        }
        return footer
    }
}

@MainActor private final class ProblemCopyButton: NSButton {
    private let write: () -> Bool
    private let label: String
    private var reset: DispatchWorkItem?

    init(_ label: String, pasteboard: NSPasteboard, iconOnly: Bool = false, text: @escaping () -> String) {
        self.label = label
        write = {
            pasteboard.clearContents()
            return pasteboard.setString(text(), forType: .string)
        }
        super.init(frame: .zero)
        controlSize = .small
        target = self
        action = #selector(copyValue)
        if iconOnly {
            bezelStyle = .accessoryBarAction
            isBordered = false
            imagePosition = .imageOnly
            image = NSImage(systemSymbolName: "doc.on.doc", accessibilityDescription: nil)
            setAccessibilityLabel(label)
            toolTip = label
            heightAnchor.constraint(equalToConstant: 20).isActive = true
        } else {
            bezelStyle = .rounded
            title = L10n.text("已复制")
            let feedbackWidth = intrinsicContentSize.width
            title = label
            widthAnchor.constraint(equalToConstant: max(feedbackWidth, intrinsicContentSize.width)).isActive = true
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    // Borderless symbol buttons inherit glyph-specific insets. Keep the hit area fixed during feedback.
    override var alignmentRectInsets: NSEdgeInsets {
        imagePosition == .imageOnly ? NSEdgeInsets() : super.alignmentRectInsets
    }

    @objc private func copyValue() {
        reset?.cancel()
        let success = write()
        let feedback = success ? L10n.text("已复制") : L10n.text("未复制")
        if imagePosition == .imageOnly {
            image = NSImage(systemSymbolName: success ? "checkmark" : "xmark.circle", accessibilityDescription: nil)
            setAccessibilityValue(feedback)
            NSAccessibility.post(element: self, notification: .valueChanged)
        } else {
            title = feedback
        }
        let work = DispatchWorkItem { [weak self] in
            guard let self else { return }
            if imagePosition == .imageOnly {
                image = NSImage(systemSymbolName: "doc.on.doc", accessibilityDescription: nil)
                setAccessibilityValue(nil)
            } else {
                title = label
            }
        }
        reset = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5, execute: work)
    }
}
