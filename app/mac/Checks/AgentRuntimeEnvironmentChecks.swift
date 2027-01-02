#if VELUNE_DEV_CHECKS
import AppKit
import CryptoKit
import VeluneBindings

@MainActor func agentRuntimeEnvironmentChecks(home: URL) {
    let endpoint = ProcessInfo.processInfo.environment["VELUNE_CHECK_SANDBOX_ENDPOINT"]!
    let deployFailure = """
        wrangler deploy 执行失败（Worker：unavailable-worker，实例规格：standard-1，exit status: 1）
        stderr：
        ✘ [ERROR] Cloudflare API request failed.
          POST /workers/scripts/unavailable-worker/versions
          Container image exceeds the account size limit [code: 10004]
        stdout：
        Building container image for unavailable-worker
        """
    let stateDirectory = home.appendingPathComponent("environment-editor")
    let transport = Transport(stateDirectory: stateDirectory, resourcesDirectory: Bundle.main.resourceURL!,
                              deployCloudflareForCheck: { app, request in
        Thread.sleep(forTimeInterval: 0.35)
        if request.workerName == "unavailable-worker" {
            return try app.deployCloudflareSandbox(request: request)
        }
        precondition(request.workerName == "velune-native-check" && request.sandboxId == "native-check" && request.instanceType == "standard-1")
        let runtime = AgentRuntime(id: request.runtimeId!, name: request.runtimeName!,
            spec: .cloudflareSandbox(endpointUrl: endpoint, sandboxId: request.sandboxId,
                                    managedHomeRoot: nil, remoteResourcesDirectory: nil),
            environmentSettings: RuntimeEnvironmentSettings(proxy: nil, timezone: nil, locale: nil,
                computeProfile: RuntimeComputeProfile(instanceType: request.instanceType, cpuCores: nil, memoryMib: nil, diskGib: nil)),
            builtIn: false)
        _ = try app.upsertAgentRuntime(runtime: runtime)
        try app.setAgentRuntimeCredential(runtimeId: runtime.id, token: "synthetic-native-check")
        return CloudflareDeployResult(runtime: runtime, endpointUrl: endpoint, workerName: request.workerName,
                                      sandboxId: request.sandboxId, instanceType: request.instanceType, tokenSaved: true)
    })
    let device = DeviceStore(transport: transport)
    func read<T>(_ action: (VeluneApplication) throws -> T) throws -> T {
        try transport.catalogOperation(.read, source: "runtimeEditorCheck", operation: action)
    }
    func wait(_ label: String, _ condition: () -> Bool) {
        let limit = Date().addingTimeInterval(15)
        while !condition(), Date() < limit { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        precondition(condition(), "等待运行环境超时：" + label + (device.problems.last.map { "\n" + $0.detail } ?? ""))
    }
    let ui = EnvironmentCheckUI.self
    func edit(_ request: AgentRuntimeEditorRequest, change: (NSView) -> Void) -> String {
        var savedID: String?
        let controller = EnvironmentEditorController(store: device, request: request) { savedID = $0 }
        let (view, window) = ui.host(controller)
        wait("挂载表单") { !device.isBusy }
        change(view)
        ui.click("agent-runtime-save", in: view)
        wait("提交表单") { savedID != nil }
        precondition(!window.isVisible && !NSApp.isActive)
        return savedID!
    }

    func capture(_ name: String, view: NSView) {
        RunLoop.main.run(until: Date().addingTimeInterval(0.04))
        SettingsRedesignCheck.capture(view.window!, to: home, as: name)
    }

    func fixture(_ name: String, _ script: String) -> String {
        let path = home.appendingPathComponent(name).path
        let data = Data(("#!/bin/sh\n" + script).utf8)
        precondition(FileManager.default.createFile(atPath: path, contents: data, attributes: [.posixPermissions: 0o700]))
        return path
    }
    let ssh = fixture("wizard-ssh", #"""
    for arg do
        if [ "$arg" = synthetic.invalid ]; then exit 1; fi
        remote=$arg
    done
    exec /bin/sh -c "$remote"
    """#)
    let cage = fixture("wizard-cage", #"""
    case "$*" in
        'agent capabilities') printf '%s\n' '{"protocol":1,"status":"completed","data":{"operations":[{"name":"status","mutates":false}]}}' ;;
        'agent call status') printf '%s\n' '{"protocol":1,"status":"completed","data":{"ready":true,"vm_running":true,"network_open":false}}' ;;
        *) exit 2 ;;
    esac
    """#)
    func add(_ kind: RuntimeEnvironmentKind, deploy: Bool = false) -> AgentRuntime {
        var saved: AgentRuntime?
        let wizard = EnvironmentSetupController(store: device) { saved = $0 }
        let (view, window) = ui.host(wizard)
        wait("挂载向导") { !device.isBusy }
        func click(_ id: String) { ui.click(id, in: view) }
        func enter(_ id: String, _ value: String) { ui.enter(id, value, in: view) }
        func show(_ name: String) { capture(name, view: view) }
        func waitForHarness(_ id: String) {
            wait("为运行环境添加代理") { ui.button("agent-runtime-setup-add-harness", in: view)?.isEnabled == true }
            click("agent-runtime-setup-add-harness")
            let editor = wizard.children.first as? RuntimeEditorController
            precondition(editor?.selectedEnvironmentID == id)
            let popup = ui.popup("runtime-editor-environment", in: view)
            precondition(popup?.titleOfSelectedItem?.contains(saved!.name) == true)
        }
        if kind == .claudeCage { show("runtime-setup-type") }
        ui.click(kind.runtimeTitle, in: view)
        click("agent-runtime-setup-next")
        if deploy {
            precondition(ui.popup("agent-runtime-cloudflare-mode", in: view)?.indexOfSelectedItem == 0)
            precondition(ui.field("agent-runtime-name", in: view)?.stringValue == "Cloudflare Sandbox")
            wait("自动加载 Cloudflare 预检") { ui.button("agent-runtime-deploy-recheck", in: view)?.isEnabled == true }
            precondition(ui.button("agent-runtime-deploy", in: view)?.isEnabled == false)
            precondition(nativeCheckText(in: view).contains("未就绪"))
            show("runtime-setup-cloudflare-preflight-missing")

            let cliState = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_CLOUDFLARE_CLI_STATE"]!)
            try! Data("ready".utf8).write(to: cliState, options: .atomic)
            click("agent-runtime-deploy-recheck")
            wait("重新检查 Cloudflare 部署条件") { ui.button("agent-runtime-deploy", in: view)?.isEnabled == true }
            precondition(nativeCheckText(in: view).contains("Velune Native Check"))
            show("runtime-setup-cloudflare-preflight-ready")
            enter("agent-runtime-name", "Cloudflare Build Sandbox")
            enter("agent-runtime-worker-name", "unavailable-worker")
            enter("默认 Sandbox ID", "native-check")
            ui.select("实例规格", "standard-1", in: view)

            let details = ProblemDetailWindows.shared
            let previousWindows = NSApp.windows
            let existingDetails = details.windowsForCheck.count
            click("agent-runtime-deploy")
            precondition(ui.find(NSTextField.self, in: view) { $0.accessibilityIdentifier() == "agent-runtime-deploy-progress" } != nil)
            precondition(ui.button("agent-runtime-setup-back", in: view) == nil)
            show("runtime-setup-cloudflare-deploying")
            wait("记录部署失败并打开独立详情") {
                device.problems.last?.detail == deployFailure && details.windowsForCheck.count == existingDetails + 1
            }
            precondition(saved == nil && ui.field("agent-runtime-worker-name", in: view)?.stringValue == "unavailable-worker")
            let first = device.problems.last!
            var recorded = false
            device.problemLog.afterPendingWrites { recorded = true }
            wait("问题记录已持久化") { recorded }
            let history = try! problemWorkerResultForCheck {
                try transport.telemetryResult.get().binding.problemRecords(scope: transport.stateDirectory.path).records
            }
            precondition(history.contains { $0.id == first.id && $0.operationId == first.operationID && $0.failure.message == deployFailure })
            precondition(first.title == "部署 Cloudflare Sandbox" && first.detail == deployFailure &&
                         first.code == "process_exit" && first.phase == "application")
            precondition(first.operationID?.count == 32)
            let automaticallyOpened = details.windowsForCheck.last!
            precondition(details.problemForCheck(in: automaticallyOpened) == first)
            precondition(automaticallyOpened.title == "部署 Cloudflare Sandbox — 问题详情" &&
                         automaticallyOpened.worksWhenModal && automaticallyOpened.level == .floating)
            precondition(NSApp.windows.filter { candidate in !previousWindows.contains { $0 === candidate } }
                .allSatisfy { $0 === automaticallyOpened }, "部署失败只打开独立问题窗口")
            show("runtime-setup-cloudflare-deploy-error")
            precondition(ui.find(NSTextField.self, in: view) { $0.stringValue == "操作编号：\(first.operationID!)" }?.isSelectable == true)
            automaticallyOpened.close()
            precondition(details.windowsForCheck.count == existingDetails)
            click("agent-runtime-problem-detail")
            precondition(details.windowsForCheck.count == existingDetails + 1)
            let detailWindow = details.windowsForCheck.last!
            precondition(details.problemForCheck(in: detailWindow) == first)
            FileHandle.standardError.write(Data("PASS problem detail: Cloudflare failure preserves ID and multiline diagnostics, shows inline controls and creates only its modal-compatible detail panel\n".utf8))

            click("agent-runtime-deploy")
            wait("相同失败复用独立详情") {
                device.problems.last?.operationID != first.operationID && ui.button("agent-runtime-deploy", in: view)?.isEnabled == true
            }
            let repeated = device.problems.last!
            precondition(repeated.detail == first.detail && repeated.operationID != nil &&
                         repeated.id == first.id && repeated.occurrences == 2 && details.windowsForCheck.count == existingDetails + 1 &&
                         details.problemForCheck(in: detailWindow) == repeated)
            device.presentProblem(repeated)
            precondition(details.windowsForCheck.last === detailWindow && details.windowsForCheck.count == existingDetails + 1)
            FileHandle.standardError.write(Data("PASS problem detail: identical unresolved failures and reopening the same record reuse the original window\n".utf8))

            device.recordProblem(TransportError.rejected("轮询失败"), activityKey: "poll:test", work: problemWorkForCheck(transport))
            device.recordProblem(TransportError.rejected("被动读取失败"), presentWindow: false, work: problemWorkForCheck(transport))
            wait("后台失败写入问题日志") { device.problems.suffix(2).map(\.detail) == ["轮询失败", "被动读取失败"] }
            precondition(details.windowsForCheck.count == existingDetails + 1)
            RunLoop.main.run(until: Date().addingTimeInterval(0.1))
            precondition(NSApp.activationPolicy() == .prohibited && !NSApp.isActive && !detailWindow.isVisible && !detailWindow.isKeyWindow)
            precondition(detailWindow.contentView?.frame.size == NSSize(width: 560, height: 420))
            try! details.renderForCheck(detailWindow, to: home.appendingPathComponent("problem-detail-cloudflare.png"))
            let panel = detailWindow.contentView!
            let log = ui.find(ToolTextView.self, in: panel) { $0.string == deployFailure }!.enclosingScrollView!
            let expandedHeight = log.bounds.height
            precondition(expandedHeight > 115 && log.bounds.width >= panel.bounds.width - 48,
                         "默认窗口应让诊断日志使用可用宽高")
            precondition(detailWindow.contentMinSize == NSSize(width: 440, height: 300))
            detailWindow.setContentSize(detailWindow.contentMinSize)
            RunLoop.main.run(until: Date().addingTimeInterval(0.04))
            precondition(detailWindow.contentView?.frame.size == NSSize(width: 440, height: 300))
            try! details.renderForCheck(detailWindow, to: home.appendingPathComponent("problem-detail-cloudflare-minimum.png"))
            for value in [repeated.id, repeated.operationID!] {
                let number = ui.find(NSTextField.self, in: panel) { $0.stringValue == value }!
                precondition(number.isSelectable && number.bounds.height < 22 && number.visibleRect.height >= number.bounds.height - 1,
                             "复用后的最小窗口首屏应可读到最新的问题编号和操作编号")
            }
            precondition(log.bounds.height < expandedHeight && log.bounds.height > 115 && log.bounds.width >= panel.bounds.width - 48,
                         "最小窗口也应让诊断日志使用可用宽高")
            let time = ui.find(NSTextField.self, in: panel) { $0.stringValue.contains("发生 2 次") }
            precondition(time != nil && time!.bounds.height < 22, "两次发生的时间和次数应合为一行")
            for field in ["这台 Mac", "类别", "代码", "阶段"] {
                precondition(ui.find(NSTextField.self, in: panel) { $0.stringValue == field } == nil,
                             "排查字段与本机来源不应占据常驻行：\(field)")
            }
            FileHandle.standardError.write(Data("PASS problem detail: background failures stay in history and the real AppKit panel renders offscreen at default and minimum sizes\n".utf8))

            device.problemLog.clearProblem(repeated)
            wait("清除记录关闭独立窗口") { details.windowsForCheck.count == existingDetails }
            precondition(!device.problems.contains { $0.id == repeated.id })
            let cleared = ui.button("agent-runtime-problem-detail", in: view)
            precondition(cleared?.isEnabled == false && cleared?.toolTip == "这条问题记录已清除。")
            FileHandle.standardError.write(Data("PASS problem detail: clearing the displayed record closes its independent panel and dismisses the merged record\n".utf8))
            enter("agent-runtime-worker-name", "velune-native-check")
            click("agent-runtime-deploy")
            wait("部署后应用目录并进入完成页") { saved != nil && device.executionEnvironments.contains { $0.id == saved!.id && $0.auth == .configured } }
            precondition(saved!.name == "Cloudflare Build Sandbox" && saved!.environmentSettings.computeProfile?.instanceType == "standard-1")
            show("runtime-setup-cloudflare-deployed")
            waitForHarness(saved!.id)
            precondition(!window.isVisible && !NSApp.isActive)
            FileHandle.standardError.write(Data("PASS Cloudflare deployment: bundled template, automatic and manual preflight, blocked prerequisites, progress and retry, saved credential and catalog, Harness handoff\n".utf8))
            return saved!
        }
        if kind == .cloudflareSandbox { ui.select("agent-runtime-cloudflare-mode", "连接已有 Worker", in: view) }
        let name = "Synthetic \(kind)"
        enter("agent-runtime-name", name)
        if kind == .claudeCage {
            let detected = ui.field("Cage 程序", in: view)!.stringValue
            if FileManager.default.isExecutableFile(atPath: "/Applications/Cage.app/Contents/Resources/cage") {
                precondition(!detected.isEmpty, "向导未填入本机已安装的 Cage 程序")
            }
            if !detected.isEmpty {
                precondition(FileManager.default.isExecutableFile(atPath: detected))
                FileHandle.standardError.write(Data("PASS runtime setup wizard: filled an installed local Cage executable\n".utf8))
            }
            show("runtime-setup-cage-local-connection")
            ui.select("agent-runtime-cage-connection", "指定 SSH 目标", in: view)
            precondition(ui.field("Cage 程序", in: view)?.stringValue == "")
            ui.select("agent-runtime-cage-connection", "自动连接", in: view)
            precondition(ui.field("Cage 程序", in: view)?.stringValue == detected)
            ui.select("agent-runtime-cage-connection", "指定 SSH 目标", in: view)
            enter("Cage 程序", cage)
        }
        if kind != .cloudflareSandbox {
            enter("agent-runtime-ssh-destination", kind == .claudeCage ? "synthetic.invalid" : "synthetic.ok")
            precondition(ui.field("SSH 程序", in: view) == nil)
            click("高级选项")
            enter("SSH 程序", ssh)
            enter("端口", "2222")
            enter("托管 HOME 根目录", "/synthetic/homes")
            enter("辅助资源目录", home.path)
        }
        if kind == .claudeCage {
            show("runtime-setup-cage-connection")
            precondition(ui.button("agent-runtime-host-loopback", in: view)?.state == .on)
            click("agent-runtime-host-loopback")
            precondition(ui.button("agent-runtime-host-loopback", in: view)?.state == .off)
            click("agent-runtime-host-loopback")
            FileHandle.standardError.write(Data("PASS runtime setup wizard: new SSH Cage defaults to host loopback and can disable it\n".utf8))
        }
        if kind == .cloudflareSandbox {
            enter("agent-runtime-worker-endpoint", endpoint)
            enter("agent-runtime-sandbox-id", "native-check")
            enter("agent-runtime-token", "wrong-token")
            precondition(ui.field("agent-runtime-token", in: view) is NSSecureTextField)
            click("agent-runtime-fetch-sandboxes")
            wait("沙箱列表需要 Bearer") { ui.button("agent-runtime-problem-detail", in: view) != nil }
            click("agent-runtime-setup-next")
            wait("自动检查拒绝错误凭据") { wizard.report != nil }
            precondition(wizard.report?.health.connection != .available)
            show("runtime-setup-cloudflare-probe-error")
            click("agent-runtime-setup-edit-connection")
            precondition(ui.field("agent-runtime-token", in: view)?.stringValue == "wrong-token")
            precondition(ui.field("agent-runtime-worker-endpoint", in: view)?.stringValue == endpoint)
            precondition(ui.field("agent-runtime-name", in: view)?.stringValue == name)
            precondition(ui.field("agent-runtime-sandbox-id", in: view)?.stringValue == "native-check")
            enter("agent-runtime-token", "  synthetic-native-check  ")
            enter("agent-runtime-sandbox-id", "typed-sandbox")
            click("agent-runtime-fetch-sandboxes")
            wait("凭据验证沙箱列表读取") { ui.popup("agent-runtime-sandbox-picker", in: view)?.numberOfItems == 3 }
            precondition(Set(ui.popup("agent-runtime-sandbox-picker", in: view)!.itemTitles.dropFirst()) == ["native-check", "build-box"])
            ui.select("agent-runtime-sandbox-picker", "native-check", in: view)
            precondition(ui.field("agent-runtime-sandbox-id", in: view)?.stringValue == "native-check")
            click("高级选项")
            enter("托管 HOME 根目录", "/synthetic/homes")
            show("runtime-setup-cloudflare-existing")
        }
        click("agent-runtime-setup-next")
        precondition(!wizard.canSave)
        if kind != .cloudflareSandbox { click("agent-runtime-setup-probe") }
        wait("探测草稿") { wizard.report != nil && wizard.canSave }
        if kind == .claudeCage {
            precondition(wizard.report?.health.cageStatus?.vmRunning == true)
            precondition(wizard.report?.health.connection != .available)
            show("runtime-setup-cage-ssh-failure")
            click("agent-runtime-setup-edit-connection")
            precondition(wizard.report == nil && !wizard.canSave && ui.field("agent-runtime-name", in: view)?.stringValue == name)
            enter("agent-runtime-ssh-destination", "synthetic.ok")
            click("agent-runtime-setup-next")
            click("agent-runtime-setup-probe")
            wait("修正 Cage SSH 后重试") { wizard.report?.health.connection == .available && wizard.canSave }
            show("runtime-setup-cage-ready")
        }
        precondition(wizard.report?.health.connection == .available && wizard.report?.health.bootstrap == .available)
        precondition(try! read { try !$0.listAgentRuntimes().contains { $0.name == name } })
        if kind == .cloudflareSandbox { show("runtime-setup-cloudflare-probe") }
        click("agent-runtime-save")
        wait("保存运行环境") { saved != nil && device.executionEnvironments.contains { $0.id == saved!.id } }
        let id = saved!.id
        if kind == .claudeCage {
            guard case .claudeCage(_, _, _, _, _, _, _, true) = saved!.spec else {
                preconditionFailure("保存新建 SSH Cage 应保留已启用的宿主回环")
            }
            show("runtime-setup-saved")
            waitForHarness(id)
            show("runtime-setup-harness")
        }
        if kind == .cloudflareSandbox {
            precondition(ui.field("agent-runtime-token", in: view) == nil)
            let readback = try! read { try $0.readAgentRuntime(runtimeId: id) }
            precondition(readback.auth == .configured)
            guard case .cloudflareSandbox(_, _, "/synthetic/homes", _) = readback.runtime.spec else {
                preconditionFailure("向导未保存 Cloudflare 环境的托管 HOME 根目录")
            }
            precondition(try! read { try $0.probeAgentRuntime(runtimeId: id).health.connection == .available })
            show("runtime-setup-cloudflare-existing-saved")
            FileHandle.standardError.write(Data("PASS Cloudflare existing Worker: loopback rejects wrong Bearer; same-form correction, authenticated list and automatic draft probe, credential save and authenticated readback\n".utf8))
        }
        precondition(!window.isVisible && !NSApp.isActive)
        return saved!
    }

    device.start()
    wait("读取 Local") { device.executionEnvironments.contains { $0.builtIn && $0.kind == .local } }
    let local = device.executionEnvironments.first { $0.kind == .local }!
    precondition(EnvironmentHealth.lifecycleActions(for: local.capabilities).isEmpty)
    _ = add(.cloudflareSandbox, deploy: true)
    do {
        let wizard = EnvironmentSetupController(store: device, onSaved: { _ in preconditionFailure("Cohub 运行时不应由向导保存") })
        let (view, window) = ui.host(wizard)
        ui.click("Cohub 运行时", in: view)
        ui.click("agent-runtime-setup-next", in: view)
        precondition(wizard.step == .cohub && !wizard.canSave)
        precondition(ui.field("agent-runtime-name", in: view) == nil && !window.isVisible)
        capture("runtime-setup-cohub", view: view)
        ui.click("agent-runtime-setup-back", in: view)
        precondition(wizard.step == .type)
        FileHandle.standardError.write(Data("PASS Cohub runtime setup: offered as a type, lists discovered runtimes without a connection form\n".utf8))
    }
    var ids = [RuntimeEnvironmentKind: String]()
    for kind in [RuntimeEnvironmentKind.ssh, .claudeCage, .cloudflareSandbox] {
        let created = add(kind)
        let id = created.id
        let saved = try! read { try $0.readAgentRuntime(runtimeId: id).runtime }
        precondition(saved == created)
        let editedID = edit(.connection(saved)) { view in
            precondition(ui.field("agent-runtime-name", in: view)?.stringValue == saved.name)
            if kind == .ssh {
                ui.click("高级选项", in: view)
                let port = ui.field("端口", in: view)!.stringValue
                ui.enter("端口", "65536", in: view)
                ui.click("高级选项", in: view)
                ui.click("agent-runtime-save", in: view)
                precondition(ui.field("端口", in: view)?.stringValue == "65536")
                ui.enter("端口", port, in: view)
            }
            ui.enter("agent-runtime-name", saved.name + " edited", in: view)
        }
        precondition(id == editedID)
        let updated = try! read { try $0.readAgentRuntime(runtimeId: id).runtime }
        precondition(updated.name == saved.name + " edited" && updated.spec == saved.spec)
        ids[kind] = id
    }
    let cloud = ids[.cloudflareSandbox]!
    let environment = try! read { try $0.readAgentRuntime(runtimeId: cloud).runtime }
    wait("读取 Sandbox 目录") { device.executionEnvironments.contains { $0.id == cloud } }
    let capabilities = device.executionEnvironments.first { $0.id == cloud }!.capabilities
    precondition(EnvironmentHealth.lifecycleActions(for: capabilities) == [.start, .stop, .restart])
    var startOnly = capabilities
    startOnly.stopEnvironment = false
    startOnly.restartEnvironment = false
    precondition(EnvironmentHealth.lifecycleActions(for: startOnly) == [.start])
    precondition(try! read { try $0.readAgentRuntime(runtimeId: cloud).auth == .configured })
    _ = edit(.governance(environment, capabilities)) { view in
        ui.click("网络代理", in: view)
        for (title, value) in [
            ("HTTP_PROXY", "http://proxy.invalid:3128"), ("HTTPS_PROXY", "https://proxy.invalid:443"),
            ("ALL_PROXY", "socks5://proxy.invalid:1080"), ("NO_PROXY", "localhost"),
            ("时区", "UTC"), ("区域设置", "en_US.UTF-8"), ("实例类型", "medium"),
            ("CPU 核数", "2"), ("内存（MiB）", "4096"), ("磁盘（GiB）", "20"),
        ] {
            ui.enter(title, value, in: view)
        }
    }
    let settings = try! read { try $0.readAgentRuntime(runtimeId: cloud).runtime.environmentSettings }
    precondition(settings.proxy == RuntimeProxySettings(httpProxy: "http://proxy.invalid:3128", httpsProxy: "https://proxy.invalid:443",
                                                       allProxy: "socks5://proxy.invalid:1080", noProxy: "localhost"))
    precondition(settings.timezone == "UTC" && settings.locale == "en_US.UTF-8")
    precondition(settings.computeProfile == RuntimeComputeProfile(instanceType: "medium", cpuCores: 2, memoryMib: 4096, diskGib: 20))
    let report = try! read { try $0.probeAgentRuntime(runtimeId: cloud) }
    precondition(report.health.connection == .available && report.health.lifecycleState == .running)
    for action in [RuntimeLifecycleAction.stop, .start, .restart] {
        let report = try! read { try $0.controlAgentRuntime(runtimeId: cloud, action: action) }
        precondition(report.health.lifecycleState == (action == .stop ? .hibernated : .running))
    }
    let credentialFileName = SHA256.hash(data: Data(cloud.utf8)).map { String(format: "%02x", $0) }.joined()
    let credentialFile = stateDirectory.appendingPathComponent("runtime-environment-credentials")
        .appendingPathComponent(credentialFileName + ".json")
    precondition(FileManager.default.fileExists(atPath: credentialFile.path))
    try! Data("synthetic malformed credential document".utf8).write(to: credentialFile)
    let damaged = try! read { try $0.readAgentRuntime(runtimeId: cloud) }
    guard case .unavailable(let cause) = damaged.auth else {
        preconditionFailure("损坏的环境认证未返回读取故障")
    }
    precondition(cause.code == "environment_credential_document_invalid" && cause.phase == "environment_auth_read")
    precondition(damaged.runtime.id == cloud && damaged.runtime.environmentSettings == settings)
    let rows = try! read { try $0.listAgentRuntimes() }
    precondition(rows.contains { $0.id == cloud && $0.auth == damaged.auth })
    precondition(rows.contains { $0.id == ids[.ssh] && $0.auth == .notApplicable })

    let environmentSettings = EnvironmentSettingsController(store: device, initialSelection: cloud)
    let (settingsView, settingsWindow) = EnvironmentCheckUI.host(environmentSettings, width: 690, height: 525)
    wait("查看单环境的认证读取故障") {
        nativeCheckText(in: settingsView).contains(L10n.diagnostic(cause.message)) &&
            ui.button("agent-runtime-credential", in: settingsView)?.isEnabled == true
    }
    capture("runtime-settings-broken-credential", view: settingsView)
    settingsWindow.close()

    try! read { try $0.setAgentRuntimeCredential(runtimeId: cloud, token: "synthetic-d08-replacement") }
    precondition(try! read { try $0.readAgentRuntime(runtimeId: cloud).auth == .configured })
    try! read { try $0.clearAgentRuntimeCredential(runtimeId: cloud) }
    precondition(try! read { try $0.readAgentRuntime(runtimeId: cloud).auth == .missing })
    let (missingView, missingWindow) = EnvironmentCheckUI.host(
        EnvironmentSettingsController(store: device, initialSelection: cloud), width: 690, height: 525
    )
    wait("确认缺少凭据时提示添加") {
        ui.button("agent-runtime-credential", in: missingView)?.title == L10n.text("添加凭据…")
    }
    capture("runtime-settings-missing-credential", view: missingView)
    missingWindow.close()
    FileHandle.standardError.write(Data("PASS environment-auth-isolation\n".utf8))

    for name in ["shared-one", "shared-two"] {
        let harness = RuntimeInstance(enabled: false, id: name, name: name, typeId: .codex166, gatewayId: "default", settings: ["binary": "/synthetic/codex"])
        _ = try! transport.upsertHarness(harness, environment: EnvironmentConnectionID(cloud), home: .managed, launch: nil)
    }
    wait("刷新共享绑定") { device.location(ofAgent: "shared-two") == .remote(environment.name) }
    let linked = EnvironmentSettingsController(store: device, initialSelection: cloud)
    let (linkedView, linkedWindow) = EnvironmentCheckUI.host(linked, width: 690, height: 525)
    wait("连接和检测在同一页，侧栏无代理计数") {
        ui.button("agent-runtime-edit", in: linkedView)?.toolTip?.contains(endpoint) == true &&
            ui.button("agent-runtime-probe", in: linkedView)?.isEnabled == true &&
            nativeCheckText(in: linkedView).contains("尚未检测")
    }
    let uncheckedLabels = nativeCheckViews(linkedView).compactMap { $0 as? NSTextField }.filter {
        !$0.isHiddenOrHasHiddenAncestor && $0.stringValue == "尚未检测"
    }
    precondition(uncheckedLabels.count == 1)
    precondition(!nativeCheckText(in: linkedView).contains("2 个代理"))
    capture("runtime-settings-linked", view: linkedView)
    linked.select(ids[.ssh])
    wait("切换到 SSH 后不再显示上一环境的端点") {
        ui.button("agent-runtime-edit", in: linkedView)?.toolTip?.contains(endpoint) == false
    }
    linkedWindow.close()
    do {
        _ = try read { try $0.deleteAgentRuntime(runtimeId: cloud) }
        preconditionFailure("核心允许删除已引用的环境")
    } catch {
        precondition(error.localizedDescription.contains("shared-one") && error.localizedDescription.contains("shared-two"))
    }
    _ = try! read { try $0.deleteAgentRuntime(runtimeId: ids[.ssh]!) }
    precondition(try! read { try !$0.listAgentRuntimes().contains { $0.id == ids[.ssh] } })
    FileHandle.standardError.write(Data(("PASS runtime setup wizard: SSH/Cage/Sandbox draft probe before persistence, Cage SSH correction and retry, saved Cage preselects Harness; existing environment edit, credentials, lifecycle and deletion checks\n").utf8))
}
#endif
