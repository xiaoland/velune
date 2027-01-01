import Foundation
import Combine
import VeluneBindings

@MainActor final class ScheduledTasksModel: ObservableObject {
    let store: DeviceStore
    @Published private(set) var state: ScheduledTasksState?
    @Published private(set) var busy = false
    @Published private(set) var refreshing = false
    @Published var error: String?
    @Published private(set) var refreshError: String?
    private var queuedRefresh = false

    init(store: DeviceStore) { self.store = store }

    func follow() async {
        let changes = store.dataChanges([.scheduledTasks])
        refresh()
        for await _ in changes {
            guard !Task.isCancelled else { return }
            refresh()
        }
    }

    let refreshFeedback = ReloadFeedback()

    func refresh(manual: Bool = false) {
        if manual && refreshFeedback.phase == .reading { return }
        guard !store.isPreview else { return }
        if busy || refreshing {
            queuedRefresh = true
            return
        }
        guard store.transport != nil else {
            refreshError = L10n.text("暂时无法连接设备。")
            return
        }
        if manual { refreshFeedback.begin() }
        request(.list, feedback: manual ? refreshFeedback : nil)
    }

    func request(_ operation: ScheduledTasksOperation, feedback: ReloadFeedback? = nil, completed: ((ScheduledTasksState) -> Void)? = nil) {
        guard !busy else { return }
        let readsList = operation.effect == .refresh
        if readsList { refreshing = true } else { busy = true }
        store.runRequest({ try $0.scheduledTasks(operation) }) { [weak self] result in
            guard let self else { return }
            if readsList { self.refreshing = false } else { self.busy = false }
            feedback?.finish(succeeded: (try? result.get()) != nil)
            switch result {
            case .success(let state):
                self.apply(state, from: operation)
                completed?(state)
            case .failure(let error):
                let detail = AppProblem.failure(error, source: L10n.text("定时任务")).localizedDetail
                if readsList { self.refreshError = detail } else { self.error = detail }
            }
            self.runQueuedRefresh()
        }
    }

    func apply(_ result: ScheduledTasksState, from operation: ScheduledTasksOperation) {
        switch operation.effect {
        case .refresh: state = result; refreshError = nil
        case .mutation: state = result; error = nil
        case .preview: error = nil
        }
    }

    private func runQueuedRefresh() {
        guard queuedRefresh, !busy, !refreshing else { return }
        queuedRefresh = false
        refresh()
    }
}

extension ScheduledTarget {
    var runtimeID: String { switch self { case .newConversation(let id, _, _), .existingConversation(let id, _): id } }
}
extension ModelSelection {
    var scheduleName: String { switch self { case .managed(let key): key; case .native(_, let model): model } }
}
extension ScheduledTaskStatus {
    var title: String { switch self { case .paused: L10n.text("已暂停"); case .active: L10n.text("已启用"); case .needsConfiguration: L10n.text("需要处理") } }
    var iconName: String { switch self { case .active: "circle.fill"; case .paused: "circle"; case .needsConfiguration: "exclamationmark.triangle.fill" } }
}
extension ScheduledTask {
    var listDetail: String { if status == .active, let next = nextRunAtUnixMs { return L10n.text("下次 {value}", scheduleDate(next, zone: timeZone)) }; return status.title }
}
extension ScheduledRunPhase {
    var title: String { switch self { case .waiting: L10n.text("等待执行"); case .dispatching: L10n.text("正在派发"); case .running: L10n.text("运行中"); case .completed: L10n.text("已完成"); case .failed: L10n.text("失败"); case .outcomeUnknown: L10n.text("结果待核查"); case .skipped: L10n.text("已跳过") } }
}

func scheduleDate(_ ms: Int64, zone: String) -> String {
    let formatter = DateFormatter()
    formatter.dateStyle = .medium; formatter.timeStyle = .short; formatter.timeZone = TimeZone(identifier: zone)
    return formatter.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
}

@MainActor func scheduleModelName(_ selection: ModelSelection, store: DeviceStore) -> String {
    if case .managed(let key) = selection {
        for provider in store.gateway.providers {
            if let model = provider.models.first(where: { $0.recordKey == key }) {
                return L10n.text("{0}（{1}）", model.displayName, provider.name)
            }
        }
    }
    return selection.scheduleName
}
