#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    static func checkSubscriptionModels(parent: NSWindow, output: URL) {
        let store = DeviceStore.preview()
        guard let template = store.providerTemplates.first(where: { $0.authenticationSource == .devinCli }) else {
            fail("订阅预设缺少 Devin")
        }
        require(template.kind == .subscription && template.executableCommand == "devin", "Devin 必须使用自己的 CLI")
        var requests: [(SubscriptionModelSource, (Result<[VeluneBindings.SubscriptionModel], Error>) -> Void)] = []
        let flow = ProviderCreationFlow(back: {}, showProvider: { _ in }, readSubscription: { requests.append(($0, $1)) })
        let editor = ProviderEditorController(store: store, provider: nil, template: template, creation: flow, dismiss: {})
        let binary = "/synthetic/bin/devin"
        editor.composition.cliBinary = binary
        editor.composition.cliSSHDestination = "user@guest"
        let size = SettingsControls.sheetSize(NSSize(width: 685, height: 530), in: parent)
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                  styleMask: [.borderless], backing: .buffered, defer: true)
        window.contentViewController = editor
        window.setContentSize(size)
        defer { window.close() }
        settle(window)
        func press(_ name: String) {
            guard let button = nativeCheckButton(editor.view, name), button.isEnabled else { fail("缺少可用操作「\(name)」") }
            performAction(button, description: name)
            settle(window)
        }
        func choice(_ name: String) -> NSButton? {
            nativeCheckControl(editor.view, "model-choice-" + name, as: NSButton.self)
        }
        func search(_ text: String) {
            let field = nativeCheckControl(editor.view, "model-choices-search", as: NSSearchField.self)!
            field.stringValue = text
            field.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: field))
            settle(window)
        }
        let models = [VeluneBindings.SubscriptionModel(id: "a-1", label: "推理模型", needsSelection: true), .init(id: "b-2", label: "通用模型")]
        require(!editor.usesHTTP && !editor.usesAPIKey && !editor.canDiscoverExecutables,
                "SSH 上的 Devin 应使用目标的 CLI 和账户，不应要求 API key 或显示本机程序")
        require(editor.composition.quotaSource == .devinCliUsage,
                "Devin 订阅应自动读取所选账户的额度")
        capture(window, to: output, as: "settings-devin-provider")
        press("继续")
        require(requests.count == 1 && requests[0].0 == .acp(backend: .devinCli(binary: binary, sshDestination: "user@guest")), "应在所选执行目标读取订阅")
        press("上一步")
        editor.composition.cliSSHDestination = "other-guest"
        press("继续")
        require(requests.count == 2 && requests.last?.0 == .acp(backend: .devinCli(binary: binary, sshDestination: "other-guest")), "切换执行目标应重读目录")
        requests[0].1(.success([.init(id: "old", label: "过期模型")]))
        settle(window)
        require(choice("old") == nil, "旧连接迟到的模型不能出现在新连接上")
        requests[1].1(.failure(TransportError.rejected("请在执行环境中运行 devin auth login。")))
        settle(window)
        require(nativeCheckButton(editor.view, "创建提供商")?.isEnabled == false, "读取失败不能悄悄创建空订阅")
        capture(window, to: output, as: "settings-devin-sign-in")
        press("重试")
        requests.last!.1(.success(models))
        settle(window)
        require(choice("a-1")?.state == .off && choice("b-2")?.state == .off, "不得预先替用户选择订阅模型")
        choice("b-2")?.performClick(nil)
        search("a-1")
        choice("a-1")?.performClick(nil)
        search("")
        require(choice("b-2")?.state == .on && choice("a-1")?.state == .on, "跨搜索选择应保留")
        require(requests.count == 4 && requests[3].0 == .acpSelection(backend: editor.normalizedBackend, modelIds: ["a-1"])
                && nativeCheckButton(editor.view, "创建提供商")?.isEnabled == false,
                "只读取勾选模型的档位，完成前不能保存")
        requests[3].1(.failure(NSError(domain: "Subscription", code: 1)))
        settle(window)
        search("a-1")
        search("")
        require(requests.count == 4 && choice("a-1")?.state == .on, "搜索不能重试或清除勾选")
        press("重试")
        require(requests.count == 5 && requests[4].0 == requests[3].0, "应只重试未读取的模型")
        requests[4].1(.success([.init(id: "a-1", label: "推理模型", reasoningLevels: ["low", "high"])]))
        settle(window)
        capture(window, to: output, as: "settings-devin-models")
        press("上一步")
        press("继续")
        require(requests.count == 5 && choice("b-2")?.state == .on, "返回同一目标应保留模型草稿")
        press("创建提供商")
        guard let saved = store.providers.first(where: { $0.id == flow.providerID }) else { fail("未保存 Devin 订阅") }
        require(saved.executionBackend == .devinCli(binary: binary, sshDestination: "other-guest")
                && saved.models.map(\.providerModelId) == ["b-2", "a-1"] && saved.endpoint.isEmpty
                && saved.models[0].reasoningLevels == nil && saved.models[1].reasoningLevels == ["low", "high"],
                "应保存 CLI 目标和明确勾选的模型")
        checkDevinQuota(store: store, provider: saved, window: window, output: output)
        var closed = false
        let add = ProviderEditorController(store: store, provider: saved, dismiss: { closed = true })
        add.prepareModelAddition { target, reply in
            require(target == .acp(backend: saved.executionBackend), "添加模型应读取已保存的执行目标")
            reply(.success(models + [.init(id: "c-3", label: "新增模型", reasoningLevels: ["medium", "high"])]))
        }
        window.contentViewController = add
        window.setContentSize(size)
        settle(window)
        let append = nativeCheckButton(add.view, "添加模型")
        let old = nativeCheckControl(add.view, "model-choice-a-1", as: NSButton.self)
        require(append?.isEnabled == false && old?.isEnabled != true && add.models.count == 2,
                "打开订阅目录应保留已有模型，不能插入空白草稿或重复选择")
        let fresh = nativeCheckControl(add.view, "model-choice-c-3", as: NSButton.self)
        fresh?.performClick(nil)
        settle(window)
        require(append?.isEnabled == true && add.models.count == 3, "只有选中新模型后才可添加")
        capture(window, to: output, as: "settings-devin-add-models")
        nativeCheckClick(append)
        settle(window)
        let updated = store.providers.first { $0.id == saved.id }
        require(closed && updated?.models.map(\.providerModelId) == ["b-2", "a-1", "c-3"]
                && updated?.models.last?.reasoningLevels == ["medium", "high"]
                && updated?.models.prefix(2).map(\.recordKey) == saved.models.map(\.recordKey),
                "追加模型必须保留原有模型及其路由引用")
        let full = ProviderEditorController(store: store, provider: updated, dismiss: {})
        full.prepareModelAddition { _, reply in reply(.success(models)) }
        window.contentViewController = full
        window.setContentSize(size)
        settle(window)
        require(nativeCheckText(in: full.view).contains("已添加全部订阅模型")
                && nativeCheckButton(full.view, "添加模型")?.isEnabled == false,
                "目录全部已添加时，应能确认结果且不会提交空修改")
        capture(window, to: output, as: "settings-devin-all-added")
        for template in store.providerTemplates where template.kind == .subscription && template.authenticationSource != .devinCli {
            let sample = DeviceStore.preview()
            var account = saved
            account.name = template.name
            account.id = template.id
            account.authenticationSource = template.authenticationSource
            account.quotaSource = .none
            account.requestProfile = template.requestProfile
            account.endpoint = template.endpoint
            account.protocol = template.protocol
            var composition = template.composition
            if let executable = template.executableCommand { composition.cliBinary = "/synthetic/bin/" + executable }
            account.executionBackend = composition.executionBackend
            sample.editPreviewGateway { $0.providers = [account] }
            let detail = ProviderSettingsController(store: sample)
            window.contentViewController = detail
            window.setContentSize(size)
            settle(window)
            require(nativeCheckButton(detail.view, "从订阅添加…") != nil, "订阅详情应能追加模型 " + template.id)
            let picker = ProviderEditorController(store: sample, provider: account, dismiss: {})
            picker.prepareModelAddition { source, reply in
                let expected: SubscriptionModelSource = template.authenticationSource == .antigravityCli
                    ? .acp(backend: account.executionBackend) : .saved(gatewayId: sample.gateway.id, providerId: account.id)
                require(source == expected, "必须使用提供商自己的登录和执行环境 " + template.id)
                reply(.success(models + [.init(id: "new-model", label: "新增模型")]))
            }
            window.contentViewController = picker
            window.setContentSize(size)
            settle(window)
            guard let item = nativeCheckControl(picker.view, "model-choice-new-model", as: NSButton.self)
            else { fail("订阅追加入口未显示目录 " + template.id) }
            item.performClick(nil)
            settle(window)
            require(picker.models.map(\.providerModelID) == ["b-2", "a-1", "new-model"], "追加应保留原有模型 " + template.id)
            if template.authenticationSource == .codexOAuth { capture(window, to: output, as: "settings-codex-add-models") }
        }
        print("PASS Devin subscription: native model selection, target changes, stale replies, retry, save and append")
    }

    private static func checkDevinQuota(store: DeviceStore, provider: ProviderSummary, window: NSWindow, output: URL) {
        let now = Int64(Date.now.timeIntervalSince1970 * 1_000)
        let windows = [Int64(86_400), 604_800].map { seconds in
            QuotaWindowObservation(id: "window:\(seconds)", modelIds: nil, usedPercent: seconds == 86_400 ? 42 : 55,
                                   resetAtMs: now + seconds * 500, windowMs: seconds * 1000, observedAtMs: now,
                                   expiresAtMs: now + 60_000, pace: nil)
        }
        store.quotaStore.readForCheck = { id, _, reply in
            require(id == provider.id, "不能读取其他账户的额度")
            reply(.success(QuotaObservation(freshness: .fresh, windows: windows, balances: [],
                                            available: nil, refreshing: false, problem: nil)))
        }
        defer { store.quotaStore.readForCheck = nil }
        let editor = ProviderEditorController(store: store, provider: provider, dismiss: {})
        let size = window.contentLayoutRect.size
        window.contentViewController = editor
        window.setContentSize(size)
        settle(window)
        guard let table = descendants(editor.view).compactMap({ $0 as? ToolTable }).first(where: { table in
            table.rows.contains { $0.title == L10n.text("额度与使用上限") }
        }), let row = table.rows.firstIndex(where: { $0.title == L10n.text("额度与使用上限") }) else {
            fail("保存后应能进入 Devin 额度与使用上限")
        }
        table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        settle(window)
        guard let daily = nativeCheckControl(editor.view, "quota-limit-window:86400", as: ToolPicker.self),
              nativeCheckControl(editor.view, "quota-limit-window:604800", as: ToolPicker.self) != nil,
              nativeCheckButton(editor.view, "历史…") != nil else {
            fail("日、周两项额度均应可设置上限，并可查看历史")
        }
        capture(window, to: output, as: "settings-devin-quota")
        require(nativeCheckButton(editor.view, "刷新")?.isEnabled == true, "应能手动刷新 Devin 额度")
        daily.selectItem(at: 1)
        performAction(daily, description: "设置 Devin 日额度上限")
        settle(window)
        require(editor.quotaLimits.map(\.windowId) == ["window:86400"], "单独设置日上限不应改写周上限")
        guard let allowance = nativeCheckControl(editor.view, "quota-daily-window:604800", as: ToolPicker.self),
              let index = allowance.itemTitles.firstIndex(of: "14%") else {
            fail("周额度应可按七天均分为每日 14%")
        }
        allowance.selectItem(at: index)
        performAction(allowance, description: "设置周额度的每日上限")
        settle(window)
        require(editor.quotaLimits.first { $0.windowId == "window:604800" }?.dailyPercent == 14 &&
                editor.quotaLimits.first { $0.windowId == "window:86400" }?.maxUsedPercent == 50,
                "按天分配周额度不能改写独立的日额度上限")
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        settle(window)
        editor.composition.cliSSHDestination = "different-guest"
        table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        settle(window)
        require(nativeCheckButton(editor.view, "历史…") == nil && nativeCheckButton(editor.view, "刷新") == nil,
                "切换目标后不应继续显示旧账户的额度和历史")
    }
}
#endif
