import AppKit
import VeluneBindings

@MainActor
func settingsIdentityHeading(_ title: String, subtitle: String?, compact: Bool = false,
                             style: SettingsFormView.Style = .grouped) -> NSStackView {
    let name = ToolUI.label(title, lines: compact ? 1 : 0)
    if compact { name.lineBreakMode = .byTruncatingMiddle }
    name.font = SettingsControls.font(size: NSFont.systemFontSize + 4, weight: .semibold)
    name.toolTip = title
    name.setAccessibilityLabel(title)
    name.setAccessibilityRole(.init(rawValue: "AXHeading"))
    let stack = ToolUI.column([name], spacing: 2)
    ToolUI.width(name, in: stack)
    if let subtitle {
        let kind = ToolUI.label(subtitle)
        kind.textColor = style.secondaryText
        kind.font = SettingsControls.font(size: NSFont.smallSystemFontSize)
        kind.lineBreakMode = .byTruncatingMiddle
        kind.toolTip = subtitle
        stack.addArrangedSubview(kind)
        ToolUI.width(kind, in: stack)
    }
    return stack
}

@MainActor
func environmentTitleRow(_ identity: NSView, actions: [NSView]) -> NSView {
    let controls = environmentActions(actions)
    controls.setHuggingPriority(.required, for: .horizontal)
    let header = NSView()
    for view in [identity, controls] {
        view.translatesAutoresizingMaskIntoConstraints = false
        header.addSubview(view)
        view.topAnchor.constraint(equalTo: header.topAnchor).isActive = true
        view.bottomAnchor.constraint(lessThanOrEqualTo: header.bottomAnchor).isActive = true
    }
    let height = header.bottomAnchor.constraint(equalTo: identity.bottomAnchor)
    height.priority = .defaultHigh
    NSLayoutConstraint.activate([
        identity.leadingAnchor.constraint(equalTo: header.leadingAnchor),
        controls.leadingAnchor.constraint(equalTo: identity.trailingAnchor, constant: 8),
        controls.trailingAnchor.constraint(equalTo: header.trailingAnchor),
        height,
    ])
    return header
}

@MainActor
func environmentStatus(_ state: RuntimeLifecycleState?, pending: Bool) -> NSStackView {
    let header = ToolUI.row(spacing: 4)
    if let state {
        let status = ToolUI.label(state.runtimeTitle)
        status.textColor = SettingsInspector.secondaryText
        status.font = SettingsControls.font(size: NSFont.smallSystemFontSize)
        let indicator = EnvironmentHealth.indicator(state)
        indicator.setAccessibilityElement(false)
        header.addArrangedSubview(indicator)
        header.addArrangedSubview(status)
    }
    if pending {
        let progress = NSProgressIndicator()
        progress.style = .spinning
        progress.controlSize = .small
        progress.setAccessibilityLabel(L10n.text("正在处理"))
        progress.startAnimation(nil)
        header.addArrangedSubview(progress)
    }
    return header
}

@MainActor
func sandboxConnection(_ runtime: AgentRuntime?, placeholder: String, blocked: String?, edit: @escaping () -> Void) -> SettingsLink {
    let title = "Sandbox ID"
    guard case let .cloudflareSandbox(endpoint, sandboxID, _, _) = runtime?.spec else {
        let link = SettingsLink(title, value: placeholder, action: edit)
        ToolUI.availability(link, blocked: blocked, help: placeholder)
        return link
    }
    let link = SettingsLink(title, value: sandboxID, action: edit)
    let identity = "Sandbox ID  \(sandboxID)\n\(L10n.text("Worker 端点"))  \(endpoint)"
    link.setAccessibilityValue(identity)
    ToolUI.availability(link, blocked: blocked, help: identity)
    let menu = NSMenu.workspace()
    func copy(_ value: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(value, forType: .string)
    }
    menu.command(L10n.text("复制 Sandbox ID")) { copy(sandboxID) }
    menu.command(L10n.text("复制 Worker 端点")) { copy(endpoint) }
    link.menu = menu
    return link
}
