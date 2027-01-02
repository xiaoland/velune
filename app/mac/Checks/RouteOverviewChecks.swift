#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    /// A shared model ID, a route-only daily cap and a standby account must all remain legible together.
    static func checkMixedRoute(output: URL) {
        let store = DeviceStore.preview()
        func account(_ id: String, _ name: String, _ source: ProviderAuthenticationSource, _ model: String, _ title: String) -> ProviderSummary {
            guard var provider = store.providers.first else { fail("缺少测试提供商") }
            provider.id = id
            provider.name = name
            provider.authenticationSource = source
            provider.authentication.method = source == .apiKey ? .apiKey : .oAuth
            provider.authentication.configured = true
            provider.authentication.accountLabel = source == .codexOAuth ? "example" : nil
            provider.authentication.disclosure = nil
            if source != .apiKey, let template = store.providerTemplates.first(where: { $0.authenticationSource == source }) {
                provider.authentication.disclosure = template.disclosure
                provider.quotaSource = template.quotaSource
                provider.executionBackend = template.executionBackend
            } else {
                provider.quotaSource = .none
            }
            provider.models = [ProviderModel(recordKey: id + "-model", providerModelId: model, nickname: title,
                                             contextWindow: 8192, maxOutputTokens: 4096)]
            provider.quotaLimits = []
            return provider
        }
        let providers = [
            account("cli", "Devin", .devinCli, "swe-2-high", "SWE-2 High"),
            account("sub", "ChatGPT1", .codexOAuth, "gpt-6.2-sol", "GPT-6.2 Sol"),
            account("api", "OpenAI", .apiKey, "gpt-6.2-sol", "GPT-6.2 Sol")
        ]
        let week = "window:604800"
        let route = ModelRoute(recordKey: "model_record_0123456789abcdef_12", name: "worker", members: providers.map { $0.models[0].recordKey },
                               strategy: .smart, weights: [:], sticky: nil, preference: .freeFirst, standby: ["api-model"],
                               quotaLimits: ["sub": [QuotaLimit(windowId: week, maxUsedPercent: 100, dailyPercent: 14)]])
        store.editPreviewGateway { gateway in
            gateway.providers = providers
            gateway.routes = [route]
        }
        let now = Int64(Date.now.timeIntervalSince1970 * 1_000)
        store.quotaStore.readForCheck = { id, _, reply in
            if id == "api" {
                reply(.success(QuotaObservation(freshness: .unsupported, windows: [], balances: [], available: nil,
                                                refreshing: false, problem: nil)))
                return
            }
            let periods: [Int64] = [id == "sub" ? 18000 : 86400, 604800]
            let windows = periods.map { period in
                let day = QuotaPolicyObservation(routeName: nil, dailyUsedPercent: 36, dailyResetAtMs: now + 3600000)
                return QuotaWindowObservation(id: "window:\(period)", modelIds: nil, usedPercent: period == 604800 ? 54 : 24,
                        resetAtMs: now + period * 500, windowMs: period * 1000, observedAtMs: now, expiresAtMs: now + 60000,
                        pace: nil, policy: id == "sub" && period == 604800 ? day : nil)
            }
            reply(.success(QuotaObservation(freshness: .fresh, windows: windows, balances: [], available: true,
                                            refreshing: false, problem: nil)))
        }
        store.readProviderQuotas(["cli", "sub", "api"])
        let size = NSSize(width: 760, height: 490)
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                  styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .aqua)
        defer { window.close() }
        let page = ModelRoutesController(store: store)
        window.contentViewController = page
        window.setContentSize(size)
        settle(window)
        capture(window, to: output, as: "settings-route-mixed", atOneX: true)
        func expand(_ title: String, in root: NSView) {
            guard let button = descendants(root).compactMap({ $0 as? DisclosureRow }).first(where: {
                $0.title == title && !$0.isHiddenOrHasHiddenAncestor
            }) else { fail("无法查看「\(title)」") }
            require(!button.isAccessibilityExpanded(), "首次打开时「\(title)」不应挤占成员列表")
            nativeCheckClick(button)
            settle(window)
        }
        func visible(_ root: NSView) -> [NSView] {
            descendants(root).filter { !$0.isHiddenOrHasHiddenAncestor }
        }
        let overview = visible(page.view)
        let labels = overview.compactMap { $0 as? NSTextField }.filter { !$0.visibleRect.isEmpty }.map(\.stringValue)
        require(overview.contains { view in
            guard let field = view as? NSTextField else { return false }
            return field.stringValue == route.recordKey && field.isSelectable && !field.visibleRect.isEmpty
        }, "路由详情需要能选取和复制独立于名称的模型 ID")
        require(providers.allSatisfy { labels.contains($0.name) } && labels.contains("仅作后备")
                && labels.contains("已达每日上限"), "同名模型的来源、后备角色与限额暂停应在首屏可辨：\(labels)")
        require(!overview.contains { $0 is QuotaGroupView }, "账户图表不应打断模型列表")
        SettingsRowGeometryCheck.checkValueInk(in: page.view, expecting: ["已达每日上限", "仅作后备"])
        expand("账户与额度", in: page.view)
        capture(window, to: output, as: "settings-route-mixed-quota", atOneX: true)
        let expanded = visible(page.view)
        let details = expanded.compactMap { ($0 as? NSTextField)?.stringValue }.joined(separator: "\n")
        require(expanded.filter { $0 is QuotaGroupView }.count == 2 && details.contains("36% / 14%")
                && details.contains("路由「worker」") && !details.contains("提供商上限"),
                "展开后应显示两组额度，并把每日限制归于当前路由：\(details)")
        let editor = ModelRouteEditorController(store: store, route: route, dismiss: {})
        window.contentViewController = editor
        window.setContentSize(ModelRouteEditorController.sheetSize)
        settle(window)
        capture(window, to: output, as: "settings-route-mixed-editor", atOneX: true)
        guard let table = nativeCheckControl(editor.view, "model-route-members", as: RouteMemberTable.self),
              let limits = nativeCheckControl(editor.view, "model-route-limits", as: NSButton.self) else {
            fail("同名成员需要保留调序和限额入口")
        }
        let rows = table.rect(ofRow: 0).union(table.rect(ofRow: 2))
        let viewport = table.visibleRect
        nativeCheckClick(limits)
        settle(window)
        capture(window, to: output, as: "settings-route-mixed-limits", atOneX: true)
        guard let daily = nativeCheckControl(editor.view, "quota-daily-window:604800", as: ToolPicker.self),
              let done = nativeCheckControl(editor.view, "route-limits-done", as: NSButton.self) else {
            fail("路由自定限额没有加载")
        }
        require(daily.titleOfSelectedItem == "14%", "进入限额应看到保存的 14%")
        nativeCheckClick(done)
        settle(window)
        expand("模型与订阅说明", in: editor.view)
        let terms = store.disclosures(of: route.members)
        let notes = visible(editor.view).compactMap { ($0 as? NSTextField)?.stringValue }
        require(terms.count == 2 && terms.allSatisfy { notes.contains(L10n.text($0.detail)) },
                "按需展开时应能查看每个订阅的说明")

        let decisions = providers.enumerated().map { index, provider in
            RouteDecision(model: provider.models[0].recordKey, path: [route.recordKey],
                          rank: index == 1 ? nil : (index == 0 ? 1 : 2),
                          reason: ["expiring", "daily_limit", "expiring"][index],
                          active: 0, latencyMs: nil, margin: nil, resetAtMs: index == 0 ? now + 60_000 : nil,
                          depletedWindows: index == 0 ? [week] : [], dailyUsed: index == 1 ? 36 : nil,
                          blockedLimit: route.quotaLimits[provider.id]?.first,
                          retryAtMs: index == 1 ? now + 3_600_000 : nil, cents: nil, lastUsedMs: nil, lastReason: nil)
        }
        let preview = routePreview(store, .success([decisions[0], decisions[2], decisions[1]]))
        guard let panel = preview.contentViewController else { fail("试算未显示结果") }
        preview.contentViewController = nil
        window.contentViewController = panel
        window.setContentSize(panel.preferredContentSize)
        settle(window)
        capture(window, to: output, as: "settings-route-mixed-preview", atOneX: true)
        let reasons = visible(panel.view).compactMap { ($0 as? NSTextField)?.stringValue }.joined()
        require(reasons.contains("重置时间未知") && reasons.contains("额度已用尽") && reasons.contains(" 重置"),
                "临近重置试算需说明重置时间、未知时间和耗尽的额度")
        guard let scroll = panel.view as? NSScrollView, let document = scroll.documentView,
              let form = document.subviews.first as? SettingsFormView else { fail("缺少试算内容") }
        require(form.frame.minX >= 12 && form.frame.minY >= 12 &&
                abs(scroll.contentSize.height - form.frame.maxY - form.frame.minY) < 2,
                "短试算的四周应留白，底部不应空出整行或截断内容：\(form.frame) / \(scroll.contentSize)")
        require(reasons.contains("账户今日已用") && reasons.contains("每日上限 14%") && reasons.contains("后重试"),
                "试算需要区分账户消耗、每日上限和下次重试时间")

        var paid = providers[2]
        let expiry = now + 86_400_000
        let credits = CreditBudget(reserveCents: 100, balanceCents: 5_000, asOfMs: now, expiresAtMs: expiry)
        let price = ModelRate(modelId: paid.models[0].providerModelId, inputCentsPerMillion: 200, outputCentsPerMillion: 1_000)
        paid.budget = ProviderBudget(freeModels: [], rates: [price], credits: credits)
        let connection = ProviderEditorController(store: store, provider: paid, dismiss: {})
        window.contentViewController = connection
        window.setContentSize(NSSize(width: 685, height: 550))
        settle(window)
        expand("余额保护", in: connection.view)
        guard let picker = visible(connection.view).compactMap({ $0 as? NSDatePicker }).first,
              let toggle = visible(connection.view).compactMap({ $0 as? NSSwitch }).first(where: {
                  $0.accessibilityLabel() == "到期时间"
              }) else { fail("已核对的余额应能单独设置到期时间") }
        picker.scrollToVisible(picker.bounds)
        settle(window)
        capture(window, to: output, as: "settings-balance-expiry", atOneX: true)
        require(toggle.state == .on && abs(picker.dateValue.timeIntervalSince1970 * 1000 - Double(expiry)) < 1
                && picker.visibleRect.width >= picker.fittingSize.width - 1, "到期时间未正确还原或输入框被遮挡")
        toggle.state = .off
        nativeCheckClick(toggle)
        settle(window)
        require(viewport.minY <= rows.minY + 1 && viewport.maxY >= rows.maxY - 1,
                "订阅说明不应挤掉第三个后备成员，模型区域 \(rows)，可见范围 \(viewport)")
        require(picker.isHidden && connection.budget.expiresAt == nil && connection.budget.asOf == now
                && connection.budget.reserve == "1.00", "取消到期时间不应改变核对时间或保留额")

        // A failed observation must not erase a configured limit or imply that the account spent it.
        store.quotaStore.readForCheck = { _, _, reply in
            reply(.success(QuotaObservation(freshness: .unknown, windows: [], balances: [], available: nil,
                                            refreshing: false, problem: "暂时无法读取")))
        }
        store.readProviderQuotas(["cli", "sub"])
        let missing = ModelRoutesController(store: store)
        window.contentViewController = missing
        window.setContentSize(size)
        settle(window)
        expand("账户与额度", in: missing.view)
        let withoutReadings = visible(missing.view).compactMap { ($0 as? NSTextField)?.stringValue }.joined()
        require(withoutReadings.contains("每日上限 14%") && withoutReadings.contains("路由「worker」")
                && !withoutReadings.contains("已达每日上限") && !withoutReadings.contains("36%"),
                "读取失败时仍应看得见保存的规则，不应把旧读数当作今日用量")
        capture(window, to: output, as: "settings-route-mixed-missing", atOneX: true)
    }
}
#endif
