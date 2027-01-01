#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings


@MainActor private func settingsRowMenu(_ table: ToolTable, id: String, window: NSWindow) -> NSMenu? {
    guard let row = table.rows.firstIndex(where: { $0.id == id }) else { return nil }
    let rect = table.rect(ofRow: row)
    let location = table.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil)
    let event = NSEvent.mouseEvent(with: .rightMouseDown, location: location, modifierFlags: [],
        timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
        eventNumber: 1, clickCount: 1, pressure: 1)!
    return table.menu(for: event)
}

@MainActor private func requireMenuCommand(_ table: ToolTable, id: String, window: NSWindow, title: String) {
    let items = settingsRowMenu(table, id: id, window: window)?.items.map(\.title) ?? []
    precondition(items.contains(title), "列表行菜单缺少「\(title)」；实际：\(items)")
}

@MainActor extension Wave4SettingsCheck {
    static func checkRouteAvailability(page: NSViewController, local: DeviceStore, window: NSWindow, output: URL) {
        guard let table = descendants(page.view).compactMap({ $0 as? ToolTable }).first,
              let route = local.gateway.routes.first,
              let detail = descendants(page.view).compactMap({ $0 as? SettingsFormView }).first(where: {
                  nativeCheckText(in: $0).contains(route.name)
              }),
              let toggle = nativeCheckControl(detail, "settings-route-enabled", as: NSSwitch.self)
        else { fail("缺少模型路由启用开关") }
        require(toggle.state == .on, "模型路由开关初始应为启用")
        requireMenuCommand(table, id: route.recordKey, window: window, title: L10n.text("停用"))
        toggle.state = .off
        nativeCheckClick(toggle)
        settle(window)
        let disabledRow = table.rows.first { $0.id == route.recordKey }
        require(local.gateway.routes.first(where: { $0.recordKey == route.recordKey })?.enabled == false &&
                disabledRow?.trailing == L10n.text("已停用") && disabledRow?.muted == true,
                "停用模型路由后应原位变灰并保留成员")
        requireMenuCommand(table, id: route.recordKey, window: window, title: L10n.text("启用"))
        SettingsRedesignCheck.capture(window, to: output, as: "settings-route-disabled")
        toggle.state = .on
        nativeCheckClick(toggle)
        settle(window)
        require(local.gateway.routes.first(where: { $0.recordKey == route.recordKey })?.enabled == true,
                "重新启用模型路由后应恢复可用状态")
    }

    static func checkProviderAvailability(page: NSViewController, local: DeviceStore, window: NSWindow, output: URL) {
        guard let table = descendants(page.view).compactMap({ $0 as? ToolTable }).first,
              let provider = local.providers.first,
              let detail = descendants(page.view).compactMap({ $0 as? SettingsFormView }).first(where: {
                  nativeCheckText(in: $0).contains(provider.name)
              }),
              let toggle = nativeCheckControl(detail, "settings-provider-enabled", as: NSSwitch.self)
        else { fail("缺少提供商启用开关") }
        require(toggle.state == .on, "提供商开关初始应为启用")
        requireMenuCommand(table, id: provider.id, window: window, title: L10n.text("停用"))
        toggle.state = .off
        nativeCheckClick(toggle)
        settle(window)
        let disabledRow = table.rows.first { $0.id == provider.id }
        require(local.providers.first(where: { $0.id == provider.id })?.enabled == false &&
                disabledRow?.trailing == L10n.text("已停用") && disabledRow?.muted == true,
                "停用提供商后应原位变灰且不删除模型")
        requireMenuCommand(table, id: provider.id, window: window, title: L10n.text("启用"))
        SettingsRedesignCheck.capture(window, to: output, as: "settings-provider-disabled")
        toggle.state = .on
        nativeCheckClick(toggle)
        settle(window)
        require(local.providers.first(where: { $0.id == provider.id })?.enabled == true,
                "重新启用提供商后应恢复可用状态")
    }
}
#endif
