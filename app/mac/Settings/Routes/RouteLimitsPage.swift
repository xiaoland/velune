import AppKit
import VeluneBindings

extension QuotaLimit {
    func summary(source: String, display: UsageDisplay) -> String {
        var values = [source]
        if maxUsedPercent < 100 { values.append(QuotaPresentation.ceiling(maxUsedPercent, display, reached: false)) }
        if let dailyPercent { values.append(L10n.text("每日上限 {value}%", String(dailyPercent))) }
        if keepPace { values.append(L10n.text("均匀使用")) }
        if values.count == 1 { values.append(L10n.text("不限制")) }
        return values.joined(separator: L10n.text("，"))
    }
}

@MainActor final class RouteLimitsPage: NSView {
    private let store: DeviceStore
    private let providers: [ProviderSummary]
    private let members: [String]
    private var limits: [String: [QuotaLimit]]
    private let content = NSView()
    private var readings: [String: QuotaObservation] = [:]
    private lazy var observation = ToolObservation { [weak self] in self?.refresh() }

    init(store: DeviceStore, providers: [ProviderSummary], route: ModelRoute, finish: @escaping ([String: [QuotaLimit]]?) -> Void) {
        self.store = store
        self.providers = providers
        limits = route.quotaLimits
        members = route.members
        super.init(frame: .zero)
        let done = ToolButton(L10n.text("完成")) { [weak self] in finish(self?.limits) }
        done.setAccessibilityIdentifier("route-limits-done")
        let footer = ProviderSettingsLayout.actions(done) { finish(nil) }
        let page = ProviderSettingsLayout.page(content, header: ToolUI.heading(L10n.text("路由限额")), footer: footer)
        ToolUI.pin(page, in: self)
        observation.watch(store)
        let ids = providers.filter { $0.composition.quotaSource != .none }.map(\.id)
        if !ids.isEmpty { store.readProviderQuotas(ids) }
        refresh(force: true)
    }

    required init?(coder: NSCoder) { fatalError() }

    private func refresh(force: Bool = false) {
        let next = store.providerQuotas.filter { id, _ in providers.contains { $0.id == id } }
        guard force || readings != next else { return }
        readings = next
        let focused = window?.firstResponder as? NSView
        let focusID = focused?.isDescendant(of: content) == true ? focused?.accessibilityIdentifier() : nil
        let form = SettingsFormView(style: .inspector)
        var empty = true
        var restore: NSView?
        for provider in providers {
            let id = provider.id
            let models = store.expandedMembers(members).compactMap(store.routeMember)
                .filter { $0.provider.id == id }.map { $0.model.providerModelId }
            let windows = (readings[id]?.windows ?? []).filter { w in
                models.contains { w.applies(to: $0) } && (provider.authenticationSource != .antigravityCli || w.hasModelMapping)
            }
            let inherited = inheritedRules(for: provider, keys: members)
            let keys = windows.map(\.id) + inherited.map { $0.rule.windowId } + (limits[id] ?? []).map(\.windowId)
            guard !keys.isEmpty || provider.composition.quotaSource != .none else { continue }
            empty = false
            form.section(provider.name)
            if keys.isEmpty { form.note(QuotaStatusText.summary(readings[id])) }
            var seen = Set<String>()
            for key in keys where seen.insert(key).inserted {
                let window = windows.first { $0.id == key }
                let custom = limits[id]?.first { $0.windowId == key }
                let rules = inherited.filter { $0.rule.windowId == key }
                let title = QuotaPresentation.windowName(key, windowMs: window?.windowMs)
                let inherit = rules.isEmpty ? L10n.text("{0}（{1}）", L10n.text("沿用"), L10n.text("不限制")) : L10n.text("沿用")
                let picker = ToolPicker([inherit, L10n.text("自定")], selected: custom == nil ? 0 : 1) { [weak self] index in
                    self?.set(id, key, index == 0 ? nil : rules.first?.rule ?? QuotaLimit(windowId: key, maxUsedPercent: 100))
                }
                picker.setAccessibilityIdentifier("route-inherit-" + id + "-" + key)
                if picker.accessibilityIdentifier() == focusID { restore = picker }
                form.row(title, picker)
                if let custom {
                    QuotaLimitControls.append(to: form, id: key, title: nil, window: window,
                                              limit: custom, display: store.usageDisplay) { [weak self] value in
                        self?.set(id, key, value ?? QuotaLimit(windowId: key, maxUsedPercent: 100))
                    }
                } else {
                    for (name, rule) in rules {
                        form.note(rule.summary(source: name, display: store.usageDisplay))
                    }
                }
            }
        }
        if empty { form.note(L10n.text("所选模型没有可设置上限的额度窗口。")) }
        ProviderSettingsLayout.replace(content, with: form, preservingScroll: true)
        window?.recalculateKeyViewLoop()
        if let restore { window?.makeFirstResponder(restore) }
    }

    private func set(_ provider: String, _ key: String, _ value: QuotaLimit?) {
        var rules = (limits[provider] ?? []).filter { $0.windowId != key }
        if let value { rules.append(value) }
        limits[provider] = rules.isEmpty ? nil : rules
        refresh(force: true)
    }

    private typealias Inherited = (name: String, rule: QuotaLimit)
    private func inheritedRules(for provider: ProviderSummary, keys: [String]) -> [Inherited] {
        var result: [Inherited] = []
        for key in keys {
            let rules: [Inherited]
            if let child = store.childRoute(key) {
                let own = (child.quotaLimits[provider.id] ?? []).map { (name: child.name, rule: $0) }
                rules = own + inheritedRules(for: provider, keys: child.members).filter { inherited in
                    !own.contains { $0.rule.windowId == inherited.rule.windowId }
                }
            } else if store.routeMember(key)?.provider.id == provider.id {
                rules = provider.quotaLimits.map { (provider.name, $0) }
            } else { continue }
            for item in rules where !result.contains(where: { $0.name == item.name && $0.rule == item.rule }) { result.append(item) }
        }
        return result
    }
}
