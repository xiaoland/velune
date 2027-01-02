import AppKit
import VeluneBindings

@MainActor
final class EnvironmentConnectionFields {
    private let store: DeviceStore
    private var lookupID: UUID?
    private var lookupProblem: AppProblem?
    private var sandboxes: [CloudflareSandboxListItem]?
    private weak var fetchButton: NSButton?
    private weak var picker: NSPopUpButton?
    private weak var sandboxMessage: NSTextField?
    private weak var sandboxError: NSView?

    init(store: DeviceStore) { self.store = store }

    @discardableResult
    func add(to form: SettingsFormView, draft: AgentRuntimeDraft, guided: Bool, token: String?,
             enabled: Bool = true, refresh: @escaping () -> Void,
             change: @escaping (WritableKeyPath<AgentRuntimeDraft, String>, String) -> Void,
             cageLocal: @escaping (Bool) -> Void, loopback: @escaping (Bool) -> Void,
             changeToken: @escaping (String) -> Void = { _ in }) -> DisclosureSectionView? {
        form.input(L10n.text("名称"), draft.name, prompt: L10n.text("为此运行环境命名"), id: "agent-runtime-name") { change(\.name, $0) }
            .isEnabled = enabled
        let usesSSH = draft.usesSSH
        switch draft.kind {
        case .local, .cohubRuntime: return nil
        case .ssh, .claudeCage:
            form.section(draft.kind == .claudeCage ? L10n.text("连接 Cage") : L10n.text("SSH 连接"))
            if draft.kind == .claudeCage {
                form.choice(L10n.text("连接方式"), [L10n.text("自动连接"), L10n.text("指定 SSH 目标")], selected: draft.cageLocal ? 0 : 1,
                            id: "agent-runtime-cage-connection") {
                    cageLocal($0 == 0)
                    refresh()
                }.isEnabled = enabled
            }
            if usesSSH {
                form.input(L10n.text("SSH 目标"), draft.destination, prompt: L10n.text("user@host 或 SSH 别名"),
                           id: "agent-runtime-ssh-destination") { change(\.destination, $0) }.isEnabled = enabled
            }
            if draft.kind == .claudeCage {
                form.input(L10n.text("Cage 程序"), draft.cageBinary, prompt: usesSSH ? L10n.text("可选绝对路径") : L10n.text("执行设备上的绝对路径")) {
                    change(\.cageBinary, $0)
                }.isEnabled = enabled
            }
            if !usesSSH {
                form.note(L10n.text("由 Cage 自动建立 SSH 连接，需 0.2.2 或更高版本。"))
            } else if guided {
                form.note(L10n.text("请先在执行设备上完成 SSH 登录和主机密钥校验。"))
            }
        case .cloudflareSandbox:
            form.section(draft.kind.runtimeTitle)
            addCloudflare(to: form, draft: draft, token: token, guided: guided, enabled: enabled,
                          refresh: refresh, change: change, changeToken: changeToken)
        }

        let advanced = SettingsFormView()
        if usesSSH {
            advanced.input(L10n.text("SSH 程序"), draft.binary) { change(\.binary, $0) }.isEnabled = enabled
            advanced.input(L10n.text("端口"), draft.port, prompt: L10n.text("沿用 SSH 配置")) { change(\.port, $0) }.isEnabled = enabled
        }
        if draft.kind == .claudeCage && usesSSH {
            advanced.input(L10n.text("配置或实例"), draft.profileOrInstance, prompt: L10n.text("可选")) { change(\.profileOrInstance, $0) }
                .isEnabled = enabled
            let toggle = SettingsControls.toggle(L10n.text("允许代理通过 SSH 连接回 Velune"), value: draft.allowHostLoopbackTunnel, change: loopback)
            toggle.setAccessibilityIdentifier("agent-runtime-host-loopback")
            toggle.isEnabled = enabled
            advanced.add(toggle)
        }
        advanced.input(L10n.text("托管 HOME 根目录"), draft.managedHomeRoot, prompt: L10n.text("远端绝对路径（可选）")) {
            change(\.managedHomeRoot, $0)
        }.isEnabled = enabled
        advanced.input(L10n.text("辅助资源目录"), draft.remoteResourcesDirectory, prompt: L10n.text("留空由 Velune 自动管理")) {
            change(\.remoteResourcesDirectory, $0)
        }.isEnabled = enabled
        form.group()
        return form.disclosure(L10n.text("高级选项"), content: advanced)
    }

    private func addCloudflare(to form: SettingsFormView, draft: AgentRuntimeDraft, token: String?, guided: Bool,
                               enabled: Bool, refresh: @escaping () -> Void,
                               change: @escaping (WritableKeyPath<AgentRuntimeDraft, String>, String) -> Void,
                               changeToken: @escaping (String) -> Void) {
        let endpoint = form.input(L10n.text("Worker 端点"), draft.endpointURL, prompt: "https://worker.workers.dev",
                                  id: "agent-runtime-worker-endpoint") { [weak self] value in
            change(\.endpointURL, value)
            self?.reset(endpoint: value)
        }
        endpoint.isEnabled = enabled
        var bearerField: NSTextField?
        if let token {
            bearerField = form.input(L10n.text("Bearer 凭据"), token, prompt: L10n.text("Worker 的访问令牌（可选）"),
                                     id: "agent-runtime-token", secure: true) { [weak self, weak endpoint] value in
                changeToken(value)
                self?.reset(endpoint: endpoint?.stringValue ?? "")
            }
            bearerField?.isEnabled = enabled
        }
        let sandbox = SettingsControls.field("Sandbox ID", value: draft.sandboxID, prompt: L10n.text("已有或新建沙箱的标识")) { [weak self] in
            change(\.sandboxID, $0)
            self?.picker?.selectItem(at: 0)
        }
        sandbox.setAccessibilityIdentifier("agent-runtime-sandbox-id")
        sandbox.isEnabled = enabled
        let fetch = environmentButton(L10n.text("获取沙箱列表"), id: "agent-runtime-fetch-sandboxes",
                                      enabled: enabled && lookupID == nil && optionalRuntimeSetting(draft.endpointURL) != nil) {
            [weak self, weak endpoint, weak bearerField] in
            guard let endpoint = endpoint?.stringValue else { return }
            self?.fetch(endpoint: endpoint, token: bearerField?.stringValue, runtimeID: guided ? nil : draft.id, refresh: refresh)
        }
        fetchButton = fetch
        fetch.controlSize = .small
        let controls = ToolUI.row(sandbox, fetch)
        if let ids = sandboxes?.map(\.id), !ids.isEmpty {
            fetch.image = NSImage(systemSymbolName: "arrow.clockwise", accessibilityDescription: nil)
            fetch.imagePosition = .imageOnly
            fetch.setAccessibilityLabel(L10n.text("获取沙箱列表"))
            fetch.toolTip = L10n.text("获取沙箱列表")
            let choose = SettingsControls.popup(L10n.text("选择已有沙箱"), options: [L10n.text("选择…")] + ids, selected: 0) {
                [weak sandbox, weak self] index in
                guard index > 0 else { return }
                let id = ids[index - 1]
                sandbox?.stringValue = id
                change(\.sandboxID, id)
                self?.picker?.selectItem(at: 0)
            }
            choose.setAccessibilityIdentifier("agent-runtime-sandbox-picker")
            choose.isEnabled = enabled
            choose.controlSize = .small
            choose.widthAnchor.constraint(equalToConstant: 84).isActive = true
            controls.insertArrangedSubview(choose, at: 1)
            picker = choose
        }
        fetch.observeFeedback(lookupFeedback)
        form.row("Sandbox ID", controls)
        let label = SettingsControls.label(lookupID != nil ? L10n.text("正在读取沙箱列表…") :
                                            sandboxes?.isEmpty == true ? L10n.text("暂无沙箱，可填写新的 Sandbox ID。") : "", secondary: true)
        label.isHidden = label.stringValue.isEmpty
        sandboxMessage = label
        form.add(label)
        if let lookupProblem {
            let notice = SettingsFormView()
            notice.setAccessibilityIdentifier("agent-runtime-sandbox-list-error")
            notice.problem(lookupProblem, store: store)
            sandboxError = notice
            form.add(notice)
        }
    }

    private let lookupFeedback = ReloadFeedback()

    func reset(endpoint: String = "") {
        lookupFeedback.reset()
        lookupID = nil
        lookupProblem = nil
        sandboxes = nil
        picker?.isHidden = true
        fetchButton?.imagePosition = .noImage
        sandboxMessage?.isHidden = true
        sandboxError?.isHidden = true
        fetchButton?.isEnabled = optionalRuntimeSetting(endpoint) != nil
    }

    private func fetch(endpoint: String, token: String?, runtimeID: String?, refresh: @escaping () -> Void) {
        guard lookupID == nil, lookupFeedback.phase != .reading, let endpoint = optionalRuntimeSetting(endpoint) else { return }
        let id = UUID()
        lookupID = id
        lookupProblem = nil
        lookupFeedback.begin()
        refresh()
        Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                let items = try await store.listCloudflareSandboxes(endpointURL: endpoint,
                                                                   authToken: token.flatMap(optionalRuntimeSetting), runtimeID: runtimeID)
                guard lookupID == id else { return }
                sandboxes = items
                lookupFeedback.finish(succeeded: true)
            } catch {
                guard lookupID == id else { return }
                lookupProblem = store.recordProblem(error, source: "listCloudflareSandboxes", work: problemWork)
                lookupFeedback.finish(succeeded: false)
            }
            lookupID = nil
            refresh()
        }
    }
}
