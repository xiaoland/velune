import AppKit
import VeluneBindings

@MainActor
final class HarnessCandidateRow: ListValueRow {
    private let candidate: HarnessDiscoveryCandidate
    private lazy var details = NSPopover()

    init(_ candidate: HarnessDiscoveryCandidate, selected: Bool? = nil, showAvailability: Bool = false,
         showPath: Bool = false, selectionDisabled: Bool = false, onSelection: @escaping (Bool) -> Void = { _ in }) {
        self.candidate = candidate
        let name: NSView
        if let selected {
            let toggle = SettingsControls.toggle(candidate.harness.name, value: selected, change: onSelection)
            toggle.setAccessibilityIdentifier(candidate.harness.id)
            toggle.lineBreakMode = .byTruncatingTail
            toggle.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            let help = [candidate.harness.name, candidate.harness.settings["binary"]].compactMap { $0 }.joined(separator: "\n")
            ToolUI.availability(toggle, blocked: selectionDisabled ? L10n.text("正在保存所选代理。") : nil, help: help)
            name = toggle
        } else {
            name = SettingsControls.label(candidate.harness.name)
        }
        let labels = ToolUI.column([name], spacing: 2)
        ToolUI.width(name, in: labels)
        if showAvailability {
            let status = SettingsControls.label(L10n.text(candidate.detail), secondary: true)
            status.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            labels.addArrangedSubview(status)
            ToolUI.width(status, in: labels)
        } else if showPath, let binary = candidate.harness.settings["binary"], !binary.isEmpty {
            let path = ToolUI.label(binary, secondary: true)
            path.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            path.toolTip = binary
            path.lineBreakMode = .byTruncatingMiddle
            path.alignment = .left
            let pathRow = ToolUI.row(path)
            pathRow.edgeInsets = NSEdgeInsets(top: 0, left: selected == nil ? 0 : 20, bottom: 0, right: 0)
            labels.addArrangedSubview(pathRow)
            ToolUI.width(pathRow, in: labels)
        }
        let version = candidate.version.map { text in
            let label = ToolUI.label(text, secondary: true)
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            label.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
            label.toolTip = text
            return label
        }
        super.init(labels, value: version)
        let info = SettingsControls.button("") { [weak self] in self?.showDetails() }
        info.image = NSImage(systemSymbolName: "info.circle", accessibilityDescription: nil)
        info.imagePosition = .imageOnly
        info.setAccessibilityLabel(L10n.text("查看{value}的安装详情", candidate.harness.name))
        info.toolTip = candidate.harness.settings["binary"] ?? L10n.text("查看安装详情")
        info.isBordered = false
        detailAnchor = info
        addArrangedSubview(info)
    }

    private weak var detailAnchor: NSView?

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private func showDetails() {
        guard let detailAnchor, detailAnchor.window?.isVisible == true else { return }
        let content = SettingsFormController()
        let binary = candidate.harness.settings["binary"]
        let directory = candidate.harness.settings["agentDir"]
        if let binary { addDetail(L10n.text("程序路径"), binary, to: content.form) }
        if let directory { addDetail(L10n.text("配置目录"), directory, to: content.form) }
        if !candidate.supported {
            content.form.note(L10n.text(candidate.detail))
        } else if binary == nil && directory == nil {
            content.form.note(candidate.detail.isEmpty ? L10n.text("安装详情由运行环境提供。") : L10n.text(candidate.detail))
        }
        details.behavior = .transient
        details.contentViewController = content
        details.contentSize = NSSize(width: 380, height: 164)
        details.show(relativeTo: detailAnchor.bounds, of: detailAnchor, preferredEdge: .minX)
    }

    private func addDetail(_ name: String, _ value: String, to form: SettingsFormView) {
        let label = SettingsControls.label(value)
        label.isSelectable = true
        form.row(name, label)
    }
}
