import AppKit
import VeluneBindings

/// Two lines: name and elapsed time, then what the agent is doing and its tokens.
@MainActor final class AgentRowCell: NSTableCellView {
    private let symbol = NSImageView()
    private let spinner = NSProgressIndicator()
    private let name = ToolUI.label()
    private let detail = ToolUI.label(secondary: true)
    private let time = ToolUI.label(secondary: true)
    private let tokens = ToolUI.label(secondary: true)
    private(set) var agent: AgentRow?

    init() {
        super.init(frame: .zero)
        textField = name
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.isDisplayedWhenStopped = false
        detail.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        for number in [time, tokens] {
            number.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
            number.alignment = .right
            number.setContentHuggingPriority(.required, for: .horizontal)
            number.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        for view in [symbol, spinner, name, detail, time, tokens] as [NSView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        NSLayoutConstraint.activate([
            symbol.centerXAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            symbol.centerYAnchor.constraint(equalTo: name.centerYAnchor),
            symbol.widthAnchor.constraint(equalToConstant: 16),
            spinner.centerXAnchor.constraint(equalTo: symbol.centerXAnchor),
            spinner.centerYAnchor.constraint(equalTo: name.centerYAnchor),
            name.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 22),
            name.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            name.trailingAnchor.constraint(equalTo: time.leadingAnchor, constant: -8),
            detail.leadingAnchor.constraint(equalTo: name.leadingAnchor),
            detail.topAnchor.constraint(equalTo: name.bottomAnchor, constant: 1),
            detail.trailingAnchor.constraint(equalTo: tokens.leadingAnchor, constant: -8),
            time.trailingAnchor.constraint(equalTo: trailingAnchor),
            time.firstBaselineAnchor.constraint(equalTo: name.firstBaselineAnchor),
            tokens.trailingAnchor.constraint(equalTo: trailingAnchor),
            tokens.firstBaselineAnchor.constraint(equalTo: detail.firstBaselineAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func show(_ agent: AgentRow) {
        self.agent = agent
        let active = agent.status == .waiting || agent.status == .running
        name.stringValue = agent.name
        name.textColor = active ? .labelColor : .secondaryLabelColor
        detail.stringValue = switch agent.status {
        case .cancelled, .unknown: L10n.text(agent.detail)
        default: agent.detail
        }
        detail.textColor = switch agent.status {
        case .waiting: .systemOrange
        case .failed: .systemRed
        case .running, .completed, .cancelled, .unknown: .secondaryLabelColor
        }
        tokens.stringValue = agent.tokensLabel
        let image: (String, NSColor, String)? = switch agent.status {
        case .waiting: ("hand.raised.fill", .systemOrange, L10n.text("等待处理"))
        case .failed: ("exclamationmark.circle.fill", .systemRed, L10n.text("失败"))
        case .completed: ("checkmark", .tertiaryLabelColor, L10n.text("已完成"))
        case .cancelled: ("stop.circle", .secondaryLabelColor, L10n.text("已停止"))
        case .unknown: ("questionmark.circle", .secondaryLabelColor, L10n.text("状态未知"))
        case .running: nil
        }
        symbol.isHidden = image == nil
        symbol.image = image.flatMap { NSImage(systemSymbolName: $0.0, accessibilityDescription: $0.2) }
        symbol.contentTintColor = image?.1
        if agent.status == .running { spinner.startAnimation(nil) } else { spinner.stopAnimation(nil) }
        tick()
        toolTip = [agent.name, agent.detail, agent.hint].compactMap { $0 }.joined(separator: "\n")
        setAccessibilityHelp(agent.hint)
    }

    /// Only the elapsed time of an active agent moves between host updates.
    func tick() {
        guard let agent else { return }
        let text: String
        if agent.status == .waiting || agent.status == .running, let start = agent.startedAtUnixMs {
            let millis = Int64(Date().timeIntervalSince1970 * 1000) - start
            text = agentDurationLabel(millis: UInt64(max(0, millis)))
        } else {
            text = agent.durationLabel ?? "—"
        }
        if time.stringValue != text { time.stringValue = text }
    }
}
