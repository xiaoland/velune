import AppKit
import Combine
import Foundation
import VeluneBindings

@MainActor
final class ProviderAuthentication: ObservableObject {
    private weak var device: DeviceStore?
    private let applyConfiguration: (AuthenticationProgress) -> Void
    private var authenticationPollPending = false
    private var nextPoll: Task<Void, Never>?
    private var loginWork: ProblemWork?
    private var loginActivity: String?

    init(device: DeviceStore, applyConfiguration: @escaping (AuthenticationProgress) -> Void) {
        self.device = device
        self.applyConfiguration = applyConfiguration
    }

    @Published private(set) var authenticationRunning = false
    @Published private(set) var authenticationPrompt: PendingAuthenticationPrompt?
    @Published private(set) var authenticationNotifications: [AuthenticationNotification] = []
    @Published private(set) var authenticationResult: String?
    @Published var showsAuthentication = false

    func present(_ progress: AuthenticationProgress, gatewayID: String, providerID: String) {
        loginWork = ProblemWork.current
        loginActivity = "login:\(gatewayID.utf8.count):\(gatewayID):\(providerID)"
        authenticationPrompt = nil
        authenticationNotifications = []
        authenticationResult = nil
        showsAuthentication = true
        applyAuthentication(progress)
    }

    func applyAnswer(_ progress: AuthenticationProgress) {
        authenticationPrompt = nil
        applyAuthentication(progress)
    }

    func poll() {
        guard let device, authenticationRunning, !authenticationPollPending, !device.isShuttingDown, let transport = device.transport else { return }
        authenticationPollPending = true
        device.performOnQueue { [weak self] in
            let result = Result { try transport.authenticationPoll() }
            ProblemWork.complete {
                guard let self, let device = self.device else { return }
                self.authenticationPollPending = false
                switch result {
                case .success(let data): device.clearActivityProblem("authentication"); self.applyAuthentication(data)
                case .failure(let failure):
                    device.recordProblem(failure, source: L10n.text("读取登录进度"), activityKey: "authentication")
                    self.schedulePoll()
                }
            }
        }
    }
    func applyAuthentication(_ data: AuthenticationProgress) {
        guard let device else { return }
        authenticationRunning = data.running
        schedulePoll()
        applyConfiguration(data)
        for event in data.events {
            switch event {
            case .asked(let id, let prompt):
                authenticationPrompt = PendingAuthenticationPrompt(id: id, kind: prompt.kind, text: prompt.text, options: prompt.options)
            case .notified(let notification) where notification.kind == "prompt_cancelled":
                if authenticationPrompt?.id == notification.id { authenticationPrompt = nil }
            case .notified(let notification):
                authenticationNotifications.append(notification)
                if notification.kind == "url", let address = notification.url, let url = URL(string: address), url.scheme == "https" { NSWorkspace.shared.open(url) }
            case .finished(let ok, let error, let cancelled):
                if ok { device.invalidateProviderReports() }
                authenticationPrompt = nil
                authenticationResult = ok ? L10n.text("登录完成。") : cancelled ? L10n.text("登录已取消。") : nil
                if let loginActivity, let loginWork {
                    if ok { device.clearActivityProblem(loginActivity, work: loginWork) }
                    else if !cancelled {
                        device.recordProblem(TransportError.rejected(error ?? L10n.text("登录未完成。")), source: L10n.text("登录"),
                                             activityKey: loginActivity, presentWindow: true, work: loginWork)
                    }
                }
            }
        }
    }

    private func schedulePoll() {
        nextPoll?.cancel()
        guard authenticationRunning else { nextPoll = nil; return }
        nextPoll = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(600))
            guard !Task.isCancelled else { return }
            self?.nextPoll = nil
            self?.poll()
        }
    }
}
