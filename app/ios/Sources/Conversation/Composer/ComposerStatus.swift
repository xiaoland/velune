import UIKit

struct ComposerStatus: Equatable {
    enum Recovery: Equatable {
        case outbox, reload, sync, chooseAgent, chooseModel, chooseProject, resume, cancelHandoff, takeover, retryAttachment(String), clearDraft

        var title: String {
            switch self {
            case .outbox: L10n.text("查看")
            case .reload: L10n.text("重新检查")
            case .sync: L10n.text("重试同步")
            case .chooseAgent: L10n.text("选择代理")
            case .chooseModel: L10n.text("选择模型")
            case .chooseProject: L10n.text("重选项目")
            case .resume: L10n.text("恢复 Velune 执行")
            case .cancelHandoff: L10n.text("取消交接")
            case .takeover: L10n.text("接管")
            case .retryAttachment: L10n.text("重试")
            case .clearDraft: L10n.text("清除草稿")
            }
        }
    }

    let message: String
    var recovery: Recovery?
    var failed = false
    var details: String?
}

extension ConversationModel {
    private var stoppableTurn: (DeliveredSnapshot, String, ComposerStopAction)? {
        guard let current = snapshot, let target = current.stopTarget, target != pendingStop,
              let action = stopAction else { return nil }
        return (current, target, action)
    }

    var canStopTurn: Bool { stoppableTurn != nil }

    func requestStop(from presenter: UIViewController?, deferred: Bool = false) {
        resolveStop(from: presenter, deferred: deferred)?()
    }

    func resolveStop(from presenter: UIViewController?, deferred: Bool = false) -> (() -> Void)? {
        guard let (current, target, action) = stoppableTurn else { return nil }
        if action.requiresConfirmation {
            guard let presenter else { return nil }
            return { self.confirmStop(action, observed: current, target: target, from: presenter, deferred: deferred) }
        }
        return { self.stop(current, deferred: deferred) }
    }

    private func confirmStop(_ action: ComposerStopAction, observed: DeliveredSnapshot, target: String,
                             from presenter: UIViewController, deferred: Bool) {
        let alert = UIAlertController(title: L10n.text("强制结束？"),
                                      message: L10n.text("强制结束运行连接，本轮结果未知，发送队列暂停"),
                                      preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: L10n.text("强制结束"), style: .destructive) { [weak self] _ in
            guard let self, self.stopAction == action, let live = self.snapshot,
                  live.stopTarget == target, live.contextRuntimeId == observed.contextRuntimeId,
                  live.conversation.id == observed.conversation.id else { return }
            self.stop(live, deferred: deferred)
        })
        var top = presenter
        while let next = top.presentedViewController { top = next }
        top.present(alert, animated: true)
    }

    func composerStatus(in browser: ConversationBrowserModel?, connection: String? = nil) -> ComposerStatus? {
        if let item = composer.attachmentImports.first(where: { $0.phase.issue != nil }), let issue = item.phase.issue {
            return .init(message: L10n.text("{0}：{1}", item.name, issue), recovery: .retryAttachment(item.id), failed: true)
        }
        if let file = composer.inputAttachments.first(where: { $0.deliveryIssue != nil }), let issue = file.deliveryIssue {
            return .init(message: L10n.text("{0}：{1}", file.name, L10n.diagnostic(issue)), failed: true)
        }
        if let connection { return .init(message: L10n.text("执行设备{value}，远端可能仍在运行。", connection), recovery: .reload) }
        if let owner = activeTakeover ?? snapshot?.followUp.externalController {
            let name = L10n.text(owner.name)
            var lines = [snapshot?.actions.inputAccess == .externalQueue
                ? L10n.text("发送后由 {value} 执行。", name)
                : L10n.text("当前由 {value} 控制，暂不能发送。", name)]
            if owner.usesOwnerSettings { lines.append(L10n.text("沿用持有方的模型、推理强度和权限。")) }
            if let reason = owner.takeover.unavailableReason { lines.append(L10n.diagnostic(reason)) }
            if let currentTakeoverFailure { lines.append(currentTakeoverFailure) }
            return .init(message: L10n.text("由 {value} 控制", name),
                recovery: owner.takeover.method != nil ? .takeover : nil, failed: currentTakeoverFailure != nil,
                details: lines.joined(separator: "\n\n"))
        }
        switch snapshot?.followUp.controlHandoff {
        case .released: return .init(message: L10n.text("控制权已交还，草稿可继续编辑"), recovery: .resume)
        case .releasing: return .init(message: L10n.text("正在交还控制权…"), recovery: .cancelHandoff)
        default: break
        }
        if let lock = composer.inputLockMessage {
            let choose = composer.needsAgentSelection && composer.canChooseAgent && browser?.agentChoices(for: self).isEmpty == false
            // Access locks clear on their own; only a missing agent has something to do.
            return .init(message: lock, recovery: choose ? .chooseAgent : nil)
        }
        if let harness = browser?.harness(runtimeID), let unavailable = harness.availabilityMessage {
            return .init(message: unavailable, recovery: composer.canChooseAgent ? .chooseAgent : nil)
        }
        if !composer.projectAvailable {
            if composer.destination.project != nil, composer.canChooseAgent, browser?.agentChoices(for: self).isEmpty == false {
                return .init(message: L10n.text("请为此项目选择执行代理。"), recovery: .chooseAgent)
            }
            return .init(message: L10n.text("所选项目已不可用，请刷新并重新选择"), recovery: .chooseProject)
        }
        if let failure = composer.composerFailure {
            if composer.targetWriteFailed {
                let canSelect = composer.canChooseAgent && browser?.agentChoices(for: self).isEmpty == false
                return .init(message: failure, recovery: canSelect ? .chooseAgent : .sync, failed: true)
            }
            return .init(message: L10n.text("草稿同步失败：{value}", failure), recovery: .sync, failed: true)
        }
        if snapshot?.runState == .stopping { return .init(message: L10n.text("正在停止…")) }
        if loading { return .init(message: L10n.text("正在打开会话…")) }
        if !isNew && snapshot == nil { return .init(message: L10n.text("会话未打开，暂时无法发送"), recovery: .reload) }
        if !composer.canEditTarget { return .init(message: L10n.text("正在同步输入"), recovery: .sync) }
        if browser?.loaded == false { return .init(message: L10n.text("正在读取代理和项目目录…")) }
        guard !busy, peer != "preview" else { return nil }
        if composer.nextTurn == nil && composer.primaryMode == .send {
            if composer.canChooseAgent, let browser, browser.canCreate, browser.harness(runtimeID)?.enabled != true,
               !browser.agentChoices(for: self).isEmpty {
                return .init(message: L10n.text("所选代理已不存在，请重新选择"), recovery: .chooseAgent)
            }
            return .init(message: L10n.text("正在读取执行配置…"), recovery: .reload)
        }
        if composer.permissionUnavailable {
            return .init(message: L10n.text("所选权限模式不可用，请重新选择"), recovery: .chooseModel)
        }
        if composer.modelUnavailable || composer.needsModelForEffort {
            let message: String
            if composer.modelUnavailable { message = composer.nextTurn?.unavailableModelMessage ?? L10n.text("所选模型不可用，请重新选择。") }
            else { message = L10n.text("所选推理强度不可用，请重新选择。") }
            return .init(message: message, recovery: composer.modelEntries.isEmpty ? .reload : .chooseModel)
        }
        guard composer.hasInput, composer.primarySubmit == nil, composer.attachmentImports.isEmpty else {
            return composer.isCodexDraft ? .init(message: L10n.text("来自 Codex 的草稿"), recovery: .clearDraft) : nil
        }
        if snapshot?.runState == .running && snapshot?.followUp.canQueue == false {
            return .init(message: L10n.text("本轮暂不支持排队，请在结束后发送"))
        }
        if snapshot?.pendingInteractions.isEmpty == false { return .init(message: L10n.text("请先处理当前运行时请求")) }
        return .init(message: composer.nextTurn == nil ? L10n.text("正在读取执行配置…") :
                        L10n.text("此会话当前不能提交消息。草稿可继续编辑。"), recovery: .reload)
    }
}

extension ConversationModel {
    /// Errors, handoff and stopping already have their own surfaces.
    var composerSessionPhase: String? {
        switch snapshot?.runState {
        case .running: L10n.text("正在运行")
        case .idle: L10n.text("空闲")
        default: nil
        }
    }

    var composerContextFraction: Double? {
        guard let usage = snapshot?.usage, let tokens = usage.contextTokens,
              let capacity = usage.contextWindow, capacity > 0 else { return nil }
        return Double(tokens) / Double(capacity)
    }

    private func composerHistoryText(_ id: String) -> String? {
        guard let message = message(id), message.role == .user || message.role == .client else { return nil }
        return message.plainText.nonEmpty
    }

    func canBrowseComposerHistory(_ direction: InputHistoryDirection) -> Bool {
        composer.canBrowseHistory(direction) &&
            snapshot?.messageIds.reversed().contains { composerHistoryText($0) != nil } == true
    }

    func browseComposerHistory(_ direction: InputHistoryDirection) -> Bool {
        guard composer.canBrowseHistory(direction), let snapshot else { return false }
        let history = snapshot.messageIds.reversed().compactMap { id in
            composerHistoryText(id).map { (id: id, text: $0) }
        }
        return composer.browseHistory(history, direction: direction)
    }
}
