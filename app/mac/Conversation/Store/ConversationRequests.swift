import Combine
import Foundation
import AppKit
import VeluneBindings

/// Normal requests preserve submission order. Control actions can interrupt a
/// blocked send, but only one action per control channel may run at a time.
@MainActor
final class ConversationRequests: ObservableObject {
    enum Operation: String {
        case open = "打开会话"
        case openSideChat = "打开侧聊"
        case followCreation = "读取刚创建的会话"
        case refresh = "刷新会话"
        case send = "发送消息"
        case recoverContinuation = "恢复续接关联"
        case handoff = "移交会话控制权"
        case compact = "压缩上下文"
        case resume = "继续本轮"
        case steer = "引导本轮"
        case readEditingState = "读取消息编辑状态"
        case delete = "删除消息"
        case edit = "编辑消息"
        case fork = "复制会话"
        case replaceQueued = "编辑排队消息"
        case changeQueue = "更新发送队列"
        case sessionOption = "保存会话选项"
        case cancelSummary = "取消续接摘要"
        case cancelQueuedSend = "取消已排队的发送"
        case stopSubAgents = "停止后台工作"
        case dismissFailure = "忽略此提示"
        case stop = "停止本轮"
        #if VELUNE_DEV_CHECKS
        case check = "开发检查操作"
        #endif
    }

    enum Control { case preparation, execution }

    @Published private(set) var pending: [Operation: Int] = [:]
    @Published private var controls: Set<Control> = []
    private let queue = DispatchQueue(label: "local.velune.requests", qos: .userInitiated)
    private let controlQueue = DispatchQueue(label: "local.velune.control", qos: .userInitiated, attributes: .concurrent)

    func isBusy(_ control: Control) -> Bool { controls.contains(control) }

    fileprivate func claim(_ control: Control) -> Bool { controls.insert(control).inserted }
    fileprivate func release(_ control: Control) { controls.remove(control) }

    fileprivate func begin(_ operation: Operation) { pending[operation, default: 0] += 1 }

    fileprivate func end(_ operation: Operation) {
        if pending[operation] == 1 { pending[operation] = nil }
        else { pending[operation, default: 0] -= 1 }
    }

    fileprivate func schedule(transport: Transport?, telemetry: ClientTelemetry?, _ work: @escaping @Sendable () -> Void) {
        let queuedAt = ProcessInfo.processInfo.systemUptime
        queue.async {
            telemetry?.recordQueueWait(ProcessInfo.processInfo.systemUptime - queuedAt)
            ProblemWork.run(transport: transport, work)
        }
    }

    func runControl(transport: Transport? = nil, _ work: @escaping @Sendable () -> Void) {
        controlQueue.async { ProblemWork.run(transport: transport, work) }
    }

    #if VELUNE_DEV_CHECKS
    func simulate(_ operation: Operation, pending isPending: Bool) {
        pending[operation] = isPending ? 1 : nil
    }
    #endif
}

extension ConversationStore {
    private func requestProblemKey(_ name: Operation, scope: ProjectionScope) -> String? {
        let destination = scope.destination ?? scope.conversationID
        guard let destination else { return nil }
        let runtime = scope.context ?? scope.source ?? ""
        switch name {
        case .open, .refresh, .compact, .resume, .recoverContinuation, .stop, .stopSubAgents:
            return "request:\(name):\(runtime.utf8.count):\(runtime):\(destination)"
        default: return nil
        }
    }

    func performOnQueue(_ work: @escaping @Sendable () -> Void) {
        requests.schedule(transport: transport, telemetry: try? transport?.telemetryResult.get(), work)
    }
    @discardableResult
    func enqueueSnapshot(_ name: Operation, _ operation: @escaping () throws -> SnapshotResult, scope: ProjectionScope,
                                 prepare: () -> Void = {}, consumeReceipt: ((Result<SnapshotResult, Error>) -> Void)? = nil,
                                 onRejected: ((Error) -> Void)? = nil, onFailure: ((Error) -> Void)? = nil,
                                 presentFailure: ((Error) -> Bool)? = nil,
                                 reportsFailure: Bool = true,
                                 completion: @escaping (SnapshotResult) -> Void = { _ in }) -> Bool {
        enqueue(name, operation, prepare: prepare, consumeReceipt: consumeReceipt, onRejected: onRejected, onFailure: onFailure,
                presentFailure: presentFailure, reportsFailure: reportsFailure) { [weak self] value in
            self?.applySnapshotResult(value, scope: scope)
            completion(value)
        }
    }
    @discardableResult
    func requestControl(_ name: Operation, key: ConversationRequests.Control, operation: @escaping @Sendable () throws -> SnapshotResult?,
                                consumeReceipt: ((Result<SnapshotResult?, Error>) -> Void)? = nil) -> Bool {
        guard checkAdmission(name) else { return false }
        guard requests.claim(key) else {
            presentOperationNotice(L10n.text("同类控制请求尚未完成"), source: L10n.text(name.rawValue), presentWindow: false)
            return false
        }
        let scope = projectionScope()
        let activityKey = requestProblemKey(name, scope: scope)
        let device = device
        requests.runControl(transport: transport) { [weak self] in
            let result = Result { try operation() }
            ProblemWork.complete {
                consumeReceipt?(result)
                let visible = self.map { $0.generation == scope.storeGeneration && !$0.composerTargetClosed } ?? false
                switch result {
                case .success: if let activityKey { device.clearActivityProblem(activityKey) }
                case .failure(let error):
                    device.recordProblem(error, source: L10n.text(name.rawValue), activityKey: activityKey,
                                         presentWindow: visible, conversationID: scope.conversationID)
                }
                guard let self else { return }
                self.requests.release(key)
                guard visible else { return }
                switch result {
                case .success(let value):
                    if let value { self.applySnapshotResult(value, scope: scope) }
                    else { self.requestProjectionResync() }
                case .failure: break
                }
            }
        }
        return true
    }
    func checkAdmission(_ name: Operation, onRejected: ((Error) -> Void)? = nil) -> Bool {
        let reason: String
        if isShuttingDown { reason = L10n.text("设备正在关闭") }
        else if composerTargetClosed { reason = L10n.text("会话已关闭") }
        else { return true }
        let error = TransportError.rejected(reason)
        presentOperationNotice(reason, source: L10n.text(name.rawValue), presentWindow: false)
        onRejected?(error)
        return false
    }

    /// Rejection is synchronous. An admitted request delivers its receipt even after the tab
    /// is gone. Only the current view may apply the result or present an error.
    /// Pass `reportsFailure: false` when the receipt consumer settles and reports the failure itself.
    @discardableResult
    func enqueue<T: Sendable>(_ name: Operation, _ operation: @escaping () throws -> T,
                                      prepare: () -> Void = {}, consumeReceipt: ((Result<T, Error>) -> Void)? = nil,
                                      onRejected: ((Error) -> Void)? = nil, onFailure: ((Error) -> Void)? = nil,
                                      presentFailure: ((Error) -> Bool)? = nil,
                                      reportsFailure: Bool = true, apply: @escaping (T) -> Void) -> Bool {
        guard checkAdmission(name, onRejected: onRejected) else { return false }
        prepare()
        let revision = generation
        let problemScope = projectionScope(destination: pendingConversationID)
        let activityKey = requestProblemKey(name, scope: problemScope)
        let device = device
        requests.begin(name)
        performOnQueue { [weak self] in
            let result = Result { try operation() }
            ProblemWork.complete {
                self?.requests.end(name)
                consumeReceipt?(result)
                let visible = self.map { $0.generation == revision && !$0.composerTargetClosed } ?? false
                if reportsFailure {
                    switch result {
                    case .success: if let activityKey { device.clearActivityProblem(activityKey) }
                    case .failure(let error) where (error as? TransportError)?.isSubmissionCancelled != true:
                        device.recordProblem(error, source: L10n.text(name.rawValue), activityKey: activityKey,
                                             presentWindow: visible && (presentFailure?(error) ?? true),
                                             conversationID: problemScope.destination ?? problemScope.conversationID)
                    case .failure: break
                    }
                }
                guard let self else { return }
                defer {
                    if name == .refresh { self.refreshNextTurn() }
                    self.selectDeferredConversation()
                }
                guard visible else { return }
                switch result {
                case .success(let value): apply(value)
                case .failure(let failure):
                    onFailure?(failure)
                }
            }
        }
        return true
    }
}
