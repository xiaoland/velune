import AppKit
import VeluneBindings

@MainActor final class TelemetryMetadataFields {
    let view = SettingsFormView()
    private let list = SettingsFormView()
    var changed: (() -> Void)?
    private lazy var add = SettingsControls.button(L10n.text("添加认证字段")) { [weak self] in
        self?.append(name: "authorization", value: "")
        self?.changed?()
    }
    private var entries: [(name: NSTextField, value: NSTextField, remove: NSButton, row: NSView)] = []

    var isEnabled = false {
        didSet { updateControls() }
    }

    init() {
        view.add(list)
        view.add(add)
        updateControls()
    }

    func set(_ headers: [String: String]) {
        entries.removeAll()
        list.clear()
        for (name, value) in headers.sorted(by: { $0.key < $1.key }) { append(name: name, value: value) }
        updateControls()
    }

    func headers() throws -> [String: String] {
        let names = entries.map { $0.name.stringValue }
        guard Set(names).count == names.count else { throw TelemetryClientError(L10n.text("认证字段名称不能重复")) }
        return Dictionary(uniqueKeysWithValues: zip(names, entries.map { $0.value.stringValue }))
    }

    private func append(name: String, value: String) {
        let nameField = SettingsControls.field(L10n.text("Metadata 名称"), value: name, prompt: "authorization") { [weak self] _ in self?.changed?() }
        let valueField = SettingsControls.field(L10n.text("Metadata 值"), value: value, prompt: L10n.text("值"), secure: true) { [weak self] _ in self?.changed?() }
        let remove = SettingsControls.button(L10n.text("移除")) { [weak self, weak nameField] in
            guard let self, let index = entries.firstIndex(where: { $0.name === nameField }) else { return }
            let entry = entries.remove(at: index)
            list.removeArrangedSubview(entry.row)
            entry.row.removeFromSuperview()
            updateControls()
            changed?()
        }
        remove.setAccessibilityLabel(L10n.text("移除认证字段"))
        let row = ToolUI.row(nameField, valueField, remove)
        nameField.widthAnchor.constraint(equalTo: valueField.widthAnchor).isActive = true
        entries.append((nameField, valueField, remove, row))
        list.add(row)
        updateControls()
    }

    private func updateControls() {
        add.isEnabled = isEnabled && entries.count < 16
        for entry in entries {
            entry.name.isEnabled = isEnabled
            entry.value.isEnabled = isEnabled
            entry.remove.isEnabled = isEnabled
        }
    }
}

enum TelemetryStatus {
    static func title(_ preference: TelemetryPreference) -> String {
        switch preference {
        case .unset: L10n.text("未设置")
        case .off: L10n.text("关")
        case .on: L10n.text("开")
        }
    }

    static func summary(_ state: TelemetrySnapshot) -> String {
        notice(state) ?? title(state.preference)
    }

    static func notice(_ state: TelemetrySnapshot) -> String? {
        if state.status == "development_configuration_unavailable" { return L10n.text("开发启动配置不可用") }
        if !state.configurationAvailable { return L10n.text("配置无法读取，原文件已保留") }
        if state.status == "activation_failed" { return L10n.text("已保存，未能生效。请检查配置并重新保存。") }
        let preference = title(state.preference)
        if state.developmentOverride { return L10n.text("开发启动配置（{value}）", preference) }
        if !state.applied { return L10n.text("{value}，等待应用", preference) }
        return nil
    }

    static func exportSummary(_ state: TelemetrySnapshot) -> String? {
        guard state.applied, state.rustActiveRevision != nil else { return nil }
        let results = [state.rustExport, state.nativeExport].compactMap(\.lastTransportResult)
        if results.contains(where: { $0 != "rpc_completed" }) { return L10n.text("最近导出失败") }
        return results.isEmpty ? L10n.text("尚无回执") : L10n.text("最近 RPC 完成")
    }

    static func detail(_ state: TelemetrySnapshot) -> String {
        L10n.text("修订 {value}", String(state.revision))
            + "\nRust: \(health(state.rustExport))\nApple: \(health(state.nativeExport))"
    }

    private static func health(_ value: TelemetryExportHealth) -> String {
        switch value.lastTransportResult {
        case "rpc_completed": L10n.text("最近 RPC 完成")
        case nil: L10n.text("尚无回执")
        default: L10n.text("最近导出失败")
        }
    }

    static func testResult(_ value: String) -> String {
        switch value {
        case "accepted": L10n.text("接收端已接受")
        case "partially_rejected": L10n.text("部分拒绝")
        case "unauthenticated", "permission_denied": L10n.text("认证被拒绝")
        case "timeout": L10n.text("超时")
        case "unavailable": L10n.text("无法连接")
        default: L10n.text("被拒绝")
        }
    }
}
