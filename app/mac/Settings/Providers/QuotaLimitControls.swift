import AppKit
import VeluneBindings

/// Both editors change a complete rule for one window. The caller owns inheritance.
@MainActor enum QuotaLimitControls {
    static func append(to form: SettingsFormView, id: String, title: String?, window: QuotaWindowObservation?,
                       limit: QuotaLimit?, display: UsageDisplay, changed: @escaping (QuotaLimit?) -> Void) {
        let current = limit ?? QuotaLimit(windowId: id, maxUsedPercent: 100)
        func change(_ update: (inout QuotaLimit) -> Void) {
            var next = current
            update(&next)
            changed(next.dailyPercent == nil && !next.keepPace && next.maxUsedPercent == 100 ? nil : next)
        }
        let presets = Set([UInt8(50), 60, 70, 80, 90, 95, current.maxUsedPercent]).filter { $0 < 100 }.sorted()
        let options = [L10n.text("不限制")] + presets.map { QuotaPresentation.limitOption($0, display) }
        let ceiling = ToolPicker(options, selected: presets.firstIndex(of: current.maxUsedPercent).map { $0 + 1 } ?? 0) { index in
            change { $0.maxUsedPercent = index == 0 ? 100 : presets[index - 1] }
        }
        ceiling.setAccessibilityIdentifier("quota-limit-" + id)
        form.row(title ?? L10n.text("周期上限"), ceiling)
        let period = window?.windowMs ?? 0
        guard period > 86_400_000 || current.dailyPercent != nil || current.keepPace else { return }
        let days = max(1, Double(period) / 86_400_000)
        let equal = UInt8(max(1, min(100, floor(100 / days))))
        let daily = Array(Set([equal, 5, 10, 15, 20, 25, 50] + [current.dailyPercent].compactMap { $0 })).sorted()
        let labels = [L10n.text("不限制")] + daily.map { String($0) + "%" }
        let picker = ToolPicker(labels, selected: current.dailyPercent.flatMap { daily.firstIndex(of: $0) }.map { $0 + 1 } ?? 0) { index in
            change { $0.dailyPercent = index == 0 ? nil : daily[index - 1] }
        }
        picker.setAccessibilityIdentifier("quota-daily-" + id)
        picker.toolTip = L10n.text("按整个窗口的额度计算，每天当地午夜重新计数。")
        form.row(title.map { L10n.text("{0}（{1}）", L10n.text("每日上限"), $0) } ?? L10n.text("每日上限"), picker)
        if window?.resetAtMs != nil || current.keepPace {
            let pace = SettingsSwitch(L10n.text("均匀使用"), value: current.keepPace) { value in
                change { $0.keepPace = value }
            }
            pace.toolTip = L10n.text("用量超过当前时间应占的比例时暂停派发。")
            form.row(title.map { L10n.text("{0}（{1}）", L10n.text("均匀使用"), $0) } ?? L10n.text("均匀使用"), pace, trailing: true)
        }
    }
}
