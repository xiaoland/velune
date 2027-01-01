import AppKit
import VeluneBindings

@MainActor
final class AnalyticsWindowController: AuxiliaryWindowController {
    let analyticsNavigation: AnalyticsNavigationController

    init(store: AnalyticsStore, onClose: @escaping () -> Void) {
        analyticsNavigation = AnalyticsNavigationController(store: store)
        super.init(kind: .analytics, content: analyticsNavigation, onClose: onClose)
    }
}

@MainActor
final class AnalyticsNavigationController: NSViewController {
    enum Pillar: Int, CaseIterable {
        case usage, quality, context
        static let titles = [L10n.text("用量"), L10n.text("速度与质量"), L10n.text("上下文")]
    }

    let analytics: AnalyticsStore
    private(set) var pillar = Pillar.usage
    private(set) var range = AnalyticsRange.week
    private(set) var current: AnalyticsPage?
    private var roots: [Pillar: AnalyticsPage] = [:]
    private var history: [AnalyticsPage] = []
    private let stage = NSView()
    private let rangeControl = NSSegmentedControl()
    private let pillarControl = NSSegmentedControl()
    private let location = NSTextField(labelWithString: "")
    private lazy var backButton = AnalyticsPage.button(L10n.text("返回")) { [weak self] in self?.pop() }
    private var refreshFeedback = ReloadFeedback()
    private lazy var refreshButton = AnalyticsPage.button(L10n.text("刷新")) { [weak self] in self?.refreshCurrent() }
    private lazy var exportButton = AnalyticsPage.button(L10n.text("导出执行诊断…")) { [weak self] in self?.exportCurrent() }

    init(store: AnalyticsStore) {
        analytics = store
        super.init(nibName: nil, bundle: nil)
    }
    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = AnalyticsBackgroundView()
        configure(pillarControl, titles: Pillar.titles, label: L10n.text("分析视角"), action: #selector(changePillar), selected: pillar.rawValue)
        configure(rangeControl, titles: AnalyticsRange.titles, label: L10n.text("本地观测时间范围"), action: #selector(changeRange), selected: range.rawValue)
        refreshButton.image = NSImage(systemSymbolName: "arrow.clockwise", accessibilityDescription: L10n.text("刷新"))
        refreshButton.imagePosition = .imageOnly
        refreshButton.toolTip = L10n.text("刷新")
        refreshButton.observeFeedback(refreshFeedback)
        location.lineBreakMode = .byTruncatingTail
        location.textColor = .secondaryLabelColor
        location.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let spacer = NSView()
        spacer.setContentHuggingPriority(.defaultLow, for: .horizontal)
        let bar = AnalyticsPage.row([backButton, pillarControl, location, spacer, rangeControl, refreshButton, exportButton])
        let line = NSBox()
        line.boxType = .separator
        for item in [bar, line, stage] { view.addSubview(item); item.translatesAutoresizingMaskIntoConstraints = false }
        NSLayoutConstraint.activate([
            bar.topAnchor.constraint(equalTo: view.topAnchor, constant: 11),
            bar.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 16),
            bar.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -16),
            line.topAnchor.constraint(equalTo: bar.bottomAnchor, constant: 10),
            line.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            line.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stage.topAnchor.constraint(equalTo: line.bottomAnchor),
            stage.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            stage.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stage.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        updateActions()
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        showRoot()
    }

    private func configure(_ control: NSSegmentedControl, titles: [String], label: String, action: Selector, selected: Int) {
        control.segmentCount = titles.count
        control.target = self
        control.action = action
        control.trackingMode = .selectOne
        for (index, title) in titles.enumerated() { control.setLabel(title, forSegment: index) }
        control.selectedSegment = selected
        control.setAccessibilityLabel(label)
    }

    @objc private func changePillar() {
        if let next = Pillar(rawValue: pillarControl.selectedSegment) { select(next) }
    }

    @objc private func changeRange() {
        if let next = AnalyticsRange(rawValue: rangeControl.selectedSegment) { selectRange(next) }
    }

    func select(_ next: Pillar) {
        guard next != pillar || !history.isEmpty else { return }
        pillar = next
        pillarControl.selectedSegment = next.rawValue
        history.removeAll()
        showRoot()
    }

    func selectRange(_ next: AnalyticsRange) {
        guard next != range else { return }
        range = next
        rangeControl.selectedSegment = next.rawValue
        history.removeAll()
        roots.removeAll()
        showRoot()
    }

    private func refreshCurrent() {
        guard let current, refreshFeedback.phase != .reading else { return }
        refreshFeedback.begin()
        let batch = AnalyticsRefreshBatch { [weak refreshFeedback] succeeded in
            refreshFeedback?.finish(succeeded: succeeded)
        }
        batch.collect {
            if history.isEmpty, current.scope.toMs != range.scope(now: analytics.now()).toMs {
                roots.removeAll()
                showRoot()
            } else {
                current.refresh()
            }
        }
        batch.endRead(succeeded: true)
    }

    private func showRoot() {
        if let root = roots[pillar] {
            show(root)
            return
        }
        let scope = range.scope(now: analytics.now())
        let root: AnalyticsPage
        switch pillar {
        case .usage: root = UsageViewController(analytics, scope: scope)
        case .quality: root = QualityViewController(analytics, scope: scope)
        case .context: root = ContextViewController(analytics, scope: scope)
        }
        roots[pillar] = root
        show(root)
    }

    func push(_ page: AnalyticsPage) {
        if let current { history.append(current) }
        show(page)
    }

    func pop() {
        guard let page = history.popLast() else { return }
        show(page)
        page.didReturn()
    }

    private func show(_ page: AnalyticsPage) {
        current?.view.removeFromSuperview()
        current?.removeFromParent()
        if current !== page, AnalyticsRefreshBatch.current == nil {
            refreshFeedback = ReloadFeedback()
            refreshButton.observeFeedback(refreshFeedback)
        }
        current = page
        page.navigation = self
        addChild(page)
        stage.analyticsInstall(page.view)
        updateActions()
    }

    func updateActions() {
        let isRoot = history.isEmpty
        backButton.isHidden = isRoot
        rangeControl.isHidden = !isRoot
        pillarControl.isHidden = !isRoot
        location.isHidden = isRoot
        location.stringValue = current?.pageTitle ?? ""
        exportButton.isHidden = current?.exportQuery == nil
        refreshButton.isHidden = current is ExportController || current is PromptDetailController
    }

    private func exportCurrent() {
        guard let current, let query = current.exportQuery else { return }
        push(ExportController(analytics, query: query, label: current.exportScopeLabel))
    }
}


private final class AnalyticsBackgroundView: NSView {
    override func draw(_ dirtyRect: NSRect) {
        NSColor.windowBackgroundColor.setFill()
        dirtyRect.fill()
    }
}
