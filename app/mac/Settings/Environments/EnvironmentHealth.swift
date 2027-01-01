import AppKit
import VeluneBindings

@MainActor
enum EnvironmentHealth {
    enum CheckState {
        case ready, warning, unknown, inactive

        var presentation: (symbol: String, color: NSColor) {
            switch self {
            case .ready: ("checkmark.circle.fill", .systemGreen)
            case .warning: ("exclamationmark.circle.fill", .systemOrange)
            case .unknown: ("questionmark.circle", .secondaryLabelColor)
            case .inactive: ("minus.circle", .secondaryLabelColor)
            }
        }
    }

    static func indicator(_ state: RuntimeLifecycleState?) -> NSImageView {
        let title = state?.runtimeTitle ?? L10n.text("尚未检测")
        let dot = NSImageView(image: NSImage(systemSymbolName: "circle.fill", accessibilityDescription: title) ?? NSImage())
        dot.contentTintColor = switch state {
        case .running: .systemGreen
        case .starting, .stopping: .systemOrange
        case .stopped, .hibernated, .unknown, nil: .tertiaryLabelColor
        }
        dot.imageScaling = .scaleProportionallyDown
        dot.widthAnchor.constraint(equalToConstant: 8).isActive = true
        dot.heightAnchor.constraint(equalToConstant: 8).isActive = true
        dot.toolTip = title
        return dot
    }

    static func lifecycleActions(for capabilities: RuntimeCapabilitiesSummary) -> [RuntimeLifecycleAction] {
        var actions: [RuntimeLifecycleAction] = []
        if capabilities.startEnvironment { actions.append(.start) }
        if capabilities.stopEnvironment { actions.append(.stop) }
        if capabilities.restartEnvironment { actions.append(.restart) }
        return actions
    }

    static func supportsGovernance(_ capabilities: RuntimeCapabilitiesSummary) -> Bool {
        capabilities.supportsProxy || capabilities.supportsTimezone || capabilities.supportsLocale || capabilities.resizeCompute
    }

    struct Summary {
        var passed = 0
        var firstIssue: String?
        var pendingConnection: String?
        var title: String {
            if firstIssue != nil { return L10n.text("有异常") }
            if pendingConnection != nil { return L10n.text("连接待确认") }
            return passed > 0 ? L10n.text("{value} 项通过", passed) : L10n.text("尚未确认")
        }
    }

    @discardableResult
    static func checks(_ health: RuntimeHealth, kind: RuntimeEnvironmentKind, in form: SettingsFormView? = nil, issuesOnly: Bool = false) -> Summary {
        var summary = Summary()
        func check(_ title: String, _ check: RuntimeHealthCheck) {
            switch check {
            case .available:
                summary.passed += 1
                if !issuesOnly { status(title, L10n.text("可用"), state: .ready, in: form) }
            case .unavailable(let reason):
                if summary.firstIssue == nil { summary.firstIssue = L10n.text("{0}不可用，{1}", title, L10n.diagnostic(reason)) }
                status(title, L10n.text("不可用"), detail: L10n.diagnostic(reason), state: .warning, in: form)
            case .unknown(let reason):
                if !issuesOnly || (health.lifecycleState != .starting && check == health.connection) {
                    status(title, L10n.text("未知"), detail: L10n.diagnostic(reason), state: .unknown, in: form)
                }
            case .unsupported(let reason):
                if !issuesOnly { status(title, L10n.text("不支持"), detail: L10n.diagnostic(reason), state: .inactive, in: form) }
            }
        }
        if kind == .claudeCage {
            if let cage = health.cageStatus {
                let state = cage.ready ? L10n.text("已就绪") : cage.vmRunning ? L10n.text("尚未就绪") : L10n.text("已停止")
                if cage.ready { summary.passed += 1 }
                else { summary.firstIssue = L10n.text("Cage 客机{value}", state) }
                if !issuesOnly || !cage.ready {
                    status(L10n.text("Cage 客机"), state,
                           detail: cage.networkOpen.map { $0 ? L10n.text("网络已开放") : L10n.text("网络已关闭") },
                           state: cage.ready ? .ready : cage.vmRunning ? .warning : .inactive, in: form)
                }
            } else {
                check("Cage Agent", health.cageAgent)
            }
        }
        if health.lifecycleState != .starting, case .unknown(let reason) = health.connection {
            summary.pendingConnection = L10n.diagnostic(reason)
        }
        check(kind == .claudeCage ? L10n.text("客机连接") : L10n.text("连通性"), health.connection)
        check(L10n.text("引导程序"), health.bootstrap)
        check(L10n.text("辅助资源"), health.resources)
        return summary
    }

    static func status(_ title: String, _ status: String, detail: String? = nil, state: CheckState,
                       in form: SettingsFormView?) {
        guard let form else { return }
        let name = ToolUI.label(title)
        let description = SettingsControls.label(detail ?? "", secondary: true)
        description.isSelectable = true
        let value = ToolUI.label(status)
        value.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        description.font = value.font
        let (symbol, color) = state.presentation
        let icon = NSImageView(image: NSImage(systemSymbolName: symbol, accessibilityDescription: nil) ?? NSImage())
        icon.contentTintColor = color
        icon.setAccessibilityElement(false)
        // Keep the status column aligned even when a check has no detail or a multiline message.
        name.widthAnchor.constraint(greaterThanOrEqualToConstant: 94).isActive = true
        icon.widthAnchor.constraint(equalToConstant: 16).isActive = true
        value.widthAnchor.constraint(greaterThanOrEqualToConstant: 48).isActive = true
        form.add(ToolUI.row(name, description, NSView(), icon, value, spacing: 6))
    }
}
