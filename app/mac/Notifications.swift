import AppKit
import OSLog
@preconcurrency import UserNotifications
import VeluneBindings

struct ConversationNotificationTarget: Equatable {
    let conversationID: String
    let peerID: String?

    var userInfo: [String: String] {
        ["conversationID": conversationID, "deviceID": peerID ?? ""]
    }

    var requestIdentifier: String {
        let device = peerID ?? ""
        return "conversation:\(device.utf8.count):\(device):\(conversationID)"
    }

    init(conversationID: String, peerID: String?) {
        self.conversationID = conversationID
        self.peerID = peerID
    }

    init?(userInfo: [AnyHashable: Any]) {
        guard let conversation = userInfo["conversationID"] as? String, !conversation.isEmpty,
              let device = userInfo["deviceID"] as? String else { return nil }
        self.init(conversationID: conversation, peerID: device.isEmpty ? nil : device)
    }
}

@MainActor
final class ConversationNotificationRouter: NSObject, UNUserNotificationCenterDelegate {
    static let shared = ConversationNotificationRouter()
    private nonisolated static let logger = Logger(subsystem: "local.velune", category: "notifications")
    private struct Source { weak var notifier: ConversationNotifier? }
    private var sources: [String: Source] = [:]

    private override init() {
        super.init()
        UNUserNotificationCenter.current().delegate = self
        NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                for source in self.sources.values { source.notifier?.clearUnseenFinished() }
                self.updateBadge()
            }
        }
    }

    fileprivate func register(_ notifier: ConversationNotifier, application: DeviceStore) {
        sources[application.peerID ?? ""] = Source(notifier: notifier)
    }

    private var applications: [DeviceStore] {
        sources = sources.filter { $0.value.notifier?.application != nil }
        return sources.values.compactMap { $0.notifier?.application }
    }

    private func application(peerID: String?) -> DeviceStore? {
        if let hub = DeviceHub.shared {
            guard let peerID else { return hub.localStore }
            guard let contact = hub.state?.contacts.first(where: { $0.peerId == peerID && $0.hostsSessions && !$0.paused }),
                  case .confirmed = contact.confirmation else { return nil }
            return hub.store(for: peerID)
        }
        return applications.first { $0.peerID == peerID }
    }

    @discardableResult func open(userInfo: [AnyHashable: Any]) -> Bool {
        let store: DeviceStore?
        let conversationID: String
        if let target = ConversationNotificationTarget(userInfo: userInfo) {
            conversationID = target.conversationID
            store = application(peerID: target.peerID)
        } else {
            guard userInfo["deviceID"] == nil,
                  let id = userInfo["conversationID"] as? String, !id.isEmpty else { return false }
            conversationID = id
            let candidates = applications.filter { application in
                application.conversations.contains { $0.id == id }
                    || application.runningConversationIDs.contains(id)
                    || application.waitingConversationIDs.contains(id)
                    || ConversationWindowModel.liveWindows.contains { $0.tab(showing: application.address(of: id)) != nil }
            }
            store = candidates.count == 1 ? application(peerID: candidates[0].peerID) : nil
        }
        guard let store else {
            (DeviceHub.shared?.localStore ?? applications.first { $0.peerID == nil })?
                .presentOperationNotice(L10n.text("通知的设备无法确定或已不可用，请从会话列表打开目标会话。"), source: L10n.text("打开通知"))
            return false
        }
        store.showConversation(conversationID)
        return true
    }

    fileprivate func post(_ request: UNNotificationRequest) {
        let center = UNUserNotificationCenter.current()
        center.requestAuthorization(options: [.alert, .sound]) { granted, error in
            if let error = error as NSError? {
                Self.logger.error("Notification authorization failed: \(error.domain, privacy: .public) (\(error.code))")
            }
            guard granted else { return }
            center.add(request) { error in
                if let error = error as NSError? {
                    Self.logger.error("Notification submission failed: \(error.domain, privacy: .public) (\(error.code))")
                }
            }
        }
    }

    var badgeCount: Int {
        _ = applications
        return sources.values.reduce(0) { $0 + ($1.notifier?.attentionCount ?? 0) }
    }

    fileprivate func updateBadge() {
        guard NSApp.activationPolicy() != .prohibited else { return }
        DockBadge.shared.attentionCount = badgeCount
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier else { return }
        await MainActor.run {
            NSApp.activate()
            open(userInfo: response.notification.request.content.userInfo)
        }
    }
}

@MainActor
final class ConversationNotifier {
    fileprivate weak var application: DeviceStore?
    private let submit: (UNNotificationRequest) -> Void
    private var pendingCounts: [String: UInt32] = [:]
    private var unseenFinished: Set<String> = []

    init(application: DeviceStore, submit: ((UNNotificationRequest) -> Void)? = nil) {
        self.application = application
        let router = ConversationNotificationRouter.shared
        self.submit = submit ?? router.post
        router.register(self, application: application)
    }

    func observe(_ activity: ConversationActivity) {
        var counts: [String: UInt32] = [:]
        for item in activity.sessions where item.attentionCount > 0 {
            counts[item.conversationId] = item.attentionCount
            if item.attentionCount > pendingCounts[item.conversationId, default: 0] {
                post(conversationID: item.conversationId, runtimeID: item.contextRuntimeId, body: L10n.text("等待你的确认"))
            }
        }
        pendingCounts = counts
        for turn in activity.finished where !turn.silent {
            let body: String
            switch turn.outcome {
            case .completed: body = L10n.text("已完成")
            case .failed: body = L10n.text("执行失败，打开会话查看原因")
            case .cancelled: continue
            }
            if !NSApp.isActive { unseenFinished.insert(turn.conversationId) }
            post(conversationID: turn.conversationId, runtimeID: turn.contextRuntimeId, body: body)
        }
        ConversationNotificationRouter.shared.updateBadge()
    }

    func observe(_ alert: QuotaAlert) {
        guard let application, let provider = application.providers.first(where: { $0.id == alert.providerId }) else { return }
        let usesAntigravity = provider.authenticationSource == .antigravityCli
        let window = alert.windowId.map { QuotaPresentation.windowName($0) } ?? L10n.text("额度")
        let body: String
        switch alert.kind {
        case .capReached:
            body = L10n.text("{0}{1}，直到额度回到上限以内。", window, QuotaPresentation.ceiling(alert.maxUsedPercent ?? 100, application.usageDisplay, reached: true))
        case .exhausted:
            body = L10n.text("{value}已用完；额外额度尚未完整查询，实际可用性以服务商响应为准。", window)
        case .unavailable:
            body = QuotaStatusText.limitedObservation
        }
        let content = UNMutableNotificationContent()
        content.title = provider.name
        content.subtitle = usesAntigravity ? L10n.text("执行目标额度提醒") : L10n.text("额度提醒")
        content.body = body
        let device = application.peerID ?? ""
        let request = UNNotificationRequest(identifier: "quota:\(device.utf8.count):\(device):\(alert.providerId):\(alert.kind):\(alert.windowId ?? "")", content: content, trigger: nil)
        submit(request)
    }

    fileprivate var attentionCount: Int { Set(pendingCounts.keys).union(unseenFinished).count }

    fileprivate func clearUnseenFinished() {
        unseenFinished.removeAll()
    }

    private func post(conversationID: String, runtimeID: String, body: String) {
        guard let application, !application.isShowingConversation(conversationID) else { return }
        let content = UNMutableNotificationContent()
        content.title = application.conversations.first { $0.id == conversationID }?.title ?? L10n.text("会话")
        if let runtime = application.runtimeInstances.first(where: { $0.id == runtimeID }) { content.subtitle = runtime.name }
        content.body = body
        content.sound = .default
        let target = ConversationNotificationTarget(conversationID: conversationID, peerID: application.peerID)
        content.userInfo = target.userInfo
        let request = UNNotificationRequest(identifier: target.requestIdentifier, content: content, trigger: nil)
        submit(request)
    }
}
