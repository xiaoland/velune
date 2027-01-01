import SwiftUI
import UIKit

extension TranscriptTurn {
    var hasDetails: Bool {
        guard !isRunning else { return false }
        if let settings, [settings.runtimeId, settings.model, settings.effort, settings.permissionMode].contains(where: { $0?.isEmpty == false }) { return true }
        return usage != nil
    }
}

/// Runtime and model in one line, for the pointer tooltip.
func turnSummary(_ turn: TranscriptTurn, runtimeName: (String) -> String) -> String {
    let parts = [turn.settings?.runtimeId.map(runtimeName), turn.settings?.model, turn.settings?.effort]
    let summary = parts.compactMap { $0?.isEmpty == false ? $0 : nil }.joined(separator: L10n.text("，"))
    return summary.isEmpty ? L10n.text("本轮执行详情") : summary
}

/// Recorded values only: native records first, then what was sent. Nothing is inferred.
struct TurnDetailsView: View {
    let turn: TranscriptTurn
    let runtimeName: (String) -> String

    private var configuration: [(String, String)] {
        guard let settings = turn.settings else { return [] }
        let rows: [(String, String)?] = [
            settings.runtimeId.map(runtimeName).flatMap { $0.isEmpty ? nil : (L10n.text("运行时"), $0) },
            settings.model.flatMap { $0.isEmpty ? nil : (L10n.text("模型"), $0) },
            settings.effort.flatMap { $0.isEmpty ? nil : (L10n.text("推理强度"), $0) },
            settings.permissionMode.flatMap { $0.isEmpty ? nil : (L10n.text("权限"), $0) },
        ]
        return rows.compactMap { $0 }
    }
    private var usage: [(String, String, String?)] {
        guard let usage = turn.usage else { return [] }
        var rows: [(String, String, String?)] = []
        if let tokens = turnTokenDisplay(usage: usage) {
            rows.append((L10n.text("本轮 Token"), L10n.text(tokens.shown), tokens.exact))
        }
        if let context = usage.contextTokens {
            let used = compactTokens(value: context)
            let shown = usage.contextWindow.map { used + " / " + compactTokens(value: $0) } ?? used
            rows.append((L10n.text("结束时上下文"), shown, String(context)))
        }
        return rows
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(L10n.text("本轮执行详情")).font(.headline)
            if !configuration.isEmpty { section(L10n.text("执行配置"), configuration.map { ($0.0, $0.1, nil) }) }
            if !usage.isEmpty { section(L10n.text("Token 用量"), usage) }
        }
        .padding(18).frame(minWidth: 300, alignment: .leading)
        .presentationCompactAdaptation(.popover)
    }

    private func section(_ title: String, _ rows: [(String, String, String?)]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
            Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 4) {
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                    GridRow {
                        Text(row.0).foregroundStyle(.secondary)
                        if let exact = row.2 {
                            Text(row.1).gridColumnAlignment(.trailing)
                                .contextMenu { Button(L10n.text("复制")) { UIPasteboard.general.string = exact } }
                        } else {
                            Text(row.1).textSelection(.enabled).gridColumnAlignment(.trailing)
                        }
                    }.font(.callout)
                }
            }
        }
    }
}

/// The work header's trailing summary, as on the Mac: the agent and model
/// (with its reasoning effort); it opens the turn's execution details.
struct TurnSettingsBrief: View {
    let turn: TranscriptTurn
    let runtimeName: (String) -> String
    @State private var shown = false
    var body: some View {
        let settings = turn.settings
        let model = settings?.model.flatMap { $0.isEmpty ? nil : $0 }
        let effort = settings?.effort.flatMap { $0.isEmpty ? nil : $0 }
        let modelLabel = model.map { model in effort.map { L10n.text("{0}（{1}）", model, $0) } ?? model } ?? effort
        let runtime = settings?.runtimeId.map(runtimeName).flatMap { $0.isEmpty ? nil : $0 }
        let brief = [runtime, modelLabel].compactMap { $0 }.joined(separator: L10n.text("，"))
        Button { shown = true } label: {
            if brief.isEmpty { Image(systemName: "info.circle") }
            else { Text(brief).lineLimit(1).truncationMode(.middle) }
        }
        .buttonStyle(.borderless).quietHover()
        .accessibilityLabel(brief.isEmpty ? L10n.text("本轮执行详情") : L10n.text("本轮执行详情：{value}", brief))
        .popover(isPresented: $shown) { TurnDetailsView(turn: turn, runtimeName: runtimeName) }
    }
}
