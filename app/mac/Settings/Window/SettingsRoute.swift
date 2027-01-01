import AppKit
import Combine

enum SettingsTab: String, CaseIterable {
    case general, conversation, shortcuts, providers, routes, runtimes, environments, devices
    /// Deep link to General's diagnosis detail.
    case telemetry

    var topLevel: Self { self == .telemetry ? .general : self }
    var usesExecutionDevice: Bool { self == .runtimes || self == .environments }

    var title: String {
        switch self {
        case .general: L10n.text("通用")
        case .conversation: L10n.text("会话")
        case .shortcuts: L10n.text("快捷键")
        case .providers: L10n.text("AI 提供商")
        case .routes: L10n.text("模型路由")
        case .runtimes: L10n.text("代理")
        case .environments: L10n.text("运行环境")
        case .devices: L10n.text("设备")
        case .telemetry: L10n.text("诊断")
        }
    }

    var english: String {
        switch self {
        case .general: "General"
        case .conversation: "Conversations"
        case .shortcuts: "Keyboard Shortcuts"
        case .providers: "AI Providers"
        case .routes: "Model Routes"
        case .runtimes: "Agents"
        case .environments: "Runtime Environments"
        case .devices: "Devices"
        case .telemetry: "Diagnostics"
        }
    }

    @MainActor var toolbarImage: NSImage? {
        let symbol: String
        switch self {
        case .general: symbol = "gearshape"
        case .conversation: symbol = "bubble.left.and.text.bubble.right"
        case .shortcuts: symbol = "keyboard"
        case .providers: return providerGlobe()
        case .routes: symbol = "arrow.triangle.branch"
        case .runtimes: symbol = "terminal"
        case .environments: symbol = "server.rack"
        case .devices: symbol = "laptopcomputer.and.iphone"
        case .telemetry: symbol = "waveform.path.ecg"
        }
        let image = NSImage(systemSymbolName: symbol, accessibilityDescription: title)
        if #available(macOS 26, *) { return image }
        return image?.withSymbolConfiguration(.init(pointSize: 20, weight: .regular, scale: .medium))
    }

    // The network symbol's ink can be narrower than it is tall even in a square
    // image. Draw the outline and meridians in one coordinate space at any scale.
    @MainActor private func providerGlobe() -> NSImage {
        // Preference toolbars size non-symbol templates on a 32 pt canvas.
        let image = NSImage(size: NSSize(width: 32, height: 32), flipped: false) { rect in
            let diameter = min(rect.width, rect.height) * 19 / 32
            let globe = NSRect(x: rect.midX - diameter / 2, y: rect.midY - diameter / 2,
                               width: diameter, height: diameter)
            let grid = NSBezierPath(ovalIn: globe)
            grid.appendOval(in: globe.insetBy(dx: diameter * 0.28, dy: 0))
            grid.move(to: NSPoint(x: globe.minX, y: globe.midY))
            grid.line(to: NSPoint(x: globe.maxX, y: globe.midY))
            grid.lineWidth = 1.5
            NSColor.black.setStroke()
            grid.stroke()
            return true
        }
        image.isTemplate = true
        image.accessibilityDescription = title
        return image
    }
}

struct SettingsRoute: Equatable {
    var tab: SettingsTab = .general
    var catalogPeerID: String?
    var providerPeerID: String?
}

@MainActor final class SettingsNavigator: ObservableObject {
    @Published private(set) var route = SettingsRoute()

    var tab: SettingsTab { route.tab }
    var catalogPeerID: String? { route.catalogPeerID }

    func select(_ tab: SettingsTab) {
        apply(SettingsRoute(tab: tab, catalogPeerID: catalogPeerID))
    }

    func open(_ tab: SettingsTab, peer: String?) {
        apply(SettingsRoute(tab: tab, catalogPeerID: tab.usesExecutionDevice ? peer : catalogPeerID,
                            providerPeerID: tab == .providers ? peer : nil))
    }

    private func apply(_ next: SettingsRoute) {
        if next != route { route = next }
    }
}
