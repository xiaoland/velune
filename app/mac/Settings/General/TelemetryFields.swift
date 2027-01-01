import AppKit
import VeluneBindings

/// Keep credentials, the preference and their revision together until an explicit save or reload.
@MainActor final class TelemetryFields {
    private let preferences: [TelemetryPreference] = [.unset, .off, .on]
    private weak var connection: DisclosureSectionView?
    private let metadata = TelemetryMetadataFields()
    private let rateText = SettingsControls.label("100%", secondary: true)
    private lazy var address = SettingsControls.field(L10n.text("OTLP/gRPC 地址"), value: "", prompt: "https://collector.example.com:4317") {
        [weak self] _ in self?.changed?()
    }
    private lazy var rate = SettingsSlider(value: 1, range: 0...1) { [weak self] in
        self?.rateText.stringValue = $0.formatted(.percent.precision(.fractionLength(0)))
        self?.changed?()
    }
    private(set) lazy var preference = SettingsControls.popup(L10n.text("遥测"), options: preferences.map(TelemetryStatus.title),
                                                            selected: 0) { [weak self] _ in
        guard let self else { return }
        if value == .on && missingAddress { connection?.isExpanded = true }
        changed?()
    }
    private(set) var saved: TelemetrySettings?
    var changed: (() -> Void)?

    var value: TelemetryPreference { preferences[preference.indexOfSelectedItem] }
    var missingAddress: Bool { address.stringValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    var hasChanges: Bool {
        guard let saved else { return false }
        return value != saved.preference || address.stringValue != (saved.profile?.endpoint ?? "")
            || rate.doubleValue != (saved.profile?.sampleRatio ?? 1) || (try? metadata.headers()) != (saved.profile?.headers ?? [:])
    }

    func addConnection(to form: SettingsFormView) {
        let fields = SettingsFormView()
        fields.row(L10n.text("OTLP/gRPC 地址"), address)
        rateText.alignment = .right
        rateText.widthAnchor.constraint(equalToConstant: 48).isActive = true
        rate.setAccessibilityLabel(L10n.text("新链路采样率"))
        fields.row(L10n.text("新链路采样率"), ToolUI.row(rate, rateText))
        metadata.changed = { [weak self] in self?.changed?() }
        fields.add(metadata.view)
        connection = form.disclosure(L10n.text("连接与认证"), content: fields)
        connection?.summaryLineBreakMode = .byTruncatingMiddle
        updateSummary()
    }

    func updateSummary() {
        let endpoint = address.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !endpoint.isEmpty else {
            connection?.summary = L10n.text("尚未配置")
            return
        }
        let host = URLComponents(string: endpoint)?.host ?? L10n.text("已填写地址")
        connection?.summary = host + L10n.text("，") + L10n.text("采样率 {value}", rateText.stringValue)
    }

    func show(_ settings: TelemetrySettings?) {
        saved = settings
        preference.selectItem(at: preferences.firstIndex(of: settings?.preference ?? .unset) ?? 0)
        address.stringValue = settings?.profile?.endpoint ?? ""
        rate.doubleValue = settings?.profile?.sampleRatio ?? 1
        rateText.stringValue = rate.doubleValue.formatted(.percent.precision(.fractionLength(0)))
        metadata.set(settings?.profile?.headers ?? [:])
        if settings == nil { connection?.isExpanded = false }
        updateSummary()
    }

    func enable(_ enabled: Bool) {
        for control in [preference as NSControl, address, rate] { control.isEnabled = enabled }
        metadata.isEnabled = enabled
    }

    func draft() throws -> TelemetryProfile? {
        let address = address.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let headers = try metadata.headers()
        guard !address.isEmpty else {
            guard headers.isEmpty else { throw TelemetryClientError(L10n.text("请填写接收地址，或移除认证字段。")) }
            return nil
        }
        return TelemetryProfile(endpoint: address, headers: headers, sampleRatio: rate.doubleValue)
    }
}

extension ClientTelemetry {
    /// A native exporter can fail after the saved revision has already advanced.
    func saveSettings(revision: UInt64, preference: TelemetryPreference, profile: TelemetryProfile?) throws -> TelemetrySettings {
        let committed: UInt64
        do {
            try save(revision: revision, preference: preference, profile: profile)
            committed = revision + 1
        } catch let error as ActivationFailed {
            committed = error.revision
        }
        let saved = try binding.savedSettings()
        guard saved.revision == committed else {
            throw TelemetryClientError(L10n.text("配置已更改，请重新读取后再编辑。"))
        }
        return saved
    }
}
