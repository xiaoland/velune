import Combine
import UIKit

struct ComposerQuotaTarget: Equatable {
    let runtime: String
    let model: ModelSelection?
    let conversation: String?

    var context: ComposerQuotaContext {
        .init(runtimeId: runtime, selection: model, conversationId: conversation)
    }
}

struct ComposerQuotaSnapshot {
    let target: ComposerQuotaTarget
    let entries: [ComposerQuotaEntry]
    let display: UsageDisplay
}

@MainActor
final class ComposerDetails: UIViewController, UICollectionViewDelegate {
    enum Page { case status, quota, drafts }

    private let model: ConversationModel
    private let page: Page
    private var openDraftConversation: ((ComposerDraftEntry) -> Void)?
    private let list = WorkspacePanelList()
    private var observation: AnyCancellable?
    private var scheduled = false
    private var cacheClock: Task<Void, Never>?
    private var switching = false
    private var draftFailure = false

    private typealias Quota = ComposerQuotaReading<ComposerQuotaEntry>
    private weak var presentationHost: UIViewController?
    private var quota: Quota = .loading
    private var quotaDisplay: UsageDisplay = .used
    private var target: ComposerQuotaTarget?
    private var quotaTask: Task<Void, Never>?
    private var feedTask: Task<Void, Never>?
    private var quotaManual = false
    private var quotaCompleted = false
    #if DEBUG
    var quotaPreview: [ComposerQuotaEntry]?
    #endif

    static func present(_ page: Page, model: ConversationModel, from presenter: UIViewController, anchor: UIView? = nil, openDraftConversation: ((ComposerDraftEntry) -> Void)? = nil) {
        let details = ComposerDetails(page: page, model: model)
        details.openDraftConversation = openDraftConversation
        let navigation = UINavigationController(rootViewController: details)
        details.presentationHost = presenter
        if let anchor {
            navigation.modalPresentationStyle = .popover
            navigation.popoverPresentationController?.sourceView = anchor
            navigation.popoverPresentationController?.sourceRect = anchor.bounds
        } else {
            navigation.modalPresentationStyle = .formSheet
        }
        // Lay out at the available height once so the list can establish its
        // self-sized content before UIKit presents the navigation controller.
        let available = presenter.view.safeAreaLayoutGuide.layoutFrame.size
        navigation.view.frame = CGRect(origin: .zero, size: CGSize(width: min(460, available.width), height: available.height))
        navigation.view.layoutIfNeeded()
        details.updatePreferredContentSize()
        presenter.present(navigation, animated: true)
    }

    init(page: Page, model: ConversationModel) {
        self.page = page
        self.model = model
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = switch page {
        case .status: WorkspaceCommand.composerStatus.title
        case .quota: WorkspaceCommand.composerQuota.title
        case .drafts: WorkspaceCommand.retainedInputs.title
        }
        navigationItem.leftBarButtonItem = UIBarButtonItem.done(UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        view.backgroundColor = .systemBackground
        list.delegate = self
        list.onContentSizeChange = { [weak self] in self?.view.setNeedsLayout() }
        list.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(list)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            list.topAnchor.constraint(equalTo: area.topAnchor), list.bottomAnchor.constraint(equalTo: area.bottomAnchor),
            list.leadingAnchor.constraint(equalTo: area.leadingAnchor), list.trailingAnchor.constraint(equalTo: area.trailingAnchor)
        ])
        for (input, action) in [(UIKeyCommand.inputEscape, #selector(close)), (UIKeyCommand.inputUpArrow, #selector(previousRow)),
                                (UIKeyCommand.inputDownArrow, #selector(nextRow)), ("\r", #selector(chooseRow))] {
            addKeyCommand(UIKeyCommand(input: input, modifierFlags: [], action: action))
        }
        observation = model.objectWillChange.sink { [weak self] _ in
            guard let self, !scheduled else { return }
            scheduled = true
            DispatchQueue.main.async { [weak self] in
                self?.scheduled = false
                self?.refresh()
            }
        }
        refresh()
        if page == .quota { subscribeQuota() }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        updatePreferredContentSize()
    }

    private func updatePreferredContentSize() {
        guard let navigation = navigationController, navigation.topViewController === self,
              let host = navigation.presentingViewController ?? presentationHost,
              list.bounds.width > 0 else { return }
        let available = host.view.safeAreaLayoutGuide.layoutFrame.size
        let contentHeight = list.collectionViewLayout.collectionViewContentSize.height
        let chrome = max(view.safeAreaInsets.top, navigation.navigationBar.bounds.height) + view.safeAreaInsets.bottom
        guard contentHeight > 0, available.height > 0 else { return }
        let size = CGSize(width: min(460, available.width), height: min(available.height, ceil(contentHeight + chrome)))
        if navigation.preferredContentSize != size {
            navigation.preferredContentSize = size
        }
    }

    override var canBecomeFirstResponder: Bool { true }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        becomeFirstResponder()
        if page == .status {
            cacheClock?.cancel()
            cacheClock = Task { @MainActor [weak self] in
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(1))
                    guard !Task.isCancelled else { return }
                    if let self, model.snapshot?.usage.promptCache != nil { refresh() }
                }
            }
        }
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        cacheClock?.cancel()
        cacheClock = nil
    }

    @objc private func nextRow() { moveSelection(1) }
    @objc private func previousRow() { moveSelection(-1) }
    @objc private func chooseRow() {
        guard let path = list.indexPathsForSelectedItems?.first, collectionView(list, shouldSelectItemAt: path) else { return }
        collectionView(list, didSelectItemAt: path)
    }

    private func moveSelection(_ delta: Int) {
        let paths = (0..<list.numberOfSections).flatMap { section in
            (0..<list.numberOfItems(inSection: section)).map { IndexPath(item: $0, section: section) }
        }.filter { collectionView(list, shouldSelectItemAt: $0) }
        guard !paths.isEmpty else { return }
        let selected = list.indexPathsForSelectedItems?.first.flatMap { paths.firstIndex(of: $0) }
        let index = selected.map { ($0 + delta + paths.count) % paths.count } ?? (delta > 0 ? 0 : paths.count - 1)
        list.selectItem(at: paths[index], animated: false, scrollPosition: .centeredVertically)
    }

    @objc private func close() { dismiss(animated: true) }

    private func refresh() {
        let sections: [WorkspacePanelList.Section]
        switch page {
        case .status: sections = [.init(id: "status", rows: statusRows())]
        case .quota:
            #if DEBUG
            if let quotaPreview {
                quota = .entries(quotaPreview)
                applySections(quotaSections())
                return
            }
            #endif
            let next = model.composer.canReadQuota ? ComposerQuotaTarget(runtime: model.runtimeID,
                                                               model: model.composer.shownModel,
                                                               conversation: model.snapshot?.conversation.id) : nil
            if target != next {
                target = next
                quotaManual = false
                quotaCompleted = false
                if let cached = model.composer.quotaSnapshot, cached.target == next {
                    quota = .entries(cached.entries)
                    quotaDisplay = cached.display
                } else {
                    quota = .loading
                }
                readQuota()
            }
            if next == nil { quota = .unavailable }
            sections = quotaSections()
        case .drafts: sections = [.init(id: "drafts", rows: draftRows())]
        }
        applySections(sections)
    }

    private func applySections(_ sections: [WorkspacePanelList.Section]) {
        list.apply(sections) { [weak self] in
            guard let self else { return }
            list.setNeedsLayout()
            list.layoutIfNeeded()
            updatePreferredContentSize()
        }
    }

    private func statusRows() -> [WorkspacePanelList.Row] {
        let usage = model.snapshot?.usage
        var rows: [WorkspacePanelList.Row] = []
        if let text = model.composerSessionPhase {
            rows.append(.init(id: "phase", title: text, enabled: false))
        }
        if let value = usage?.contextTokens {
            let capacity = usage?.contextWindow.flatMap { $0 > 0 ? $0 : nil }
            let count = capacity.map { compactTokens(value: value) + " / " + compactTokens(value: $0) } ?? compactTokens(value: value)
            let percent = model.composerContextFraction.map { $0.formatted(.percent.precision(.fractionLength(0))) }
            let detail = [L10n.text("{value} Token", count), percent.map { L10n.text("已用 {value}", $0) }]
                .compactMap { $0 }.joined(separator: L10n.text("，"))
            rows.append(.init(id: "context", title: L10n.text("上下文用量"), detail: detail, enabled: false))
        } else {
            rows.append(.init(id: "context", title: L10n.text("尚无上下文用量记录"), enabled: false))
        }
        if let cache = usage?.promptCache {
            rows.append(.init(id: "promptCache", title: L10n.text("提示缓存"), detail: cache.countdown(), enabled: false))
        }
        if let usage, let total = conversationTokenDisplay(usage: usage) {
            rows.append(.init(id: "tokens", title: L10n.text("累计 Token"), detail: L10n.text(total.shown), enabled: false))
        }
        if let cost = usage?.sessionCostMicroUsd {
            let value = (Double(cost) / 1_000_000).formatted(.currency(code: "USD"))
            rows.append(.init(id: "cost", title: L10n.text("估算费用"), detail: value, enabled: false))
        }
        if model.composer.canReadQuota {
            rows.append(.init(id: "quota", title: WorkspaceCommand.composerQuota.title, disclosure: true))
        }
        return rows
    }

    private func draftRows() -> [WorkspacePanelList.Row] {
        let composer = model.composer
        if switching { return [.init(id: "loading", title: L10n.text("正在切换草稿…"), enabled: false)] }
        var rows: [WorkspacePanelList.Row] = []
        if draftFailure {
            rows.append(.init(id: "failure", title: L10n.text("切换草稿失败，当前草稿已保留。"), enabled: false))
        }
        if composer.hasInput {
            rows.append(.init(id: "new", title: L10n.text("新建草稿"), symbol: "square.and.pencil",
                              enabled: composer.canSwitchRetainedInput))
        }
        for row in composer.retainedInputs {
            let source = switch row.source {
            case .codex: L10n.text("来自 Codex 的草稿")
            case .retained: L10n.text("搁置草稿")
            case .submissionUnknown: L10n.text("发送结果未知")
            }
            let date = row.updatedAtUnixMs > 0 ? Date(timeIntervalSince1970: Double(row.updatedAtUnixMs) / 1000).formatted(date: .abbreviated, time: .shortened) : nil
            let detail = [source, date].compactMap { $0 }.joined(separator: L10n.text("，"))
            rows.append(.init(id: row.inputId, title: row.summary, detail: detail,
                              symbol: "doc.text", enabled: row.source == .codex || composer.canSwitchRetainedInput))
        }
        if composer.retainedInputs.isEmpty && !composer.hasInput {
            rows.append(.init(id: "empty", title: L10n.text("没有草稿"), enabled: false))
        }
        return rows
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        guard let id = list.item(at: indexPath) else { return false }
        switch page {
        case .status: return id == "quota"
        case .quota: return id == "retry"
        case .drafts:
            guard !switching else { return false }
            if id == "new" { return model.composer.canSwitchRetainedInput }
            guard let entry = model.composer.retainedInputs.first(where: { $0.inputId == id }) else { return false }
            return entry.source == .codex || model.composer.canSwitchRetainedInput
        }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: false)
        guard let id = list.item(at: indexPath) else { return }
        switch page {
        case .status:
            let details = ComposerDetails(page: .quota, model: model)
            details.presentationHost = presentationHost
            navigationController?.pushViewController(details, animated: true)
        case .quota: readQuota(force: true)
        case .drafts:
            if id == "new" { switchDraft(to: nil); return }
            guard let entry = model.composer.retainedInputs.first(where: { $0.inputId == id }) else { return }
            switch entry.action {
            case .openConversation:
                openDraftConversation?(entry)
                dismiss(animated: true)
            case .bindInput(let inputID): switchDraft(to: inputID)
            }
        }
    }

    private func switchDraft(to choice: String?) {
        switching = true
        draftFailure = false
        refresh()
        Task { [weak self, model] in
            let changed = await model.composer.switchInput(to: choice)
            guard let self else { return }
            switching = false
            draftFailure = !changed
            if changed { dismiss(animated: true) }
            else { refresh() }
        }
    }

    private func subscribeQuota() {
        feedTask = Task { [weak self, model] in
            do {
                var topics: [DataCursor] = [.init(topic: .providerQuota, cursor: 0), .init(topic: .providerAccount, cursor: 0)]
                var list: UInt64 = 0, composer: UInt64 = 0
                while !Task.isCancelled {
                    let cursors = topics, listCursor = list, composerCursor = composer
                    let notice = try await model.client.application(model.peer, operation: .configurationRead) {
                        try $0.awaitChangesWithData(list: listCursor, composer: composerCursor,
                                                    conversations: [], topics: cursors, waitMs: 2_500)
                    }
                    guard !Task.isCancelled, let self else { return }
                    list = notice.list
                    composer = notice.composer
                    let updated = topics.map { cursor in notice.topics.first { $0.topic == cursor.topic } ?? cursor }
                    if notice.list != listCursor || !zip(updated, topics).allSatisfy({ pair in pair.0.cursor == pair.1.cursor }) {
                        topics = updated
                        await quotaTask?.value
                        if !Task.isCancelled { readQuota(readPreference: notice.list != listCursor) }
                    }
                }
            } catch { /* Manual refresh remains available when the device has no live feed. */ }
        }
    }

    private func readQuota(force: Bool = false, readPreference: Bool = true) {
        if quotaManual { return }
        quotaTask?.cancel()
        guard let target else { quota = .unavailable; return }
        let previous = quota
        if force {
            quotaManual = true
            quotaCompleted = false
            quota = previous.refreshing(message: nil)
            refresh()
        }
        quotaTask = Task { [weak self, model] in
            let response: Result<[ComposerQuotaEntry], Error>
            var display: UsageDisplay?
            do {
                let (read, preference) = try await model.client.application(model.peer, operation: .configurationRead) {
                    application -> (Result<[ComposerQuotaEntry], Error>, UsageDisplay?) in
                    let configuration = readPreference ? try? application.configurationEditor().configuration : nil
                    let preference = configuration?.deviceUsageDisplay ?? configuration?.usageDisplay
                    return (Result { try application.composerQuota(context: target.context, refresh: force) }, preference)
                }
                response = read
                display = preference
            } catch {
                response = .failure(error)
            }
            let result: Quota
            switch response {
            case .success(let entries): result = .entries(entries)
            case .failure(let error):
                let issue = mobileError(error)
                result = previous.failed(issue, retainedMessage: L10n.text("{value} 上次观测已过期。", issue))
            }
            guard !Task.isCancelled, let self, self.target == target else { return }
            if let display { quotaDisplay = display }
            if case .success(let entries) = response {
                model.composer.quotaSnapshot = .init(target: target, entries: entries, display: quotaDisplay)
            }
            quota = result
            if force {
                quotaManual = false
                if case .entries(let entries, _, _) = result, !entries.contains(where: { $0.observation.refreshing || $0.credits?.refreshing == true }) {
                    quotaCompleted = true
                    Task { [weak self] in
                        try? await Task.sleep(for: .milliseconds(1200))
                        guard let self, quotaCompleted else { return }
                        quotaCompleted = false
                        refresh()
                    }
                }
            }
            refresh()
        }
    }

    private func quotaSections() -> [WorkspacePanelList.Section] {
        typealias Row = WorkspacePanelList.Row
        let unsupported = Row(id: "unsupported", title: L10n.text("执行端未提供此目标的账户与额度。"), enabled: false)
        var retry = Row(id: "retry", title: quotaCompleted ? L10n.text("已刷新") : L10n.text("重新读取"), symbol: "arrow.clockwise")
        let refreshing = quotaManual || quota.entries.contains { $0.observation.refreshing || $0.credits?.refreshing == true }
        retry.enabled = !refreshing
        retry.busy = refreshing
        switch quota {
        case .loading: return [.init(id: "state", rows: [.init(id: "loading", title: L10n.text("正在读取额度…"), enabled: false)])]
        case .unavailable: return [.init(id: "state", rows: [unsupported])]
        case .failure(let issue): return [.init(id: "state", rows: [.init(id: "failure", title: issue, enabled: false), retry])]
        case .entries(let entries, let message, let lastReading):
            if entries.isEmpty { return [.init(id: "state", rows: [unsupported, retry])] }
            var refreshable = false
            let sections = entries.map { entry in
                let index = entry.id
                let observation = entry.observation
                let source = L10n.text(quotaOriginLabel(origin: entry.origin))
                var rows: [Row] = []
                let status = quotaStatusDisplay(quota: observation,
                                                problem: observation.problem.map { L10n.diagnostic($0) },
                                                lastReading: lastReading)
                if entry.origin == .conversationRecord {
                    rows.append(.init(id: "\(index):status", title: source, enabled: false))
                } else if let inline = status.inline, !(lastReading && message != nil) {
                    rows.append(.init(id: "\(index):status", title: ComposerQuotaRows.time(inline), enabled: false))
                }
                refreshable = refreshable || entry.origin != .conversationRecord &&
                    (observation.freshness != .unsupported || entry.credits != nil)
                let freshness: QuotaFreshness = observation.problem == nil ? observation.freshness : .stale
                let group = projectQuotaGroup(
                    windows: observation.windows, limits: entry.limits,
                    freshness: lastReading ? .stale : freshness, recorded: entry.origin == .conversationRecord,
                    display: quotaDisplay, nowMs: Int64(Date.now.timeIntervalSince1970 * 1_000), modelsInView: true)
                rows += ComposerQuotaRows.rows(group, idPrefix: String(index))
                for (offset, balance) in observation.balances.enumerated() {
                    rows.append(.init(id: "\(index):balance:\(offset)", title: L10n.text(quotaBalanceName(id: balance.id, unit: balance.unit)),
                                      detail: balance.amount.formatted() + " " + balance.unit, enabled: false))
                }
                if let credits = entry.credits {
                    let detail = L10n.text(quotaCreditsText(credits: credits, lastReading: lastReading))
                    rows.append(.init(id: "\(index):credits", title: L10n.text("credits 余额 {value}", detail), enabled: false))
                }
                return WorkspacePanelList.Section(id: "account:\(index)", title: entry.name,
                                                  accessibilityHint: L10n.text("{0}，{1}", source, ComposerQuotaRows.time(status.detail)), rows: rows)
            }
            let status: [WorkspacePanelList.Section] = message.map {
                [.init(id: "state", rows: [.init(id: "progress", title: $0, enabled: false)])]
            } ?? []
            return status + sections + (refreshable ? [.init(id: "actions", rows: [retry])] : [])
        }
    }

    private func formatted(_ ms: Int64) -> String {
        Date(timeIntervalSince1970: Double(ms) / 1_000).formatted(date: .abbreviated, time: .shortened)
    }

    deinit {
        quotaTask?.cancel()
        feedTask?.cancel()
    }
}

/// Rows for one account's windows. The core decides every reading, tone and sentence; this only
/// formats the moments natively and hands each row the group's widest reading so no track depends
/// on its own text.
enum ComposerQuotaRows {
    static func rows(_ group: QuotaGroupDisplay, idPrefix: String) -> [WorkspacePanelList.Row] {
        let readings = group.windows.map { L10n.text($0.value) }
        let widest = readings.max { $0.count < $1.count } ?? ""
        return group.windows.enumerated().map { offset, window in
            var parts = window.status.map { [L10n.text($0)] } ?? []
            if let reset = window.reset { parts.append(time(reset)) }
            parts += window.notes.map(time)
            let detail = parts.joined(separator: L10n.text("，"))
            let hidden = window.hiddenDetails.map(time).joined(separator: "\n")
            return .init(id: "\(idPrefix):window:\(offset)", title: L10n.text(window.period),
                         detail: detail.isEmpty ? nil : detail, tint: tint(window.readingTone), enabled: false,
                         quota: .init(fill: window.fill, reading: readings[offset],
                                      widestReading: widest, models: window.models.map { L10n.text($0) },
                                      time: window.timeProgress.map { L10n.text($0.text) },
                                      marker: window.timeProgress?.marker,
                                      hiddenDetails: hidden.isEmpty ? nil : hidden))
        }
    }

    private static func tint(_ tone: QuotaTone) -> UIColor {
        switch tone {
        case .normal: .systemBlue
        case .near: .systemOrange
        case .limit: .systemRed
        case .muted: .systemGray
        }
    }

    static func time(_ value: QuotaTimedText) -> String {
        guard let milliseconds = value.atMs else { return L10n.text(value.text) }
        let date = Date(timeIntervalSince1970: Double(milliseconds) / 1000)
        let formatted: String
        switch value.style {
        case .dateTime:
            let sameYear = Calendar.current.isDate(date, equalTo: Date(), toGranularity: .year)
            var format = Date.FormatStyle.dateTime
            if !sameYear { format = format.year() }
            formatted = date.formatted(format.month(.twoDigits).day(.twoDigits).hour(.twoDigits(amPM: .omitted)).minute(.twoDigits))
        case .relative:
            formatted = date.formatted(.relative(presentation: .named))
        }
        return L10n.text(LocalizedText(template: value.text.template, args: [formatted]))
    }
}

extension PromptCache {
    func countdown(at now: Date = Date()) -> String {
        let remaining = max(0, Double(expiresAtUnixMs) / 1000 - now.timeIntervalSince1970)
        guard remaining > 0 else { return L10n.text("已过期") }
        let seconds = Int(ceil(remaining))
        return L10n.text("剩余 {value}", L10n.text("{0} 分 {1} 秒", seconds / 60, seconds % 60))
    }
}
