import AppKit

@MainActor final class ProviderAuthenticationController: NSViewController {
    private let store: DeviceStore
    private let close: () -> Void
    private var promptID: String?
    private var answer = ""
    private var submit: ToolButton?
    private lazy var observation = ToolObservation { [weak self] in self?.refresh() }
    private var rendered: [String] = []

    init(store: DeviceStore, dismiss: @escaping () -> Void) {
        self.store = store
        close = dismiss
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = NSView()
        observation.watch(store)
        refresh()
    }

    private func refresh() {
        let state = store.authentication
        let prompt = state.authenticationPrompt
        let notices = state.authenticationNotifications
        let values = notices.flatMap { [$0.text, $0.instructions, $0.userCode, $0.url, $0.verificationUri].compactMap { $0 } }
            + [prompt?.id ?? "", state.authenticationResult ?? "", String(store.authenticationRunning)]
        if values == rendered {
            submit?.isEnabled = !answer.isEmpty && !store.isSubmittingProviderLogin
            return
        }
        rendered = values
        if prompt?.id != promptID { answer = ""; promptID = prompt?.id }
        let form = SettingsFormView()
        form.section(L10n.text("认证来源登录"))
        for notice in notices {
            if let text = notice.text { form.note(L10n.diagnostic(text)) }
            if let instructions = notice.instructions { form.note(L10n.diagnostic(instructions)) }
            if let code = notice.userCode {
                let label = ToolUI.label(code)
                label.isSelectable = true
                form.row(L10n.text("验证码"), label)
            }
            if let address = notice.url ?? notice.verificationUri, let url = URL(string: address), url.scheme == "https" {
                form.add(ToolButton(L10n.text("在浏览器中继续")) { NSWorkspace.shared.open(url) })
            }
        }
        if let prompt {
            form.note(L10n.diagnostic(prompt.text))
            if let options = prompt.options {
                form.row(L10n.text("选择"), ToolPicker([L10n.text("请选择")] + options.map { L10n.text($0.label) }, selected: options.firstIndex { $0.id == answer }.map { $0 + 1 } ?? 0) { [weak self] index in
                    self?.setAnswer(index == 0 ? "" : options[index - 1].id)
                })
            } else {
                form.row(L10n.text("输入"), SettingsControls.field(L10n.text("输入"), value: answer, secure: prompt.kind == "secret") { [weak self] in self?.setAnswer($0) })
            }
            let button = ToolButton(L10n.text("继续"), key: "\r") { [weak self] in
                guard let self, !answer.isEmpty, !store.isSubmittingProviderLogin else { return }
                store.answerAuthentication(id: prompt.id, value: answer)
                setAnswer("")
            }
            submit = button
            button.isEnabled = !answer.isEmpty && !store.isSubmittingProviderLogin
            form.add(button)
        } else { submit = nil }
        if let result = state.authenticationResult { form.note(L10n.diagnostic(result)) }
        let done = store.authenticationRunning ? ToolButton(L10n.text("取消登录")) { [weak self] in self?.store.cancelAuthentication() }
            : ToolButton(L10n.text("完成"), key: "\r") { [weak self] in
                self?.store.authentication.showsAuthentication = false
                self?.close()
            }
        let page = ProviderSettingsLayout.page(SettingsControls.scroll(form, inset: 6), footer: ToolUI.row(NSView(), done))
        view.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(page, in: view)
    }

    private func setAnswer(_ value: String) {
        answer = value
        submit?.isEnabled = !value.isEmpty && !store.isSubmittingProviderLogin
    }
}
