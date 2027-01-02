import AppKit
import VeluneBindings

extension RoutePreference {
    static var options: [Self] { [.balanced, .freeFirst, .expiring, .speed, .cheapest, .load] }
    var label: String {
        switch self {
        case .balanced: L10n.text("均衡")
        case .freeFirst: L10n.text("免费优先")
        case .expiring: L10n.text("临近重置优先")
        case .speed: L10n.text("速度优先")
        case .cheapest: L10n.text("低价优先")
        case .load: L10n.text("负载均衡")
        }
    }
}

func affinityTitle(_ sticky: Bool?) -> String {
    guard let sticky else { return L10n.text("自动") }
    return sticky ? L10n.text("开启") : L10n.text("关闭")
}

extension ModelRoute {
    var affinityLabel: String { affinityTitle(sticky) }
    var policyLabel: String { strategy == .smart ? (preference ?? .balanced).label : strategy.label }
    var policyExplanation: String {
        if strategy == .smart && preference == .expiring {
            return L10n.text("优先选择最早重置的成员，重置时间未知的排在后面。")
        }
        return strategy.explanation
    }
    var affinityHelp: String {
        guard let sticky else { return L10n.text("自动时，智能和顺序路由会在 15 分钟内沿用上次选择。负载均衡、轮询和权重每次重选。") }
        return sticky ? stickyExplanation(strategy) : L10n.text("每个请求重新选择模型。")
    }
}

private func resetDescription(_ decision: RouteDecision) -> String {
    guard let stamp = decision.resetAtMs else { return L10n.text("重置时间未知") }
    let time = Date(timeIntervalSince1970: Double(stamp) / 1_000)
    return L10n.text("{value} 重置", time.formatted(date: .abbreviated, time: .shortened))
}

private func routingReason(_ code: String, decision: RouteDecision? = nil) -> String {
    switch code {
    case "budget_busy": L10n.text("等待在途请求")
    case "daily_limit": L10n.text("已达每日上限")
    case "quota_pacing": L10n.text("用量超前")
    case "credit_reserve": L10n.text("已达保留余额")
    case "credit_unknown": L10n.text("余额待核对")
    case "quota_pending": L10n.text("等待读取额度")
    case "quota_exhausted": L10n.text("达到使用上限")
    case "quota_window_missing": L10n.text("缺少额度窗口")
    case "provider_unavailable": L10n.text("冷却中")
    case "binding_invalidated": L10n.text("配置已变更")
    case "session": L10n.text("会话保持")
    case "failover": L10n.text("故障切换")
    case "continuation": L10n.text("工具续接")
    case "standby": L10n.text("仅作后备")
    case "freeFirst": RoutePreference.freeFirst.label
    case "cheapest": RoutePreference.cheapest.label
    case "speed": RoutePreference.speed.label
    case "load": RoutePreference.load.label
    case "balanced": RoutePreference.balanced.label
    case "expiring": decision.map(resetDescription) ?? RoutePreference.expiring.label
    case "order": RoutingStrategy.order.label
    case "rotate": RoutingStrategy.rotate.label
    case "weight": RoutingStrategy.weight.label
    default: code
    }
}

@MainActor func routePreview(_ store: DeviceStore, _ result: Result<[RouteDecision], Error>) -> NSPopover {
    let panel = NSPopover()
    panel.behavior = .transient
    let controller = NSViewController()
    let form = SettingsFormView(grouped: true)
    form.section(L10n.text("试算新请求"))
    let decisions: [RouteDecision]
    switch result {
    case .failure(let error):
        form.note(AppProblem.failure(error, source: "试算模型路由").localizedDetail)
        decisions = []
    case .success(let rows):
        if rows.isEmpty { form.note(L10n.text("没有可供试算的模型。")) }
        decisions = rows
    }
    for row in decisions {
        guard let model = store.routeMember(row.model) else { continue }
        let name = row.rank.map { String($0) + ". " } ?? "– "
        let path = row.path.dropFirst().compactMap { store.childRoute($0)?.name } + [model.title]
        let title = ToolUI.label(name + path.joined(separator: " › "), lines: 2)
        title.toolTip = title.stringValue
        var fields = [row.reason.split(separator: "/").map {
            routingReason(String($0), decision: row)
        }.joined(separator: " › ")]
        for window in row.depletedWindows {
            fields.append(L10n.text("{value}额度已用尽", QuotaPresentation.windowName(window)))
        }
        if let reason = row.lastReason {
            let last = reason.split(separator: "/").map { routingReason(String($0)) }.joined(separator: " › ")
            fields.append(L10n.text("上次成功（{value}）", last))
        }
        if let rule = row.blockedLimit {
            let period = QuotaPresentation.windowName(rule.windowId)
            if row.reason == "daily_limit", let cap = rule.dailyPercent {
                let reason = L10n.text("已达每日上限 {value}%", String(cap))
                fields[0] = L10n.text("{0}（{1}）", reason, period)
            } else {
                fields.append(period)
                if row.reason == "quota_exhausted" {
                    fields.append(QuotaPresentation.ceiling(rule.maxUsedPercent, .used, reached: true))
                }
            }
        }
        if let day = row.dailyUsed {
            fields.append(L10n.text("账户今日已用 {value}%", day.formatted(.number.precision(.fractionLength(0...1)))))
        }
        if let stamp = row.retryAtMs {
            let time = Date(timeIntervalSince1970: Double(stamp) / 1_000)
            fields.append(L10n.text("{value} 后重试", time.formatted(date: .abbreviated, time: .shortened)))
        }
        if let cents = row.cents {
            let value = String(format: "$%.2f", Double(cents) / 100)
            fields.append(model.provider.budget?.credits?.balanceCents == nil ? value : L10n.text("估算 {value}", value))
        }
        if row.reason.contains("speed") { fields.append(row.latencyMs.map { L10n.text("预计 {value} ms", $0) } ?? L10n.text("暂无样本")) }
        if row.active > 0 { fields.append(L10n.text("{value} 个请求进行中", row.active)) }
        let detail = SettingsControls.label(fields.joined(separator: L10n.text("，")), secondary: true)
        detail.font = SettingsControls.font(size: NSFont.smallSystemFontSize)
        let item = ToolUI.column([title, detail], spacing: 3)
        ToolUI.width(title, in: item)
        ToolUI.width(detail, in: item)
        form.add(item)
    }
    let scroll = SettingsControls.scroll(form, inset: 14)
    controller.view = scroll
    scroll.setFrameSize(NSSize(width: 360, height: 420))
    scroll.layoutSubtreeIfNeeded()
    let height = ceil(scroll.documentView?.fittingSize.height ?? 420)
    controller.preferredContentSize = NSSize(width: 360, height: min(420, height))
    panel.contentViewController = controller
    return panel
}
