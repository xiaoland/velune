import AppKit
import VeluneBindings

@MainActor
class AnalyticsPage: NSViewController {
    let analytics: AnalyticsStore
    let scope: ObservedScope
    weak var navigation: AnalyticsNavigationController?
    let body = NSStackView()
    let status = NSTextField(wrappingLabelWithString: "")
    let pageRead = LatestAnalyticsRead()

    var pageTitle: String { L10n.text("分析") }
    var exportQuery: EvidenceQuery? { nil }
    var exportScopeLabel: String { pageTitle }

    init(_ analytics: AnalyticsStore, scope: ObservedScope) {
        self.analytics = analytics
        self.scope = scope
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = NSView()
        body.orientation = .vertical
        body.alignment = .leading
        body.distribution = .fill
        body.spacing = 9
        view.analyticsInstall(body, inset: 16)
        status.font = .systemFont(ofSize: 11)
        status.textColor = .secondaryLabelColor
    }

    func add(_ item: NSView, fill: Bool = true) {
        body.addArrangedSubview(item)
        if fill { item.widthAnchor.constraint(equalTo: body.widthAnchor).isActive = true }
    }

    func heading(_ title: String, detail: String? = nil) {
        let label = NSTextField(labelWithString: title)
        label.font = .systemFont(ofSize: 18, weight: .semibold)
        label.lineBreakMode = .byTruncatingTail
        label.toolTip = title
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        add(label)
        if let detail { add(Self.label(detail)) }
    }

    static func label(_ text: String, secondary: Bool = true) -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: text)
        label.textColor = secondary ? .secondaryLabelColor : .labelColor
        label.lineBreakMode = .byWordWrapping
        label.setContentCompressionResistancePriority(.defaultHigh, for: .vertical)
        return label
    }

    static func row(_ items: [NSView]) -> NSStackView {
        let row = NSStackView(views: items)
        row.orientation = .horizontal
        row.alignment = .centerY
        row.spacing = 8
        return row
    }

    static func button(_ title: String, _ action: @escaping () -> Void) -> ToolButton {
        ToolButton(title, perform: action)
    }

    func refresh() {}
    func didReturn() {}
    func push(_ page: AnalyticsPage) { navigation?.push(page) }
    func updateActions() { navigation?.updateActions() }

    func read(_ query: ObservedAnalyticsQuery, more: NSButton? = nil,
              completion: @escaping (ObservedAnalyticsResult) -> Void) {
        more?.isEnabled = false
        status.stringValue = L10n.text("正在读取…")
        pageRead.load(query, using: analytics.read) { [weak self] result in
            guard let self else { return }
            more?.isEnabled = true
            switch result {
            case .success(let snapshot):
                status.stringValue = ""
                completion(snapshot)
            case .failure(let error):
                status.stringValue = L10n.diagnostic(error.localizedDescription)
            }
        }
    }
}

extension NSView {
    @MainActor func analyticsInstall(_ child: NSView, inset: CGFloat = 0) {
        addSubview(child)
        child.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            child.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset),
            child.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -inset),
            child.topAnchor.constraint(equalTo: topAnchor, constant: inset),
            child.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -inset),
        ])
    }
}
