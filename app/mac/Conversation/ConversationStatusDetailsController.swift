import AppKit
import VeluneBindings

@MainActor struct ComposerButtonAction {
    let title: String
    let feedback: ReloadFeedback?
    let perform: () -> Void

    init(title: String, feedback: ReloadFeedback? = nil, perform: @escaping () -> Void) {
        self.title = title
        self.feedback = feedback
        self.perform = perform
    }
}

@MainActor final class ConversationStatusDetailsController: NSViewController {
    private final class Document: NSView {
        override var isFlipped: Bool { true }
    }

    private struct Line: Equatable {
        let title: String
        var emphasis = false
        var supporting = false
        var copyText: String?
        var group: QuotaGroupDisplay?
        var toolTip: String?
        var providerID: String?
        var metric: QuotaMetric?
        var entitlementID: String?
        var accountID: String?
        var cache: PromptCache?

        func isSameRow(as other: Line) -> Bool {
            if cache != nil && other.cache != nil { return true }
            guard let accountID else { return self == other }
            return accountID == other.accountID && providerID == other.providerID && (group != nil) == (other.group != nil)
                && metric == other.metric && entitlementID == other.entitlementID
        }
    }

    private struct RenderedLine {
        var line: Line
        let view: NSView
        let update: (Line) -> Void
    }

    enum Section { case conversation, quota }
    private let section: Section
    private let actions: [ComposerButtonAction]
    private let sendAction: ComposerButtonAction?
    private weak var device: DeviceStore?
    private let openProvider: ((String, QuotaMetric?) -> Void)?
    private let scroll = NSScrollView()
    private let body = NSStackView()
    private var rows: [RenderedLine] = []
    private var accountReports: [String: ProviderAccountReport] = [:]
    private var cacheClock: Task<Void, Never>?

    override func viewDidAppear() {
        super.viewDidAppear()
        cacheClock?.cancel()
        cacheClock = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                self?.refreshCacheCountdown()
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        cacheClock?.cancel()
        cacheClock = nil
    }

    private func refreshCacheCountdown() {
        guard let index = rows.firstIndex(where: { $0.line.cache != nil }),
              let cache = rows[index].line.cache else { return }
        let line = cacheLine(cache)
        if rows[index].line != line {
            rows[index].update(line)
            rows[index].line = line
        }
    }

    private func cacheLine(_ cache: PromptCache) -> Line {
        .init(title: L10n.text("提示缓存") + "  " + cache.countdown(), cache: cache)
    }

    init(section: Section, actions: [ComposerButtonAction] = [], sendAction: ComposerButtonAction? = nil,
         device: DeviceStore? = nil,
         openProvider: ((String, QuotaMetric?) -> Void)? = nil) {
        self.section = section
        self.actions = actions
        self.sendAction = sendAction
        self.device = device
        self.openProvider = openProvider
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let label = NSTextField(labelWithString: section == .quota ? L10n.text("账户与额度") : L10n.text("会话状态"))
        label.font = AppearancePreferences.shared.values.uiFont(size: 14, weight: .semibold)
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        let document = Document()
        document.translatesAutoresizingMaskIntoConstraints = false
        body.translatesAutoresizingMaskIntoConstraints = false
        body.orientation = .vertical
        body.alignment = .leading
        body.spacing = 5
        document.addSubview(body)
        scroll.documentView = document
        NSLayoutConstraint.activate([
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
            body.leadingAnchor.constraint(equalTo: document.leadingAnchor),
            body.trailingAnchor.constraint(equalTo: document.trailingAnchor, constant: -6),
            body.topAnchor.constraint(equalTo: document.topAnchor),
            body.bottomAnchor.constraint(equalTo: document.bottomAnchor)
        ])
        let buttons = actions.map { item -> ToolButton in
            let button = ToolButton(item.title, perform: item.perform)
            if let feedback = item.feedback { button.observeFeedback(feedback) }
            return button
        }
        let footer = NSStackView(views: buttons.map { $0 as NSView } + [NSView()])
        footer.orientation = .horizontal
        footer.spacing = 8
        let header: NSView = sendAction.map {
            ToolUI.row(label, NSView(), ToolButton($0.title, perform: $0.perform))
        } ?? label
        let stack = NSStackView.executionPopoverStack([header, scroll, footer])
        for row in [header, scroll, footer] {
            NSLayoutConstraint.activate([
                row.leadingAnchor.constraint(equalTo: stack.leadingAnchor, constant: stack.edgeInsets.left),
                row.trailingAnchor.constraint(equalTo: stack.trailingAnchor, constant: -stack.edgeInsets.right)
            ])
        }
        view = stack
        footer.isHidden = actions.isEmpty
    }

    /// Size once at presentation. Live usage updates should not move the actions under the pointer.
    func initialPopoverSize() -> NSSize {
        let maximum = NSSize(width: 400, height: 390)
        view.setFrameSize(maximum)
        view.layoutSubtreeIfNeeded()
        let chrome = maximum.height - scroll.contentSize.height
        let content = ceil(body.fittingSize.height) + 4
        return NSSize(width: maximum.width, height: min(maximum.height, chrome + max(80, content)))
    }

    func update(status: ConversationStatus, accounts: [ComposerQuotaEntry], branch: String?, display: UsageDisplay,
                quotaDisplay: UsageDisplay, quotaProblem: String?) {
        loadViewIfNeeded()
        let updated = statusLines(status, branch: branch, display: display) + quotaLines(accounts, display: quotaDisplay, problem: quotaProblem)
        let entitlementIDs = Set(updated.compactMap(\.entitlementID))
        accountReports = accountReports.filter { entitlementIDs.contains($0.key) }
        for report in accountReports.values { report.updateIdentity() }
        guard rows.map(\.line) != updated else { return }
        let origin = scroll.contentView.bounds.origin
        let responder = body.window?.firstResponder as? NSView
        var unused = rows
        rows = updated.map { line in
            guard let index = unused.firstIndex(where: { $0.line.isSameRow(as: line) }) else { return makeRow(line) }
            var row = unused.remove(at: index)
            if row.line != line { row.update(line) }
            row.line = line
            return row
        }
        for row in unused { row.view.removeFromSuperview() }
        for (index, row) in rows.enumerated() {
            if body.arrangedSubviews.indices.contains(index), body.arrangedSubviews[index] === row.view { continue }
            if row.view.superview === body {
                body.removeArrangedSubview(row.view)
                body.insertArrangedSubview(row.view, at: index)
            } else {
                body.insertArrangedSubview(row.view, at: index)
                row.view.widthAnchor.constraint(equalTo: body.widthAnchor).isActive = true
            }
        }
        for (index, row) in rows.enumerated() {
            let beforeHeading = rows.indices.contains(index + 1) && rows[index + 1].line.emphasis
            body.setCustomSpacing(beforeHeading ? 13 : row.line.emphasis ? 3 : body.spacing, after: row.view)
        }
        if let responder, let window = body.window, responder.window === window, window.firstResponder !== responder {
            window.makeFirstResponder(responder)
        }
        view.layoutSubtreeIfNeeded()
        scroll.contentView.scroll(to: scroll.contentView.constrainBoundsRect(
            NSRect(origin: origin, size: scroll.contentView.bounds.size)
        ).origin)
        scroll.reflectScrolledClipView(scroll.contentView)
    }

    private func makeRow(_ line: Line) -> RenderedLine {
        if let id = line.entitlementID {
            let region = NSView()
            let reveal = ToolButton(line.title) { [weak self, weak region] in
                guard let self, let region, let device else { return }
                let report = ProviderAccountReport(store: device, providerID: id, compact: true)
                accountReports[id] = report
                showAccountReport(report, in: region)
            }
            if let report = accountReports[id] { showAccountReport(report, in: region) }
            else { ToolUI.pin(ToolUI.row(reveal, NSView()), in: region) }
            return RenderedLine(line: line, view: region, update: { _ in })
        }
        if line.group != nil {
            let groupView = QuotaGroupView(fontSize: 12)
            let update: (Line) -> Void = { line in
                guard let group = line.group else { return }
                groupView.update(group)
            }
            update(line)
            return RenderedLine(line: line, view: groupView, update: update)
        }
        let label = NSTextField.executionDetail(line.title)
        label.isSelectable = !line.emphasis && line.copyText == nil
        label.textColor = line.supporting ? .secondaryLabelColor : .labelColor
        label.font = AppearancePreferences.shared.values.uiFont(size: line.supporting ? 11 : 12,
                                                                 weight: line.emphasis ? .semibold : .regular,
                                                                 digits: !line.emphasis)
        let row: NSView
        if let exact = line.copyText {
            let copy = ToolButton(L10n.text("复制")) {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(exact, forType: .string)
            }
            row = ToolUI.row(label, NSView(), copy)
        } else if let id = line.providerID {
            let action = line.metric.map { historyButton(id, metric: $0) } ??
                ToolButton(L10n.text("设置…")) { [weak self] in self?.openProvider?(id, nil) }
            row = ToolUI.row(label, NSView(), action)
        } else {
            row = label
        }
        label.toolTip = line.toolTip
        row.toolTip = line.toolTip
        return RenderedLine(line: line, view: row, update: {
            label.stringValue = $0.title
            label.toolTip = $0.toolTip
            row.toolTip = $0.toolTip
        })
    }

    private func statusLines(_ status: ConversationStatus, branch: String?, display: UsageDisplay) -> [Line] {
        var result: [Line] = []
        let usage = status.usage
        if let tokens = usage.contextTokens {
            result.append(.init(title: L10n.text("上下文"), emphasis: true))
            if let window = usage.contextWindow, let fraction = status.contextFraction {
                let count = display == .remaining ? window.subtractingClamped(tokens) : tokens
                let amount = "\(StatusFormat.short(count)) / \(StatusFormat.short(window)) tokens (\(StatusFormat.context(fraction, display, short: true)))"
                result.append(.init(title: display == .remaining ? L10n.text("剩余 {value}", amount) : L10n.text("已用 {value}", amount), copyText: String(tokens)))
            } else {
                result.append(.init(title: L10n.text("上下文已用 {value} tokens，模型窗口未知", StatusFormat.short(tokens)), copyText: String(tokens)))
            }
        }
        if let cache = usage.promptCache { result.append(cacheLine(cache)) }
        if let tokens = conversationTokenDisplay(usage: usage) {
            result.append(.init(title: L10n.text("累计 Token"), emphasis: true))
            result.append(.init(title: L10n.text(tokens.shown), copyText: tokens.exact))
        }
        if let directory = status.directory {
            result.append(.init(title: L10n.text("工作目录"), emphasis: true))
            result.append(.init(title: (directory as NSString).abbreviatingWithTildeInPath))
            if let branch { result.append(.init(title: L10n.text("分支 {value}", branch))) }
        }
        if let microUSD = usage.sessionCostMicroUsd {
            result.append(.init(title: usage.costComplete ? L10n.text("费用估算") : L10n.text("已知部分的费用估算"), emphasis: true))
            result.append(.init(title: StatusFormat.cost(microUSD)))
        }
        return result
    }

    private func quotaLines(_ accounts: [ComposerQuotaEntry], display: UsageDisplay, problem: String?) -> [Line] {
        var result: [Line] = []
        let diagnostic = problem.map { L10n.diagnostic($0) }
        if let diagnostic { result.append(.init(title: diagnostic, supporting: true)) }
        if accounts.isEmpty && problem == nil && section == .quota {
            result.append(.init(title: L10n.text("当前执行目标暂无额度数据。"), supporting: true))
        }
        for account in accounts {
            let provider = managedProvider(account)
            let identity = provider?.authentication.accountLabel.map { L10n.text("{0}（…{1}）", account.title, $0) } ?? account.title
            result.append(.init(title: identity, emphasis: true, toolTip: QuotaStatusText.detail(account.quota, problem: diagnostic),
                                providerID: provider?.id, accountID: account.id))
            if account.quota.available == false { result.append(.init(title: QuotaStatusText.limitedObservation, supporting: true)) }
            let windows = account.windows
            if !windows.isEmpty {
                // A refresh problem demotes every reading to the last observation.
                let group = QuotaPresentation.project(windows, limits: account.limits,
                    freshness: problem == nil ? account.quota.freshness : .stale,
                    recorded: account.isRecorded, display: display, showsModels: true)
                result.append(.init(title: "", group: group, providerID: provider?.id, accountID: account.id))
            }
            for balance in account.quota.balances {
                result.append(.init(title: QuotaPresentation.balanceName(balance) + "  " + balance.formatted,
                    providerID: provider?.id, metric: .balance(id: balance.id, unit: balance.unit), accountID: account.id))
            }
            if account.isRecorded {
                result.append(.init(title: L10n.text("会话记录中的限额"), supporting: true))
            } else if problem == nil, let status = QuotaStatusText.inline(account.quota) {
                result.append(.init(title: status, supporting: true))
            }
            if let credits = account.credits { result.append(.init(title: L10n.text("credits 余额 {value}", credits.text()))) }
            if let provider, provider.composition.authenticationSource == .codexOAuth, provider.authentication.configured {
                result.append(.init(title: L10n.text("查看重置权益"), entitlementID: provider.id, accountID: account.id))
            }
        }
        return result
    }

    private func historyButton(_ id: String, metric: QuotaMetric) -> ToolButton {
        let button = ToolButton(L10n.text("历史…")) { [weak self] in self?.openProvider?(id, metric) }
        button.controlSize = .small
        return button
    }

    private func showAccountReport(_ report: ProviderAccountReport, in region: NSView) {
        region.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(report.form, in: region)
    }

    private func managedProvider(_ entry: ComposerQuotaEntry) -> ProviderSummary? {
        guard openProvider != nil, case .provider = entry.origin, let device else { return nil }
        return device.providers.first { entry.id == "provider:\(device.gateway.id):\($0.id)" }
    }
}
