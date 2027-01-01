import SwiftUI

extension RuntimeFailureKind {
    var title: String {
        switch self {
        case .serverOverloaded: L10n.text("服务器繁忙")
        case .rateLimited: L10n.text("请求受频率限制")
        case .unauthorized: L10n.text("登录已失效")
        case .quotaExceeded: L10n.text("额度已用尽")
        case .modelUnavailable: L10n.text("所选模型不可用")
        case .inputTooLarge: L10n.text("输入超出上下文上限")
        case .other: L10n.text("代理执行失败")
        }
    }
}

func conversationFailure(_ error: Error) -> String {
    let detail = mobileError(error)
    switch error as? BindingError {
    case .Diagnostic(_, _, _, _, _, .outcomeUnknown, _):
        return [L10n.text("请求可能已受理，结果未确认"), detail].joined(separator: "\n")
    default: return detail
    }
}

struct ConversationStatus: Equatable {
    let connection: String?
    let failure: String?
    let recovery: FailureNotice?
    let stopping: Bool
    let canStop: Bool
    let busy: Bool

    @MainActor init(model: ConversationModel, connection: String?, dismissed: Notice? = nil) {
        let connection = model.snapshot?.followUp.guestConnectionLost == true
            ? L10n.text("与客机的连接已断开。客机可能仍在执行。") : connection
        recovery = model.runtimeRecovery
        // A catalog failure belongs to the composer, which offers the retry.
        let shown = model.failure == model.composer.catalog.catalogFailure ? nil : model.failure
        let hide = dismissed == Notice(connection: connection, failure: shown)
        self.connection = hide ? nil : connection
        failure = hide ? nil : shown
        stopping = model.snapshot?.runState == .stopping
        busy = model.busy || model.composer.discardingDraft
        canStop = model.canStopTurn && !stopping
    }

    var prioritizesFailure: Bool { failure == nil && connection == nil && recovery != nil }

    struct Notice: Equatable {
        let connection: String?
        let failure: String?
    }

    var notice: Notice? {
        guard connection != nil || failure != nil else { return nil }
        return Notice(connection: connection, failure: failure)
    }
}


struct ManualTranscriptRefreshView: View {
    let state: ManualTranscriptRefresh

    var body: some View {
        HStack(spacing: 8) {
            if state == .running {
                ProgressView().controlSize(.small)
                Text(L10n.text("正在重新读取会话…"))
            } else {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                Text(L10n.text("会话已重新读取"))
            }
        }
        .font(.footnote).padding(.horizontal, 12).padding(.vertical, 7)
        .background(Color(.secondarySystemBackground), in: Capsule())
        .accessibilityElement(children: .combine)
    }
}

struct RuntimeRecoveryView: View {
    let state: ConversationStatus
    let stop: () -> Void
    let reload: () -> Void
    let dismiss: () -> Void
    @State private var expanded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Button { expanded.toggle() } label: {
                    HStack(spacing: 8) {
                        Image(systemName: state.connection == nil ? "exclamationmark.circle" : "wifi.exclamationmark")
                            .foregroundStyle(.orange)
                        VStack(alignment: .leading, spacing: 2) {
                            if let message = state.failure ?? state.connection ?? state.recovery?.failure.title {
                                Text(message).lineLimit(expanded ? nil : 2).multilineTextAlignment(.leading)
                            }
                            if let retry = state.recovery?.retry {
                                // Only the countdown needs a clock. Retry state comes from the transcript.
                                if case .waiting = retry, !state.stopping {
                                    TimelineView(.periodic(from: .now, by: 1)) { context in
                                        Text(status(at: context.date)).monospacedDigit()
                                    }
                                } else { Text(status(at: .now)) }
                            }
                        }.frame(maxWidth: .infinity, alignment: .leading)
                        Image(systemName: expanded ? "chevron.up" : "chevron.down").font(.caption)
                    }.contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityIdentifier("conversation-status")
                Button(action: dismiss) { Image(systemName: "xmark").frame(width: 32, height: 36) }
                    .accessibilityLabel(L10n.text("仅隐藏提示"))
                    .help(L10n.text("隐藏此提示，代理继续执行；错误记录仍保留在工作过程中"))
            }
            if expanded {
                if state.failure != nil, let connection = state.connection { Text(connection) }
                if let detail = state.recovery?.detail {
                    Text(L10n.diagnostic(detail)).textSelection(.enabled)
                }
                HStack {
                    if state.recovery?.active == true {
                        Button(state.stopping ? L10n.text("正在停止…") : L10n.text("停止重试"), action: stop)
                            .disabled(!state.canStop)
                    }
                    Button(L10n.text("重新读取"), action: reload)
                }.buttonStyle(.bordered)
            }
        }
        .font(.footnote).padding(.horizontal, 12).padding(.vertical, 5)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    private func status(at date: Date) -> String {
        if state.stopping { return L10n.text("正在停止自动重试…") }
        switch state.recovery?.retry {
        case .waiting(let attempt, let maximum, let at):
            let seconds = max(Int(ceil(Double(at) / 1000 - date.timeIntervalSince1970)), 0)
            return seconds > 0 ? L10n.text("将在 {0} 秒后自动重试（第 {1}/{2} 次）", seconds, attempt, maximum) : L10n.text("正在开始自动重试（第 {0}/{1} 次）", attempt, maximum)
        case .attempted(let attempt, let maximum): return L10n.text("正在自动重试（第 {0}/{1} 次）", attempt, maximum)
        case .native: return L10n.text("代理正在自动重试")
        case .exhausted(let attempts): return L10n.text("自动重试已用尽，共 {value} 次", attempts)
        case .cancelled: return L10n.text("自动重试已停止")
        case .recovered: return L10n.text("重试成功，已恢复")
        case nil: return L10n.text("当前没有待进行的自动重试")
        }
    }
}
