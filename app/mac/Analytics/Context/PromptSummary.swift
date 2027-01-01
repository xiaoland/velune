import AppKit
import VeluneBindings

@MainActor
enum PromptSummary {
    private static let names = [
        "system": L10n.text("系统"), "tools": L10n.text("工具定义"), "skills": L10n.text("技能"), "memory": L10n.text("记忆"),
        "files": L10n.text("文件"), "results": L10n.text("工具结果"), "chat": L10n.text("对话"), "upstream": L10n.text("上游增加"), "held": L10n.text("托管历史"),
        "System": L10n.text("系统指令"), "Developer": L10n.text("开发者指令"), "Environment": L10n.text("环境信息"),
        "Tool": L10n.text("普通工具"), "Mcp": L10n.text("MCP 工具"), "Skill": L10n.text("技能列表"), "Instruction": L10n.text("项目指令"),
        "Reminder": L10n.text("提醒"), "File": L10n.text("读取及附件"), "Image": L10n.text("图片"), "Result": L10n.text("其他工具返回"),
        "User": L10n.text("用户消息"), "Assistant": L10n.text("助手消息"), "Call": L10n.text("调用参数"), "Reasoning": L10n.text("推理"),
    ]

    static func name(_ key: String) -> String { names[key] ?? key }

    static func view(_ r: HarnessPrompts, history: NSButton, latest: NSButton) -> NSView {
        let stack = ToolUI.column([], spacing: 7)
        if let s = r.score {
            let grade = s.total >= 85 ? L10n.text("优秀") : s.total >= 70 ? L10n.text("良好") : s.total >= 50 ? L10n.text("一般") : L10n.text("待改进")
            let score = ToolUI.heading(L10n.text("{value} 分", String(s.total)) + "　" + grade)
            score.font = .monospacedDigitSystemFont(ofSize: 17, weight: .semibold)
            score.textColor = s.total >= 85 ? .systemGreen : s.total < 50 ? .systemOrange : .labelColor
            let details = [
                L10n.text("缓存") + " \(s.cache)/35", L10n.text("轻量起步") + " \(s.lean)/25",
                L10n.text("增长节奏") + " \(s.pace)/20", L10n.text("可靠性") + " \(s.reliable)/20",
            ].joined(separator: "    ")
            let label = ToolUI.label(details, lines: 0)
            label.toolTip = L10n.text("缓存命中 90% 得满分，未报告计 18 分。起步占窗口 5% 以内得满分，达到 30% 得零分。正增长 1% 以内或无正增长样本得满分，达到 6% 得零分。失败率达 20% 时可靠性为零。")
            label.setAccessibilityHelp(label.toolTip)
            stack.addArrangedSubview(ToolUI.row(score, label, NSView(), history, spacing: 12))
        } else {
            stack.addArrangedSubview(ToolUI.row(ToolUI.label(L10n.text("缺少提示词分类记录，暂不评分"), secondary: true), NSView(), history))
        }
        if !r.tags.isEmpty {
            let tags = r.tags.map { tag($0, report: r) }
            let text = ToolUI.label(tags.map(\.0).joined(separator: "　"), lines: 0)
            text.textColor = .controlAccentColor
            text.toolTip = tags.map(\.1).joined(separator: "\n")
            text.setAccessibilityHelp(text.toolTip)
            stack.addArrangedSubview(text)
        }
        let metrics = [
            (L10n.text("典型 P50"), AnalyticsFormat.tokens(r.typical)), (L10n.text("大请求 P90"), AnalyticsFormat.tokens(r.p90)),
            (L10n.text("起步 P50"), AnalyticsFormat.tokens(r.baseline)), (L10n.text("增长 P50"), AnalyticsFormat.tokens(r.growth)),
            (L10n.text("缓存命中"), r.cacheRatio?.formatted(.percent.precision(.fractionLength(0...2))) ?? L10n.text("未上报")),
            (L10n.text("窗口"), AnalyticsFormat.tokens(r.window)),
        ]
        let cells = metrics.map { title, value in
            let title = ToolUI.label(title, secondary: true)
            title.font = .systemFont(ofSize: 11)
            let number = ToolUI.heading(value)
            number.font = .monospacedDigitSystemFont(ofSize: 14, weight: .medium)
            return ToolUI.column([title, number], spacing: 2)
        }
        let line = AnalyticsPage.row(cells)
        line.distribution = .fillEqually
        stack.addArrangedSubview(line)
        var notes = [L10n.text("{value} 次有效请求", String(r.requests)), L10n.text("{value} 个会话", String(r.sessions)),
                     L10n.text("调用失败") + " \(r.errors)/\(r.calls)", L10n.text("推断压缩 {value} 次", String(r.compacts))]
        if let mcp = r.mcp { notes.append(L10n.text("MCP 中位") + " " + AnalyticsFormat.tokens(mcp)) }
        if r.assumedWindows > 0 { notes.append(L10n.text("{value} 次按 200K 窗口估算", String(r.assumedWindows))) }
        let coverage = ToolUI.label(notes.joined(separator: "    "), secondary: true, lines: 0)
        coverage.toolTip = [L10n.text("按重试链最后一次结果统计，取消不计失败。"), L10n.text("输入已计量 {value} 次", String(r.measured)),
                            L10n.text("缓存已报告 {value} 次", String(r.cacheSamples)), L10n.text("正增长 {value} 对", String(r.growthSamples)),
                            L10n.text("窗口取最大值。")].joined(separator: "  ")
        stack.addArrangedSubview(coverage)
        if !r.parts.isEmpty {
            let breakdown = [L10n.text("输入构成估算"), L10n.text("已拆分 {value} 次", "\(r.splitSamples)/\(r.requests)"),
                             L10n.text("总量已计量 {value} 次", "\(r.measured)/\(r.requests)")]
            let caption = ToolUI.label(breakdown.joined(separator: "    "), secondary: true)
            caption.font = .systemFont(ofSize: 11)
            stack.addArrangedSubview(caption)
            stack.addArrangedSubview(HarnessPayloadView.composition(r.parts))
        }
        let models = r.models.joined(separator: L10n.text("、"))
        let description = ToolUI.label(L10n.text("常用模型  {0}　最近 {1}", models, AnalyticsFormat.time(r.latestMs)), secondary: true)
        description.toolTip = description.stringValue
        stack.addArrangedSubview(ToolUI.row(description, NSView(), latest))
        for item in stack.arrangedSubviews { ToolUI.width(item, in: stack) }
        return stack
    }

    private static func tag(_ key: String, report r: HarnessPrompts) -> (String, String) {
        switch key {
        case "cache-friendly": (L10n.text("缓存友好"), L10n.text("缓存命中 ≥ 80%"))
        case "cache-misses": (L10n.text("缓存未命中多"), L10n.text("至少 5 次请求，缓存命中 < 40%"))
        case "lean": (L10n.text("起步轻"), L10n.text("固定输入 ≤ 窗口的 6%"))
        case "heavy-start": (L10n.text("起步重"), L10n.text("固定输入 ≥ 窗口的 20%"))
        case "mcp-heavy": (L10n.text("MCP 偏重"), L10n.text("MCP 定义 ≥ 5,000 Token 且占起步至少 30%"))
        case "tool-heavy": (L10n.text("工具结果多"), L10n.text("工具结果占输入至少 30%"))
        case "file-reader": (L10n.text("常读文件"), L10n.text("文件占输入至少 25%"))
        case "memory-heavy": (L10n.text("记忆偏重"), L10n.text("记忆占输入至少 10%"))
        case "fills-fast": (L10n.text("增长快"), L10n.text("每次正增长的中位数 ≥ 窗口的 3%"))
        case "near-full": (L10n.text("接近上限"), L10n.text("多请求会话最高占用 {value}，达到 85%", AnalyticsFormat.ratio(r.peakFill)))
        case "compacts": (L10n.text("有压缩迹象"), L10n.text("至少 20K 的输入降至上次的 60% 以下"))
        case "steady": (L10n.text("稳定"), L10n.text("至少 20 次调用，失败率 < 1%"))
        case "flaky": (L10n.text("不稳定"), L10n.text("至少 5 次调用，失败率 ≥ 10%"))
        default: (key, key)
        }
    }
}
