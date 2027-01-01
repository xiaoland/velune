import AppKit
import VeluneBindings

@MainActor final class StatusLineController {
    let view = NSStackView()
    private let details = NSPopover()
    private let quota = NSPopover()
    private var context: ComposerContext?
    private let quotaFeedback = ReloadFeedback()
    private var quotaObservation: Task<Void, Never>?
    private var request: ComposerQuotaRequest?
    private struct BranchKey: Equatable {
        let store: ObjectIdentifier
        let conversation: String?
        let directory: String?
        let turns: UInt32
    }
    private var branchKey: BranchKey?
    private var branchRead: UUID?
    private var branch: String?
    private var pins: [StatusLineItem: ComposerButton] = [:]
    private var orderedPins: [StatusLineItem] = []
    private var contextRing: ContextRing?
    private let warning = ComposerButton("")
    private var compact = false
    var chooseModel: (() -> Void)?

    init() {
        view.orientation = .horizontal
        view.alignment = .centerY
        view.spacing = 6
        view.detachesHiddenViews = true
        view.addArrangedSubview(warning)
        warning.isBordered = false
        warning.heightAnchor.constraint(greaterThanOrEqualToConstant: 22).isActive = true
        warning.setAccessibilityIdentifier("composer-quota-warning")
        warning.setContentHuggingPriority(.defaultHigh, for: .horizontal)
        warning.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
        warning.perform = { [weak self] in
            guard let self else { return }
            showQuota(from: warning)
        }
        warning.isHidden = true
        for popover in [details, quota] {
            popover.behavior = .semitransient
            popover.animates = false
        }
    }

    deinit { quotaObservation?.cancel() }

    func setCompact(_ value: Bool) {
        guard compact != value else { return }
        compact = value
        view.spacing = value ? 3 : 6
        render()
    }

    func update(_ input: ComposerContext, reset: Bool) {
        if reset {
            details.close()
            quota.close()
            quotaFeedback.reset()
            quotaObservation?.cancel()
            quotaObservation = nil
            request = nil
            branchKey = nil
            branchRead = nil
            branch = nil
        }
        let previousStore = context?.store
        context = input.editingTarget == nil ? input : nil
        guard let context else {
            quotaObservation?.cancel()
            quotaObservation = nil
            request = nil
            render()
            return
        }
        let next = context.composerQuotaRequest
        if request != next || previousStore !== context.store { observe(next, store: context.store, refresh: false) }
        let status = context.store.conversationStatus
        let key = BranchKey(store: ObjectIdentifier(context.store), conversation: status.conversationID,
                            directory: status.directory, turns: status.usage.endedTurns)
        if branchKey != key {
            if branchKey?.store != key.store || branchKey?.conversation != key.conversation || branchKey?.directory != key.directory {
                branch = nil
            }
            branchKey = key
            let read = UUID()
            branchRead = read
            if key.directory != nil {
                context.store.readWorkingBranch { [weak self] value in
                    guard let self, branchRead == read else { return }
                    branch = value
                    render()
                }
            }
        }
        render()
    }

    private func observe(_ next: ComposerQuotaRequest, store: ConversationStore, refresh: Bool) {
        if !refresh { quotaFeedback.reset() }
        request = next
        quotaObservation?.cancel()
        let feedback = refresh ? quotaFeedback : nil
        quotaObservation = Task { [weak store] in
            await store?.observeComposerQuota(next, refresh: refresh, feedback: feedback)
        }
    }

    private func retry() {
        guard let context, quotaFeedback.phase != .reading else { return }
        quotaFeedback.begin()
        observe(context.composerQuotaRequest, store: context.store, refresh: true)
    }

    private func render() {
        guard let context else {
            view.isHidden = true
            return
        }
        let status = context.store.conversationStatus
        let device = context.store.device
        let accounts = context.composerAccountQuotas
        let problem = context.composerQuotaError
        let pinsToShow = device.statusLine.filter {
            $0 == .rateLimits ? !accounts.isEmpty || problem != nil : status.has($0)
        }
        if orderedPins != pinsToShow {
            for item in orderedPins {
                guard let button = pins[item] else { continue }
                view.removeArrangedSubview(button)
                button.removeFromSuperview()
            }
            orderedPins = pinsToShow
            for (index, pin) in pinsToShow.enumerated() { view.insertArrangedSubview(button(for: pin), at: index) }
        }
        let appearance = AppearancePreferences.shared.values
        for item in pinsToShow {
            let label = StatusLineValue(item: item, status: status, branch: branch, accounts: accounts,
                                        problem: problem, display: device.contextUsageDisplay, quotaDisplay: device.usageDisplay)
            let button = button(for: item)
            button.font = appearance.uiFont(size: compact ? 10 : 11, digits: true)
            if item == .contextUsage {
                let ring = label.contextProgress.map { ContextRing(progress: $0, scale: appearance.uiScale) }
                if ring != contextRing {
                    contextRing = ring
                    button.image = ring?.image()
                    button.imagePosition = ring == nil ? .noImage : .imageLeading
                }
            }
            button.contentTintColor = label.tint
            button.update(title: compact ? label.short : label.title, help: label.detail)
            button.setAccessibilityLabel(label.name)
            button.setAccessibilityValue(label.detail)
        }
        let notice = ComposerQuotaNotice(accounts: accounts, problem: problem)
        warning.font = appearance.uiFont(size: compact ? 10 : 11, weight: .semibold)
        warning.contentTintColor = notice?.isUrgent == true ? .systemRed : .systemOrange
        warning.update(title: compact ? "" : notice?.title ?? "", visible: notice != nil, help: notice?.detail)
        warning.imagePosition = compact ? .imageOnly : .imageLeading
        warning.image = notice.map { NSImage(systemSymbolName: $0.symbol, accessibilityDescription: nil) } ?? nil
        warning.setAccessibilityLabel(notice?.title ?? L10n.text("额度"))
        warning.setAccessibilityValue(notice?.detail)
        view.isHidden = pinsToShow.isEmpty && notice == nil
        if let controller = details.contentViewController as? ConversationStatusDetailsController, details.isShown {
            controller.update(status: status, accounts: accounts, branch: branch, display: device.contextUsageDisplay,
                              quotaDisplay: device.usageDisplay, quotaProblem: problem)
        }
        if let controller = quota.contentViewController as? ConversationStatusDetailsController, quota.isShown {
            controller.update(status: .init(), accounts: accounts, branch: nil, display: device.contextUsageDisplay,
                              quotaDisplay: device.usageDisplay, quotaProblem: problem)
        }
    }

    private func button(for item: StatusLineItem) -> ComposerButton {
        if let button = pins[item] { return button }
        let button = ComposerButton("")
        button.isBordered = false
        if item == .workingDirectory {
            button.image = NSImage(systemSymbolName: "folder", accessibilityDescription: nil)
            button.imagePosition = .imageLeading
        }
        button.cell?.lineBreakMode = .byTruncatingMiddle
        button.setContentHuggingPriority(.defaultHigh, for: .horizontal)
        button.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        button.heightAnchor.constraint(greaterThanOrEqualToConstant: 22).isActive = true
        let minimumWidth = button.widthAnchor.constraint(greaterThanOrEqualToConstant: 22)
        minimumWidth.priority = .defaultHigh
        minimumWidth.isActive = true
        button.setAccessibilityIdentifier("composer-status-\(item)")
        button.perform = { [weak self, weak button] in
            guard let self, let button else { return }
            if item == .rateLimits { showQuota(from: button) }
            else { showDetails(from: button) }
        }
        pins[item] = button
        return button
    }

    private func showDetails(from source: NSButton) {
        guard let context else { return }
        if details.isShown { details.close(); return }
        quota.close()
        let device = context.store.device
        var actions: [ComposerButtonAction] = []
        if context.showsAccountQuota {
            actions.append(ComposerButtonAction(title: L10n.text("账户与额度…")) { [weak self, weak source] in
                guard let source else { return }
                self?.showQuota(from: source)
            })
        }
        actions.append(ComposerButtonAction(title: L10n.text("自定义状态栏…")) { AuxiliaryWindows.shared.showStatusLineSettings() })
        let controller = ConversationStatusDetailsController(section: .conversation, actions: actions)
        controller.update(status: context.store.conversationStatus, accounts: context.composerAccountQuotas,
                          branch: branch, display: device.contextUsageDisplay, quotaDisplay: device.usageDisplay,
                          quotaProblem: context.composerQuotaError)
        show(details, controller: controller, from: source)
    }

    func showQuota(from source: NSButton) {
        guard let context, context.showsAccountQuota else { return }
        if quota.isShown { quota.close(); return }
        details.close()
        let device = context.store.device
        let actions = [
            ComposerButtonAction(title: L10n.text("重新读取额度"), feedback: quotaFeedback) { [weak self] in self?.retry() },
            ComposerButtonAction(title: L10n.text("选择模型…")) { [weak self] in
                self?.quota.close()
                self?.chooseModel?()
            }
        ]
        var sendAction: ComposerButtonAction?
        let submission = context.submission(for: .menu)
        if context.offersDailyException, submission.canSubmitDraft {
            let title = submission.action == .queue ? L10n.text("忽略每日上限并排队") : L10n.text("忽略每日上限并发送")
            sendAction = ComposerButtonAction(title: title) { [weak self] in
                self?.quota.close()
                self?.context?.send(ignoreDailyLimit: true)
            }
        }
        let controller = ConversationStatusDetailsController(section: .quota, actions: actions, sendAction: sendAction, device: device) { [weak self, weak device] id, metric in
            guard let device else { return }
            self?.quota.close()
            AuxiliaryWindows.shared.showProviderSettings(device: device, id: id, metric: metric)
        }
        controller.update(status: .init(), accounts: context.composerAccountQuotas, branch: nil,
                          display: device.contextUsageDisplay, quotaDisplay: device.usageDisplay,
                          quotaProblem: context.composerQuotaError)
        show(quota, controller: controller, from: source)
    }

    private func show(_ popover: NSPopover, controller: ConversationStatusDetailsController, from source: NSButton) {
        popover.contentViewController = controller
        popover.contentSize = controller.initialPopoverSize()
        guard source.window?.isVisible == true, NSApp.activationPolicy() != .prohibited else { return }
        popover.show(relativeTo: source.bounds, of: source, preferredEdge: .maxY)
    }

#if VELUNE_DEV_CHECKS
    var checkDetails: ConversationStatusDetailsController? { details.contentViewController as? ConversationStatusDetailsController }
    var checkQuota: NSViewController? { quota.contentViewController }
#endif
}

private struct ContextRing: Equatable {
    let progress: Double
    let scale: CGFloat

    func image() -> NSImage {
        let size = NSSize(width: 14 * scale, height: 14 * scale)
        let image = NSImage(size: size, flipped: false) { rect in
            let track = NSBezierPath(ovalIn: rect.insetBy(dx: scale, dy: scale))
            track.lineWidth = 2 * scale
            NSColor.black.withAlphaComponent(0.25).setStroke()
            track.stroke()
            guard progress > 0 else { return true }
            NSColor.black.setStroke()
            if progress == 1 {
                track.stroke()
            } else {
                let arc = NSBezierPath()
                arc.appendArc(withCenter: NSPoint(x: rect.midX, y: rect.midY), radius: 6 * scale,
                              startAngle: 90, endAngle: 90 - 360 * progress, clockwise: true)
                arc.lineWidth = track.lineWidth
                arc.lineCapStyle = .round
                arc.stroke()
            }
            return true
        }
        image.isTemplate = true
        return image
    }
}

private struct StatusLineValue {
    let name: String
    let title: String
    let short: String
    let detail: String
    private(set) var tint = NSColor.secondaryLabelColor
    private(set) var contextProgress: Double?

    init(item: StatusLineItem, status: ConversationStatus, branch: String?, accounts: [ComposerQuotaEntry],
         problem: String?, display: UsageDisplay, quotaDisplay: UsageDisplay) {
        switch item {
        case .contextUsage:
            name = L10n.text("上下文")
            let tokens = StatusFormat.short(status.usage.contextTokens ?? 0)
            if let fraction = status.contextFraction, let window = status.usage.contextWindow {
                contextProgress = display == .remaining ? 1 - fraction : fraction
                if fraction >= 0.9 { tint = .systemRed }
                else if fraction >= 0.75 { tint = .systemOrange }
                title = StatusFormat.context(fraction, display)
                short = StatusFormat.context(fraction, display, short: true)
                let shown = display == .remaining ? StatusFormat.short(window.subtractingClamped(status.usage.contextTokens ?? 0)) : tokens
                let amount = "\(shown) / \(StatusFormat.short(window)) tokens (\(short))"
                detail = display == .remaining ? L10n.text("上下文剩余 {value}", amount) : L10n.text("上下文已用 {value}", amount)
            } else {
                title = name + " " + tokens
                short = tokens
                detail = L10n.text("上下文已用 {value} tokens，模型窗口未知", tokens)
            }
        case .sessionTokens:
            name = L10n.text("本会话累计")
            short = StatusFormat.short(status.usage.sessionTokens ?? 0)
            let shown = conversationTokenDisplay(usage: status.usage).map { L10n.text($0.shown) } ?? short
            title = "∑ " + (status.usage.cacheReadComplete ? short : shown)
            detail = name + " " + shown
        case .workingDirectory:
            name = L10n.text("工作目录")
            let path = status.directory ?? ""
            let folder = path == "/" ? L10n.text("根目录") : URL(fileURLWithPath: path).lastPathComponent
            short = branch ?? folder
            title = branch.map { folder + L10n.text("，") + $0 } ?? folder
            detail = [path, branch].compactMap { $0 }.joined(separator: "\n")
        case .rateLimits:
            name = L10n.text("账户额度")
            let values = accounts.map { account -> String in
                let group = QuotaPresentation.project(account.observation.windows, limits: account.limits,
                                                      freshness: account.quota.freshness, recorded: account.isRecorded,
                                                      display: quotaDisplay)
                let windows = group.windows.map { L10n.text($0.period) + " " + L10n.text($0.value) }
                let credits = account.credits.map { [L10n.text("credits {value}", $0.text())] } ?? []
                let balances = account.quota.balances.map { QuotaPresentation.balanceName($0) + " " + $0.formatted }
                return ([account.title] + windows + credits + balances).joined(separator: L10n.text("，"))
            }
            short = problem == nil ? L10n.text("额度") : L10n.text("额度异常")
            title = problem == nil ? values.joined(separator: L10n.text("；")) : L10n.text("额度读取失败")
            detail = problem ?? title
        case .sessionCost:
            name = L10n.text("费用估算")
            short = StatusFormat.cost(status.usage.sessionCostMicroUsd ?? 0)
            title = status.usage.costComplete ? short : L10n.text("已知 {value}", short)
            detail = name + " " + title
        }
    }
}

private struct ComposerQuotaNotice {
    let title: String
    let detail: String
    let symbol: String
    let isUrgent: Bool

    init?(accounts: [ComposerQuotaEntry], problem: String?) {
        if let failure = problem ?? accounts.first(where: { !$0.isRecorded && $0.quota.freshness != .unsupported && $0.quota.problem != nil })?.quota.problem {
            title = L10n.text("额度读取失败")
            detail = L10n.diagnostic(failure) + "\n" + L10n.text("点按查看额度并重试")
            symbol = "exclamationmark.triangle.fill"
            isUrgent = false
            return
        }
        // The core decides which window is the tightest and whether it is at its limit or near it.
        let risks = accounts.filter { !$0.isRecorded }.compactMap { account -> (ComposerQuotaEntry, QuotaWindowDisplay)? in
            let group = QuotaPresentation.project(account.observation.windows, limits: account.limits,
                                                  freshness: account.quota.freshness, display: .used)
            guard let index = group.tightest else { return nil }
            let window = group.windows[Int(index)]
            return window.tone == .near || window.tone == .limit ? (account, window) : nil
        }
        guard let risk = risks.first(where: { $0.1.tone == .limit }) ?? risks.first else { return nil }
        isUrgent = risk.1.tone == .limit
        title = risk.1.status.map { L10n.text($0) } ?? L10n.text("额度接近上限")
        let reasons = risk.1.notes.map { QuotaTimeFormat.text($0) }
        var detailLines = [risk.0.title + L10n.text("，") + L10n.text(risk.1.period), title] + reasons
        if let reset = risk.1.reset { detailLines.append(QuotaTimeFormat.text(reset)) }
        detailLines.append(L10n.text("点按查看额度或更换模型"))
        detail = detailLines.joined(separator: "\n")
        symbol = isUrgent ? "exclamationmark.octagon.fill" : "exclamationmark.triangle.fill"
    }
}
