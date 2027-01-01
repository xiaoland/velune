import AppKit
import Combine
import VeluneBindings

@MainActor
final class CohubAuthController {
    let view = SettingsFormView()
    let runtimeID: String
    let store: DeviceStore
    let openVerification: (URL) -> Void
    var statusChanged: ((Bool) -> Void)?
    var status: RuntimeAuthenticationStatus? {
        didSet {
            refresh()
            if oldValue?.authenticated != status?.authenticated { statusChanged?(status?.authenticated == true) }
        }
    }
    private(set) var progress: RuntimeAuthenticationProgress?
    private enum Action: String {
        case inspect = "检查 Cohub 登录状态"
        case start = "启动 Cohub 登录"
        case logout = "退出 Cohub 登录"
        case cancel = "取消 Cohub 登录"
    }
    private var operation: (id: UUID, action: Action)?
    private var error: String?
    private var didOpenVerificationPage = false
    private var pollTask: Task<Void, Never>?
    private var unavailableReason: String?
    private let allowsLogout: Bool
    private var observation: AnyCancellable?

    init(store: DeviceStore, runtimeID: String, allowsLogout: Bool = true,
         openVerification: @escaping (URL) -> Void = { NSWorkspace.shared.open($0) }) {
        self.store = store
        self.runtimeID = runtimeID
        self.allowsLogout = allowsLogout
        self.openVerification = openVerification
        observation = store.$pendingOperations.combineLatest(store.$isShuttingDown)
            .dropFirst().receive(on: DispatchQueue.main).sink { [weak self] _ in self?.refresh() }
        refresh()
    }

    func setUnavailableReason(_ reason: String?) {
        guard unavailableReason != reason else { return }
        unavailableReason = reason
        refresh()
    }

    func stop() {
        if operation?.action == .start || progress != nil { cancel() }
    }

    func inspect() {
        let request = begin(.inspect)
        store.inspectRuntimeAuthentication(runtimeID) { [weak self] result in
            guard let self, let status = finish(request, result) else { return }
            self.status = status
        }
    }

    func start() {
        pollTask?.cancel()
        pollTask = nil
        progress = nil
        didOpenVerificationPage = false
        let request = begin(.start)
        store.startRuntimeAuthentication(runtimeID) { [weak self] result in
            guard let self, let progress = finish(request, result) else { return }
            guard !progress.completed else {
                finishAuthorization(progress)
                return
            }
            present(progress)
            poll()
        }
    }

    private func poll() {
        pollTask = Task { @MainActor [weak self, store, runtimeID] in
            while !Task.isCancelled {
                let interval = max(1, Int(self?.progress?.pollIntervalSeconds ?? 1))
                try? await Task.sleep(for: .seconds(interval))
                guard !Task.isCancelled, self != nil else { return }
                do {
                    let next = try await store.pollRuntimeAuthentication(runtimeID)
                    guard !Task.isCancelled, let self else { return }
                    if next.completed {
                        pollTask = nil
                        finishAuthorization(next)
                        return
                    }
                    present(next)
                } catch let failure {
                    guard !Task.isCancelled, let self else { return }
                    cancel()
                    error = AppProblem.failure(failure, source: "轮询 Cohub 登录状态").localizedDetail
                    refresh()
                    return
                }
            }
        }
    }

    private func finishAuthorization(_ completion: RuntimeAuthenticationProgress) {
        progress = nil
        if completion.authenticated { inspect() }
        else {
            error = completion.message.map { L10n.diagnostic($0) } ?? L10n.text("登录未完成。")
            refresh()
        }
    }

    func present(_ progress: RuntimeAuthenticationProgress) {
        error = nil
        let changed = self.progress != progress
        self.progress = progress
        if !didOpenVerificationPage, let url = Self.verificationURL(progress) {
            didOpenVerificationPage = true
            openVerification(url)
        }
        if changed { refresh() }
    }

    func cancel() {
        pollTask?.cancel()
        pollTask = nil
        progress = nil
        let request = begin(.cancel)
        store.cancelRuntimeAuthentication(runtimeID) { [weak self] result in
            guard let self, finish(request, result) != nil else { return }
            refresh()
        }
    }

    private func logout() {
        let request = begin(.logout)
        store.logoutRuntimeAuthentication(runtimeID) { [weak self] result in
            guard let self, let status = finish(request, result) else { return }
            self.status = status
        }
    }

    private func begin(_ action: Action) -> UUID {
        let id = UUID()
        operation = (id, action)
        error = nil
        refresh()
        return id
    }

    private func finish<T>(_ id: UUID, _ result: Result<T, Error>) -> T? {
        guard let operation, operation.id == id else { return nil }
        self.operation = nil
        switch result {
        case .success(let value): return value
        case .failure(let failure):
            error = AppProblem.failure(failure, source: operation.action.rawValue).localizedDetail
            refresh()
            return nil
        }
    }

    private func refresh() {
        view.clear()

        if let status, progress == nil {
            let account = status.authenticated ? (status.accountLabel ?? status.userId ?? L10n.text("已登录")) : L10n.text("未登录")
            view.row(L10n.text("登录状态"), selectable(account))
            view.row(L10n.text("API 端点"), selectable(status.apiBaseUrl))
            if let detail = status.detail, !detail.isEmpty { addNote(L10n.diagnostic(detail)) }
        }
        if operation?.action == .start {
            showWaiting(L10n.text("正在发起 Cohub 登录…"), cancellable: true)
        } else if let progress {
            showProgress(progress)
        } else if operation != nil {
            showWaiting(L10n.text("正在更新 Cohub 登录状态…"))
        }
        if let unavailableReason { addNote(unavailableReason) }
        if let error { addNote(error, error: true) }

        guard progress == nil else { return }
        let login = SettingsControls.button(status?.authenticated == true ? L10n.text("重新登录") : L10n.text("登录 Cohub")) { [weak self] in self?.start() }
        let inspect = SettingsControls.button(L10n.text("重新检查")) { [weak self] in self?.inspect() }
        let actions = ToolUI.row(login, inspect)
        if allowsLogout, status?.canLogout == true {
            actions.addArrangedSubview(SettingsControls.button(L10n.text("退出登录")) { [weak self] in self?.logout() })
        }
        let reason: String?
        if let unavailableReason { reason = unavailableReason }
        else if store.isShuttingDown || store.transport == nil || store.isPreview {
            reason = L10n.text("连接执行设备后可管理 Cohub 登录。")
        } else if operation != nil { reason = L10n.text("Cohub 登录操作正在进行。") }
        else if store.isPerforming(.runtimeLogin) || store.isPerforming(.runtimeLogout) { reason = L10n.text("正在更新配置。") }
        else { reason = nil }
        for case let button as NSButton in actions.arrangedSubviews {
            ToolUI.availability(button, blocked: reason)
        }
        actions.addArrangedSubview(NSView())
        view.add(actions)
    }

    private func showProgress(_ progress: RuntimeAuthenticationProgress) {
        if let code = progress.userCode, !code.isEmpty {
            let label = selectable(code)
            label.font = .monospacedSystemFont(ofSize: NSFont.systemFontSize, weight: .semibold)
            label.textColor = .labelColor
            let copy = SettingsControls.button(L10n.text("复制验证码")) {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(code, forType: .string)
            }
            view.row(L10n.text("设备验证码"), ToolUI.row(label, NSView(), copy))
        }
        let url = Self.verificationURL(progress)
        if let url {
            let field = selectable(url.absoluteString)
            let open = SettingsControls.button(L10n.text("打开验证页面")) { [weak self] in self?.openVerification(url) }
            view.row(L10n.text("验证地址"), ToolUI.row(field, NSView(), open))
        }
        let fallback = url == nil ? L10n.text("正在等待设备授权信息…") : L10n.text("正在等待浏览器完成登录…")
        let message = [progress.instructions, progress.message].compactMap { $0 }.first { !$0.isEmpty }
        showWaiting(message.map { L10n.diagnostic($0) } ?? fallback, cancellable: true)
    }

    private func showWaiting(_ message: String, cancellable: Bool = false) {
        let spinner = NSProgressIndicator()
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.startAnimation(nil)
        let status = SettingsControls.label(message, secondary: true)
        status.isSelectable = true
        let row = ToolUI.row(spinner, status, NSView())
        if cancellable {
            row.addArrangedSubview(SettingsControls.button(L10n.text("取消登录")) { [weak self] in self?.cancel() })
        }
        view.add(row)
    }

    private func addNote(_ message: String, error: Bool = false) {
        let label = SettingsControls.label(message, secondary: !error)
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        if error { label.textColor = .systemRed }
        label.isSelectable = true
        view.add(label)
    }

    private func selectable(_ value: String) -> NSTextField {
        let label = ToolUI.label(value, secondary: true)
        label.toolTip = value
        label.isSelectable = true
        label.lineBreakMode = .byTruncatingMiddle
        return label
    }

    static func verificationURL(_ progress: RuntimeAuthenticationProgress) -> URL? {
        [progress.verificationUriComplete, progress.verificationUri].compactMap { raw -> URL? in
            guard let raw, let url = URL(string: raw), url.host != nil,
                  let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "http" else { return nil }
            return url
        }.first
    }
}
