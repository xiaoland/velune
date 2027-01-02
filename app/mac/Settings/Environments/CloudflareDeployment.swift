import AppKit
import VeluneBindings

@MainActor
final class CloudflareDeployment {
    private static let instanceTypes = ["lite", "basic", "standard-1"]
    private let store: DeviceStore
    private var name = "Cloudflare Sandbox"
    private var workerName = "velune-sandbox"
    private var sandboxID = "default"
    private var instanceType = "basic"
    private var preflight: Result<CloudflareDeployEnvironment, Error>?
    private var preflightProblem: AppProblem?
    private var preflightTask: Task<Void, Never>?
    private(set) var deploying = false
    private(set) var deployment: CloudflareDeployResult?
    private(set) var operationProblem: AppProblem?

    init(store: DeviceStore) { self.store = store }

    var disabledReason: String? {
        switch preflight {
        case nil: return L10n.text("等待部署预检完成。")
        case .failure: return L10n.text("请处理预检错误后重新检查。")
        case .success(let environment):
            guard environment.wranglerAvailable, environment.authenticated,
                  environment.dockerAvailable, environment.templateAvailable else {
                return L10n.text("请处理未就绪的预检项目。")
            }
            guard [name, workerName, sandboxID].allSatisfy({ optionalRuntimeSetting($0) != nil }) else {
                return L10n.text("请填写名称、Worker 名称和 Sandbox ID。")
            }
            return nil
        }
    }

    private let preflightFeedback = ReloadFeedback()

    func cancelPreflight() {
        preflightFeedback.reset()
        preflightTask?.cancel()
        preflightTask = nil
        preflight = nil
        preflightProblem = nil
        operationProblem = nil
    }

    func preflight(userInitiated: Bool = false, refresh: @escaping () -> Void) {
        guard !userInitiated || preflightFeedback.phase != .reading else { return }
        cancelPreflight()
        if userInitiated { preflightFeedback.begin() }
        preflightTask = Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                let environment = try await store.inspectCloudflareDeployEnvironment()
                guard !Task.isCancelled else { return }
                store.clearActivityProblem("cloudflare-preflight", work: problemWork)
                preflight = .success(environment)
                if userInitiated { preflightFeedback.finish(succeeded: true) }
            } catch {
                guard !Task.isCancelled else { return }
                preflight = .failure(error)
                if userInitiated { preflightFeedback.finish(succeeded: false) }
                preflightProblem = store.recordProblem(error, source: "inspectCloudflareDeployEnvironment", activityKey: "cloudflare-preflight",
                                                      presentWindow: userInitiated, work: problemWork)
            }
            preflightTask = nil
            refresh()
        }
        refresh()
    }

    func deploy(runtimeID: String, refresh: @escaping () -> Void, didSave: @escaping (AgentRuntime) -> Void) {
        guard !deploying, disabledReason == nil, let worker = optionalRuntimeSetting(workerName),
              let sandbox = optionalRuntimeSetting(sandboxID) else { return }
        let request = CloudflareDeployRequest(workerName: worker, sandboxId: sandbox, instanceType: instanceType,
                                              runtimeName: optionalRuntimeSetting(name), runtimeId: runtimeID)
        let activity = "cloudflare-deploy:\(runtimeID):\(worker.utf8.count):\(worker):\(sandbox)"
        operationProblem = nil
        deploying = true
        refresh()
        Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                let result = try await store.deployCloudflareSandbox(request: request)
                store.clearActivityProblem(activity, work: problemWork)
                deployment = result
                deploying = false
                didSave(result.runtime)
            } catch {
                operationProblem = store.recordProblem(error, source: "deployCloudflareSandbox", activityKey: activity, presentWindow: true, work: problemWork)
                deploying = false
                refresh()
            }
        }
    }

    func fields(in form: SettingsFormView, refresh: @escaping () -> Void, updateButton: @escaping () -> Void) {
        form.input(L10n.text("名称"), name, id: "agent-runtime-name") { [weak self] in self?.name = $0; updateButton() }
            .isEnabled = !deploying
        form.input(L10n.text("Worker 名称"), workerName, prompt: L10n.text("小写字母、数字或连字符"),
                   id: "agent-runtime-worker-name") { [weak self] in self?.workerName = $0; updateButton() }
            .isEnabled = !deploying
        form.input(L10n.text("默认 Sandbox ID"), sandboxID, prompt: L10n.text("新沙箱的标识")) { [weak self] in self?.sandboxID = $0; updateButton() }
            .isEnabled = !deploying
        form.choice(L10n.text("实例规格"), Self.instanceTypes, selected: Self.instanceTypes.firstIndex(of: instanceType) ?? 0) { [weak self] in
            self?.instanceType = Self.instanceTypes[$0]
        }.isEnabled = !deploying
        let recheck = environmentButton(L10n.text("重新检查"), id: "agent-runtime-deploy-recheck", enabled: preflight != nil && !deploying) {
            [weak self] in self?.preflight(userInitiated: true, refresh: refresh)
        }
        recheck.controlSize = .small
        recheck.observeFeedback(preflightFeedback)
        form.section(L10n.text("部署预检"), trailing: recheck)
        switch preflight {
        case .success(let environment):
            let login: String? = environment.authenticated ? environment.accountName ?? environment.accountId
                : L10n.text("请在执行设备上运行 wrangler login。")
            let checks: [(String, Bool, String?)] = [
                ("Wrangler CLI", environment.wranglerAvailable, environment.wranglerAvailable ? environment.wranglerVersion
                 : L10n.text("请在执行设备上安装 Wrangler，并确认可通过 PATH 运行。")),
                (L10n.text("登录账号"), environment.authenticated, login),
                (L10n.text("Docker 服务"), environment.dockerAvailable, environment.dockerAvailable ? environment.dockerVersion
                 : L10n.text("请在执行设备上启动 Docker，并确认 docker info 可用。")),
                (L10n.text("Worker 模板"), environment.templateAvailable, environment.templateAvailable ? nil
                 : L10n.text("请在执行设备上安装含 Cloudflare Worker 模板的完整 Velune。")),
            ]
            for (title, ready, detail) in checks {
                EnvironmentHealth.status(title, ready ? L10n.text("已就绪") : L10n.text("未就绪"), detail: detail,
                                         state: ready ? .ready : .warning, in: form)
            }
        case .failure:
            if let preflightProblem { form.problem(preflightProblem, store: store) }
        case nil: form.note(L10n.text("正在检查执行设备…"))
        }
    }
}
