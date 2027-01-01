import Foundation
import VeluneBindings

func weekdayName(_ value: Int) -> String { [L10n.text("周一"), L10n.text("周二"), L10n.text("周三"), L10n.text("周四"), L10n.text("周五"), L10n.text("周六"), L10n.text("周日")][value - 1] }
extension SchedulePattern {
    var scheduleTitle: String {
        switch self {
        case .daily(let h, let m): L10n.text("每天 {value}", String(format: "%02d:%02d", h, m))
        case .weekly(let days, let h, let m): days.map { weekdayName(Int($0)) }.joined(separator: L10n.text("、")) + " " + String(format: "%02d:%02d", h, m)
        case .hourly(let interval): L10n.text("每 {value} 小时，整点执行", interval)
        case .custom: L10n.text("自定义日程")
        }
    }
}
