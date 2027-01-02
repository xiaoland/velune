#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func checkHarnessImportWizard(home: URL) {
    // Earlier editor checks deliberately save unavailable local executables.
    // Keep their discovery work and diagnostics out of this guest installation.
    let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
    defer { _ = try? transport.close() }
    let store = DeviceStore(transport: transport)

    func poll(_ ready: () -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(20)
        while !ready(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        return ready()
    }

    func wait(_ label: String, _ ready: () -> Bool) {
        precondition(poll(ready), label + (store.problems.last.map { "\n" + $0.detail } ?? ""))
    }

    func fixture(_ path: URL, _ shell: String) {
        try! FileManager.default.createDirectory(at: path.deletingLastPathComponent(), withIntermediateDirectories: true)
        precondition(FileManager.default.createFile(atPath: path.path, contents: Data(("#!/bin/sh\n" + shell).utf8),
                                                    attributes: [.posixPermissions: 0o700]))
    }

    let localHome = MacExecutionContext.admitted.harnessUserHome!
    let localBinary = localHome.appendingPathComponent(".local/bin/agy")
    fixture(localBinary, "printf '1.5.2\\n'")
    let remote = home.appendingPathComponent("import-guest")
    let agy = remote.appendingPathComponent("bin/agy")
    let claude = remote.appendingPathComponent("bin/claude")
    let node = remote.appendingPathComponent("bin/node")
    let claudeVersion = "2.1.286"
    fixture(agy, "printf '1.6.2\\n'")
    fixture(claude, "printf '\(claudeVersion)\\n'")
    if let python = ProcessInfo.processInfo.environment["VELUNE_CHECK_PYTHON"] {
        try! FileManager.default.createSymbolicLink(atPath: remote.appendingPathComponent("bin/python3").path,
                                                    withDestinationPath: python)
    }
    let guestPython = remote.appendingPathComponent("python", isDirectory: true)
    try! FileManager.default.createDirectory(at: guestPython, withIntermediateDirectories: true)
    try! Data(#"""
    import errno, os, subprocess

    killpg = os.killpg

    def signal_group(group, signal):
        try:
            killpg(group, signal)
        except PermissionError:
            status = subprocess.run(['/usr/bin/pgrep', '-g', str(group), '.*'],
                                    stdout=subprocess.DEVNULL).returncode
            if status != 1:
                raise
            raise ProcessLookupError(errno.ESRCH, os.strerror(errno.ESRCH)) from None

    os.killpg = signal_group
    """#.utf8).write(to: guestPython.appendingPathComponent("sitecustomize.py"))
    fixture(node, #"""
    case "$1" in
        --input-type=module)
            for last do :; done
            printf '{"binary":"%s"}\n' "$last" ;;
        */cohub_auth.mjs)
            if [ "$2" = --stream-events ]; then
                printf '%s\n' '{"type":"notify","notification":{"kind":"device_code","userCode":"TEST-CODE","verificationUri":"https://example.invalid/authorize","pollIntervalSeconds":1}}'
                /bin/sleep 3
                : > "$HOME/authorized"
                printf '%s\n' '{"type":"result","ok":true,"cancelled":false}'
            else
                /bin/cat >/dev/null
                if [ -f "$HOME/authorized" ]; then
                    printf '%s\n' '{"configured":true,"canLogin":true,"canLogout":true,"accountLabel":"合成 Cohub 账号","endpoint":"https://api.cohub.live"}'
                else
                    printf '%s\n' '{"configured":false,"canLogin":true,"canLogout":false,"endpoint":"https://api.cohub.live"}'
                fi
            fi ;;
        *) printf '{}\n' ;;
    esac
    """#)
    let ssh = home.appendingPathComponent("import-ssh")
    fixture(ssh, """
    for remote do :; done
    /bin/sleep 0.45
    export HOME='\(remote.path)'
    export PATH="$HOME/bin:/usr/bin:/bin"
    export PYTHONPATH="$HOME/python" PYTHONDONTWRITEBYTECODE=1
    exec /bin/sh -c "$remote"
    """)
    let id = "import-wizard-ssh"
    let guest = AgentRuntime(id: id, name: "合成 SSH", spec: .ssh(binary: ssh.path, destination: "guest.example.invalid",
        port: nil, managedHomeRoot: nil, remoteResourcesDirectory: remote.appendingPathComponent("helpers").path),
        environmentSettings: .init(proxy: nil, timezone: nil, locale: nil, computeProfile: nil), builtIn: false)
    let emptySSH = home.appendingPathComponent("empty-ssh")
    fixture(emptySSH, "printf '[]'")
    let failedSSH = home.appendingPathComponent("failed-ssh")
    fixture(failedSSH, "printf 'ssh: connect to host build.example.invalid port 22: Connection refused\\n' >&2; exit 255")
    func sshEnvironment(_ id: String, _ name: String, _ binary: URL) -> AgentRuntime {
        AgentRuntime(id: id, name: name, spec: .ssh(binary: binary.path, destination: "build.example.invalid",
            port: nil, managedHomeRoot: nil, remoteResourcesDirectory: remote.appendingPathComponent("helpers").path),
            environmentSettings: guest.environmentSettings, builtIn: false)
    }
    let empty = sshEnvironment("import-empty", "空白 SSH 环境", emptySSH)
    let failure = sshEnvironment("import-error", "离线 SSH 环境", failedSSH)
    let sandbox = AgentRuntime(id: "import-sandbox", name: "Cloudflare Sandbox",
        spec: .cloudflareSandbox(endpointUrl: ProcessInfo.processInfo.environment["VELUNE_CHECK_SANDBOX_ENDPOINT"]!,
            sandboxId: "native-check", managedHomeRoot: nil, remoteResourcesDirectory: nil),
        environmentSettings: guest.environmentSettings, builtIn: false)
    let environments = [guest, empty, failure, sandbox]
    try! transport.catalogOperation(.write, source: "保存合成运行环境") { app in
        for environment in environments { _ = try app.upsertAgentRuntime(runtime: environment) }
    }
    store.start()
    wait("加载合成环境目录") {
        store.listRevision > 0 && Set(environments.map(\.id)).isSubset(of: Set(store.executionEnvironments.map(\.id))) && !store.isBusy
    }

    let appearance = NSAppearance(named: ProcessInfo.processInfo.environment["VELUNE_CHECK_IMPORT_APPEARANCE"] == "dark" ? .darkAqua : .aqua)!
    func capture(_ name: String, _ view: NSView) {
        RunLoop.main.run(until: Date().addingTimeInterval(0.18))
        view.layoutSubtreeIfNeeded()
        guard let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"],
              let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { preconditionFailure("无法截图") }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(
            to: URL(fileURLWithPath: output, isDirectory: true).appendingPathComponent(name + ".png"))
        print("CAPTURE " + name)
    }

    let local = try! transport.catalogOperation(.read, source: "发现本机") {
        try $0.discoverAgentHarnesses(runtimeId: "local")
    }
    precondition(local.contains { $0.harness.settings["binary"] == localBinary.path && $0.version == "1.5.2" && !$0.alreadyConfigured })

    var opened: [URL] = []
    let wizard = HarnessImportController(store: store, openVerification: { opened.append($0) })
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 590, height: 460), styleMask: [.borderless],
                          backing: .buffered, defer: false)
    window.appearance = appearance
    window.contentViewController = wizard
    let view = wizard.view
    view.layoutSubtreeIfNeeded()

    func choose(_ name: String, in activeWizard: HarnessImportController? = nil) {
        let controller = activeWizard ?? wizard
        let picker = nativeCheckViews(controller.view).compactMap { $0 as? NSPopUpButton }
            .first { $0.accessibilityLabel() == "运行环境" }
        nativeCheckChoose(picker, title: name)
    }

    func scanError(in view: NSView) -> String? {
        guard nativeCheckText(in: view).contains("无法扫描运行环境") else { return nil }
        return nativeCheckViews(view).compactMap { ($0 as? NSTextField)?.stringValue }.joined(separator: "\n")
    }

    let expectedBinaries: Set<String> = [agy.path, claude.path]
    func guestCandidates(_ values: [HarnessDiscoveryCandidate], label: String,
                         error: String? = nil) -> [HarnessDiscoveryCandidate] {
        let matching = values.filter { expectedBinaries.contains($0.harness.settings["binary"] ?? "") }
        let found = Set(matching.compactMap { $0.harness.settings["binary"] })
        precondition(error == nil && found == expectedBinaries && matching.count == expectedBinaries.count, """
            \(label)
            期望候选：\(expectedBinaries.sorted())
            实际候选：\(values.map { $0.harness.settings["binary"] ?? "<无路径>" }.sorted())
            扫描错误：\(error ?? "无")
            """)
        return matching
    }

    func waitForGuestScan(_ controller: HarnessImportController, label: String) -> [HarnessDiscoveryCandidate] {
        let finished = poll { !nativeCheckText(in: controller.view).contains("正在查找代理…") }
        return guestCandidates(controller.candidates, label: label,
                               error: finished ? scanError(in: controller.view) : "20 秒内未收到扫描结果")
    }

    func toggleCandidate(_ candidate: HarnessDiscoveryCandidate) {
        let toggle = nativeCheckControl(view, candidate.harness.id, as: NSButton.self)!
        toggle.state = .on
        nativeCheckClick(toggle)
    }

    precondition(wizard.selectedEnvironmentID == "local")
    nativeCheckScrollableForm(wizard)
    wait("打开向导应直接发现本机代理") { wizard.candidates.contains { $0.harness.settings["binary"] == localBinary.path } }
    capture("01-environment-local", view)
    choose(sandbox.name)
    precondition(wizard.candidates.isEmpty, "切换环境后不能再提交上一次的结果")
    capture("02-environment-sandbox", view)
    wait("发现 Sandbox 中可导入的代理") {
        nativeCheckText(in: view).contains("可导入") &&
            wizard.candidates.contains { $0.version == "1.6.2" && $0.supported }
    }
    guard let sandboxCandidate = wizard.candidates.first(where: { $0.supported }) else {
        preconditionFailure("支持交互式进程的 Sandbox 应允许选中已发现的代理")
    }
    toggleCandidate(sandboxCandidate)
    precondition(nativeCheckButton(view, "导入 1 项")?.isEnabled == true)
    capture("03-sandbox-discovered", view)
    choose(empty.name)
    wait("空环境扫描完成") {
        nativeCheckText(in: view).contains("未找到代理") && nativeCheckControl(view, "import-manual", as: NSButton.self)?.isEnabled == true
    }
    capture("04-empty", view)
    choose(failure.name)
    wait("显示连接失败") {
        nativeCheckText(in: view).contains("无法扫描运行环境") && nativeCheckButton(view, "重试扫描")?.isEnabled == true
    }
    if scanError(in: view)?.contains("Connection refused") != true, let details = nativeCheckButton(view, "诊断详情") {
        details.performClick(nil)
    }
    let failureDetail = scanError(in: view)
    precondition(failureDetail?.contains("Connection refused") == true, "应显示合成 SSH 连接错误：\(failureDetail ?? "无")")
    capture("05-scan-failure", view)

    let manual = RuntimeEditorController(store: store, instance: nil, startingEnvironmentID: id,
                                        startingType: .cohub, fixesEnvironment: true, continuesWithAuthentication: true,
                                        openVerification: { opened.append($0) })
    let manualWindow = NSWindow(contentRect: window.contentRect(forFrameRect: window.frame), styleMask: [.borderless],
        backing: .buffered, defer: false)
    manualWindow.appearance = appearance
    manualWindow.contentViewController = manual
    capture("06-manual-config", manual.view)
    precondition(manual.selectedEnvironmentID == id && !manualWindow.isVisible)

    choose(guest.name)
    precondition(nativeCheckText(in: view).contains("正在查找代理…"))
    capture("07-scanning", view)
    let candidates = waitForGuestScan(wizard, label: "发现客机中的两个合成 Harness")
    precondition(!wizard.candidates.contains { $0.harness.settings["binary"] == localBinary.path })
    capture("08-review-mixed", view)
    precondition(candidates.allSatisfy { $0.harness.runtimeId == id && $0.supported && !$0.alreadyConfigured })
    precondition(candidates.contains { $0.harness.settings["binary"] == agy.path && $0.version == "1.6.2" && $0.harness.launch?.args == ["acp"] })
    precondition(candidates.contains { $0.harness.settings["binary"] == claude.path && $0.version == claudeVersion && $0.harness.typeId == .claudeCode })
    for (index, candidate) in candidates.enumerated() {
        toggleCandidate(candidate)
        if index == 0 {
            precondition(nativeCheckControl(view, "import-select-all", as: NSButton.self)?.state == .mixed, "部分选择应有混合状态")
        }
    }
    precondition(nativeCheckButton(view, "导入 2 项")?.isEnabled == true)
    let refresh = nativeCheckControl(view, "import-refresh", as: NSButton.self)!
    let manualButton = nativeCheckControl(view, "import-manual", as: NSButton.self)!
    let sourcePicker = nativeCheckControl(view, "import-environment", as: NSPopUpButton.self)!
    let cancel = nativeCheckButton(view, "取消")!
    view.layoutSubtreeIfNeeded()
    func alignment(_ item: NSView) -> NSRect {
        view.convert(item.alignmentRect(forFrame: item.frame), from: item.superview)
    }
    let environmentRect = alignment(sourcePicker)
    for action in [refresh, manualButton] {
        let rect = alignment(action)
        let label = action.accessibilityLabel() ?? ""
        precondition(action.image != nil && action.imagePosition == .imageOnly && !label.isEmpty,
                     "重扫和手动配置需有图标和辅助名称：\(label) \(action.imagePosition.rawValue)")
        precondition(abs(rect.midY - environmentRect.midY) <= 1 && rect.minX >= environmentRect.maxX && !rect.intersects(alignment(cancel)),
                     "环境操作应与选择器对齐：\(label) \(rect)，选择器 \(environmentRect)")
    }
    nativeCheckClick(refresh)
    let rescanned = waitForGuestScan(wizard, label: "重扫后保留所选客机代理")
    precondition(rescanned.allSatisfy { nativeCheckControl(view, $0.harness.id, as: NSButton.self)?.state == .on },
                 "同一安装的临时 ID 改变时仍应保留勾选")
    var imported: [RuntimeInstance] = []
    wizard.didFinish = { peer, agents in
        precondition(peer == store.peerID)
        imported = agents
    }
    capture("09-review-selected", view)
    nativeCheckClick(nativeCheckButton(view, "导入 2 项"))
    wait("没有后续账号操作时，导入后回到代理列表") {
        imported.count == 2 && !store.isBusy
    }
    precondition(Set(imported.map(\.id)) == Set(rescanned.map { $0.harness.id }))

    let manualView = manual.view
    wait("加载客机上的 Cohub SDK 配置") { manual.draft.executionReady && !manual.executableDiscoveryRunning && !store.isBusy }
    nativeCheckEdit(nativeCheckControl(manualView, "nodeBinary", as: NSTextField.self), value: node.path)
    precondition(manual.draft.binding == .bound(runtimeId: id, home: .inherit))
    nativeCheckClick(nativeCheckControl(manualView, "runtime-editor-save", as: NSButton.self))
    wait("保存 Cohub SDK 配置") {
        guard let id = manual.auth?.runtimeID else { return false }
        return store.runtimeInstances.contains { $0.id == id && $0.settings["nodeBinary"] == node.path }
    }
    wait("读取客机的 Cohub 登录状态") {
        manual.auth?.status?.authenticated == false && nativeCheckButton(manualView, "登录 Cohub")?.isEnabled == true
    }
    precondition(nativeCheckButton(manualView, "稍后设置")?.isEnabled == true)
    capture("10-setup-saved-not-signed-in", manualView)
    nativeCheckClick(nativeCheckButton(manualView, "登录 Cohub"))
    wait("收到合成设备验证码") { nativeCheckText(in: manualView).contains("TEST-CODE") }
    precondition(opened.map(\.absoluteString) == ["https://example.invalid/authorize"])
    capture("11-setup-device-code", manualView)
    wait("授权完成") {
        nativeCheckText(in: manualView).contains("合成 Cohub 账号") &&
            nativeCheckButton(manualView, "完成")?.isEnabled == true && !store.isBusy
    }
    capture("12-setup-signed-in", manualView)
    let cohubID = manual.auth!.runtimeID
    try! transport.catalogOperation(.read, source: "核对导入后的目录") { app in
        let stored = try app.listAgentHarnesses().harnesses
        for candidate in rescanned {
            let harness = stored.first { $0.id == candidate.harness.id }
            precondition(harness?.runtimeBinding == .bound(runtimeId: id, home: .inherit))
        }
        let cohub = stored.first { $0.id == cohubID }
        precondition(cohub?.typeId == .cohub && cohub?.runtimeBinding == .bound(runtimeId: id, home: .inherit))
        let rediscovered = guestCandidates(try app.discoverAgentHarnesses(runtimeId: id), label: "重新扫描已保存的客机代理")
        precondition(rediscovered.allSatisfy(\.alreadyConfigured))
        let own = try app.discoverAgentHarnesses(runtimeId: "local")
        precondition(own.contains { $0.harness.settings["binary"] == localBinary.path && !$0.alreadyConfigured })
    }
    // Two devices can use the same environment ID. Even switching back to the
    // original device must not allow its earlier result to replace a fresh one.
    let peer = DeviceStore(transport: transport, peerID: "import-peer")
    let runtime = store.executionEnvironments.first { $0.id == guest.id }!
    let nearby = HarnessImportController.Source(store: store, runtime: runtime, title: L10n.text("{0}（经由 {1}）", "研发环境", "本机"))
    let otherSource = HarnessImportController.Source(store: peer, runtime: runtime, title: L10n.text("{0}（经由 {1}）", "研发环境", "工作站"))
    var responses: [(HarnessImportController.ScanResult) -> Void] = []
    var attempts: [[String]] = []
    let flow = HarnessImportController(sources: [nearby, otherSource], initial: otherSource.key, discover: { _, done in
        responses.append(done)
    }, submit: { source, items, done in
        precondition(source.key == otherSource.key)
        attempts.append(items.map(\.id))
        if attempts.count == 1 {
            let problem = AppProblem.failure(TransportError.rejected("写入失败，请重试。"), source: items[1].name)
            done(.success(.init(importedIDs: [items[0].id], failures: [problem])))
        } else {
            done(.success(.init(importedIDs: Set(items.map(\.id)), failures: [])))
        }
    })
    var revealed: [String] = []
    flow.didFinish = { selectedPeer, agents in
        precondition(selectedPeer == peer.peerID)
        revealed = agents.map(\.id)
    }
    window.contentViewController = flow
    let networkView = flow.view
    let picker = nativeCheckViews(networkView).compactMap { $0 as? NSPopUpButton }.first!
    precondition(picker.titleOfSelectedItem == otherSource.title)
    choose(nearby.title, in: flow)
    choose(otherSource.title, in: flow)
    precondition(responses.count == 3)
    var sameName = rescanned
    for index in sameName.indices { sameName[index].harness.name = "合成代理" }
    responses[2](.success(sameName))
    responses[1](.success([]))
    responses[0](.failure(TransportError.rejected("已过期")))
    precondition(flow.candidates.count == 2 && !nativeCheckText(in: networkView).contains("已过期"))
    func master() -> NSButton { nativeCheckControl(networkView, "import-select-all", as: NSButton.self)! }
    precondition(master().state == .off)
    nativeCheckClick(master())
    precondition(master().state == .on)
    nativeCheckClick(master())
    precondition(master().state == .off && nativeCheckButton(networkView, "导入所选")?.isEnabled == false)
    nativeCheckClick(master())
    capture("14-network-selection", networkView)
    for candidate in sameName {
        guard let toggle = nativeCheckControl(networkView, candidate.harness.id, as: NSButton.self),
              let row = nativeCheckViews(networkView).first(where: { $0 is HarnessCandidateRow && toggle.isDescendant(of: $0) })
        else { preconditionFailure("同名代理应能分开选择") }
        let labels = nativeCheckViews(row).compactMap { $0 as? NSTextField }.filter { !$0.visibleRect.isEmpty }
        guard let version = labels.first(where: { $0.stringValue == candidate.version }),
              let path = labels.first(where: { $0.stringValue == candidate.harness.settings["binary"] }) else {
            preconditionFailure("同名代理须同时显示安装路径和版本")
        }
        let bounds = path.convert(path.bounds, to: row)
        precondition(!bounds.intersects(toggle.convert(toggle.bounds, to: row)) &&
                     abs(version.convert(version.bounds, to: row).midY - row.bounds.midY) <= 1,
                     "同名安装路径应独占一行，版本号须在双行中央")
    }
    nativeCheckClick(nativeCheckButton(networkView, "导入 2 项"))
    let chosen = rescanned.map { $0.harness.id }
    precondition(!picker.isEnabled && revealed.isEmpty && attempts == [chosen])
    precondition(nativeCheckText(in: networkView).contains("已导入 1 项，1 项失败"))
    precondition(nativeCheckButton(networkView, "重试 1 项")?.isEnabled == true)
    precondition(nativeCheckControl(networkView, "import-select-all", as: NSButton.self) == nil,
                 "只剩一个失败项时不应显示全选")
    capture("15-review-partial", networkView)
    nativeCheckClick(nativeCheckButton(networkView, "重试 1 项"))
    precondition(attempts == [chosen, [chosen[1]]] && revealed == chosen, "重试应只提交失败项，完成后返回同一设备的所有已导入代理")

    let again = HarnessImportController(store: store, startingEnvironmentID: guest.id)
    window.contentViewController = again
    let reopened = again.view
    reopened.layoutSubtreeIfNeeded()
    precondition(again.selectedEnvironmentID == guest.id, "从环境进入时应直接使用指定目标")
    let rediscovered = waitForGuestScan(again, label: "发现已保存的实例")
    precondition(rediscovered.allSatisfy(\.alreadyConfigured))
    // The synthetic guest shares this Mac's PATH, so real installations may still be importable.
    precondition(nativeCheckText(in: reopened).contains("已添加")
                 && rediscovered.allSatisfy { nativeCheckControl(reopened, $0.harness.id, as: NSButton.self)?.isEnabled != true },
                 "已保存的代理应归入已添加，且不能再次选择")
    if again.candidates.allSatisfy(\.alreadyConfigured) {
        precondition(nativeCheckButton(reopened, "导入所选") == nil && nativeCheckButton(reopened, "完成")?.isEnabled == true,
                     "全部已添加时无需无效的导入操作")
    }
    capture("13-review-already-configured", reopened)
    precondition(!window.isVisible && !manualWindow.isVisible && !NSApp.isActive)
    print("PASS Harness import wizard: Local, Sandbox and SSH installation discovery, bound import, ACP args, same-environment duplicates, Cohub device authorization")
}
#endif
