#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    static func checkProviderReview(settings: NSWindow, local: DeviceStore, windows: AuxiliaryWindows) {
        let checks = [
            (1, "创建期间禁止修改待保存模型，失败保留草稿", checkSaveDuringCreation()),
            (2, "同 ID 切换账户时清除旧额度、发起新读并拒收迟到读数", checkQuotaIdentity()),
            (5, "额度更新时，历史按钮保留焦点与指标", checkQuotaFocus()),
            (6, "已有设置 Sheet 时，历史跳转延后交付", checkHistoryRoute(settings: settings, local: local, windows: windows)),
            (7, "同设备重开公开目录接收第一次读取的目录", checkReopenedCatalog()),
        ]
        for (number, description, passed) in checks {
            print("\(passed ? "PASS" : "FAIL") provider review \(number) \(description)")
        }
        require(checks.allSatisfy(\.2), "提供商审查回归")
    }

    private static func reviewWindow(_ content: NSViewController? = nil) -> NSWindow {
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(x: 0, y: 0, width: 720, height: 560),
                                                  styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentViewController = content
        settle(window)
        return window
    }

    private static func checkSaveDuringCreation() -> Bool {
        let store = DeviceStore.preview()
        let before = store.providers.count
        var reply: ((Result<Void, Error>) -> Void)?
        var snapshots: [[String]] = []
        store.previewProviderSaveForCheck = { draft, completion in
            snapshots.append(draft.models.map(\.providerModelId))
            reply = completion
        }
        let wizard = ProviderCreationController(store: store, dismiss: {}, checkConnection: { _ in nil }, showProvider: { _ in })
        let window = reviewWindow(wizard)
        defer { window.close() }
        func field(_ title: String) -> NSTextField? {
            descendants(wizard.view).compactMap { $0 as? NSTextField }.first {
                $0.accessibilityLabel() == title && !$0.isHiddenOrHasHiddenAncestor
            }
        }
        func attemptEdit(_ value: String, _ control: NSTextField) {
            guard control.isEditable && control.isEnabled else { return }
            control.stringValue = value
            control.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: control))
            settle(window)
        }
        func click(_ title: String) {
            guard let button = nativeCheckButton(wizard.view, title) else { fail("创建夹具缺少按钮 \(title)") }
            performAction(button, description: title)
            settle(window)
        }
        guard let table = descendants(wizard.view).compactMap({ $0 as? ToolTable }).first,
              let api = store.providerTemplates.first(where: { $0.kind == .api }),
              let row = table.rows.firstIndex(where: { $0.id == api.id }) else { fail("缺少合成 API 预设") }
        table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        settle(window)
        click("继续")
        guard let name = field("名称"), let key = field("API key"), let address = field("服务地址") else { fail("缺少连接步骤") }
        attemptEdit("Synthetic Review", name)
        attemptEdit("http://127.0.0.1:9/v1", address)
        attemptEdit("synthetic-review-key", key)
        click("检查并继续")
        click("添加新模型")
        guard let model = field("模型 ID") else { fail("缺少模型填写") }
        attemptEdit("model-A", model)
        store.beginOperation(.saveProvider)
        settle(window)
        let busyBlocksCreate = nativeCheckButton(wizard.view, "创建提供商")?.isEnabled == false
        store.endOperation(.saveProvider)
        settle(window)
        click("创建提供商")
        guard reply != nil, let pending = field("模型 ID") else { fail("未挂起创建请求") }
        let sidebarAdd = descendants(wizard.view).compactMap { $0 as? NSButton }
            .first { $0.accessibilityIdentifier() == "provider-add-model" }
        let modelActionsFrozen = sidebarAdd?.isEnabled == false
        attemptEdit("model-B", pending)
        let frozenOnFailure = field("模型 ID")?.stringValue == "model-A"
        reply?(.failure(NSError(domain: "Fixture", code: 1, userInfo: [NSLocalizedDescriptionKey: "Delayed write failed"])))
        settle(window)
        let draftRestored = field("模型 ID")?.stringValue == "model-A" && field("模型 ID")?.isEditable == true
            && store.providers.count == before
        click("创建提供商")
        if let pending = field("模型 ID") { attemptEdit("model-C", pending) }
        let frozenOnSuccess = field("模型 ID")?.stringValue == "model-A"
        reply?(.success(()))
        settle(window)
        let saved = store.providers.last?.models.map(\.providerModelId)
        return busyBlocksCreate && modelActionsFrozen && frozenOnFailure && draftRestored && frozenOnSuccess
            && snapshots == [["model-A"], ["model-A"]] && saved == ["model-A"]
    }

    private static func quotaFixture(_ used: Double, named id: String = "window:18000") -> QuotaWindowObservation {
        let now = Int64(Date.now.timeIntervalSince1970 * 1_000)
        return QuotaWindowObservation(id: id, modelIds: nil, usedPercent: used, resetAtMs: now + 600_000,
                                      windowMs: 18_000_000, observedAtMs: now, expiresAtMs: now + 300_000, pace: nil)
    }

    private static func quotaObservation(_ windows: [QuotaWindowObservation]) -> QuotaObservation {
        QuotaObservation(freshness: .fresh, windows: windows, balances: [], available: true, refreshing: false, problem: nil)
    }

    private static func checkQuotaIdentity() -> Bool {
        let store = DeviceStore.preview()
        guard let id = store.providers.first?.id else { fail("缺少测试提供商") }
        var reads: [(Result<QuotaObservation, Error>) -> Void] = []
        store.quotaStore.readForCheck = { _, _, complete in reads.append(complete) }
        store.readProviderQuotas([id])
        reads[0](.success(quotaObservation([quotaFixture(100)])))
        store.readProviderQuotas([id], refresh: true)
        let initial = store.providerQuotas[id]?.windows.first?.usedPercent == 100
        store.editPreviewGateway { $0.providers[0].authentication.accountLabel = "fixture-B" }
        let cleared = store.providerQuotas[id] == nil
        let reread = reads.count == 3
        reads[1](.success(quotaObservation([quotaFixture(99)])))
        let lateRejected = store.providerQuotas[id] == nil
        if reread { reads[2](.success(quotaObservation([quotaFixture(26)]))) }
        let accepted = store.providerQuotas[id]?.windows.first?.usedPercent == 26
        guard initial, cleared, reread, lateRejected, accepted else {
            print("Settings quota identity: initial=\(initial) cleared=\(cleared) reread=\(reread) lateRejected=\(lateRejected) accepted=\(accepted)")
            return false
        }
        return checkComposerQuotaIdentity(store: store, id: id)
    }

    private static func checkComposerQuotaIdentity(store: DeviceStore, id: String) -> Bool {
        let conversation = ConversationStore(device: store)
        let runtimeID = store.runtimeInstances.first?.id ?? "fixture-runtime"
        func request() -> ComposerQuotaRequest {
            ComposerQuotaRequest(runtimeID: runtimeID, selection: .managed(modelRecordKey: "fixture"),
                conversationID: conversation.snapshot?.conversation.id, recordedQuota: conversation.recordedQuotaFacts,
                binding: store.quotaStore.composerBinding(runtimeID: runtimeID), configurationRevision: store.configurationRevision,
                providerReportRevision: store.providerReportRevision)
        }
        func reply(_ used: Double, to request: ComposerQuotaRequest, token: UUID) {
            let reading = ComposerQuotaEntry(id: "provider:\(store.gateway.id):\(id)", name: "Fixture", origin: .provider,
                observation: quotaObservation([quotaFixture(used)]), limits: [], credits: nil)
            store.quotaStore.finishComposerRead(.success([reading]), request: request, token: token, for: conversation)
        }
        guard var base = conversation.snapshot else { return false }
        base.cursor = TranscriptCursor(generation: 41, sequence: 10)
        conversation.checkAccess.apply(base)
        let previous = request()
        let status = conversation.conversationStatus
        let retainedMessages = conversation.snapshot?.messages
        let nextTurn = conversation.nextTurn
        let key = "poll:fixture:observation"
        let failure = Failure(message: "synthetic timeout", code: "timeout", phase: "history_source_validation",
                              currentRevision: nil, failureClass: .unavailable)
        let failed = VeluneBindings.ConversationObservation(cursor: 17, failure: failure)
        conversation.consumeObservation(failed, activityKey: key)
        for _ in 0..<4 {
            conversation.consumePolledSnapshot(.unchanged, scope: conversation.projectionScope())
            conversation.deviceChanged()
            conversation.consumeObservation(failed, activityKey: key)
        }
        guard store.problems.filter({ $0.activityKey == key && $0.resolvedAt == nil }).count == 1,
              conversation.projection.observationFailure != nil, request() == previous,
              conversation.conversationStatus == status, conversation.snapshot?.messages == retainedMessages,
              conversation.nextTurn == nextTurn else { return false }
        base.cursor = TranscriptCursor(generation: 41, sequence: 11)
        conversation.checkAccess.apply(base)
        guard request() == previous, conversation.projection.observationFailure != nil else { return false }
        conversation.consumeObservation(VeluneBindings.ConversationObservation(cursor: 18, failure: nil), activityKey: key)
        guard store.problems.filter({ $0.activityKey == key }).count == 1,
              store.problems.first(where: { $0.activityKey == key })?.resolvedAt != nil,
              conversation.projection.observationFailure == nil, request() == previous else { return false }
        guard let initial = store.quotaStore.beginComposerRead(previous, for: conversation) else { return false }
        reply(100, to: previous, token: initial)
        guard conversation.quotaEntries(for: previous).first?.windows.first?.usedPercent == 100,
              let inFlight = store.quotaStore.beginComposerRead(previous, for: conversation) else { return false }
        var configuration = ConfigurationSnapshot(conversations: [], conversationGroups: [], conversationProjects: [],
            workingDirectoryProjects: [:], showsArchived: true, historyFailures: [], gateways: [store.gateway],
            runtimeInstances: store.runtimeInstances, runtimeTypes: store.runtimeTypes, modelTemplates: [],
            conversationBrowserLimits: store.directory.limits, outlinePresentation: .popover, linkedConversationOpening: .currentTab,
            usageDisplay: .used, deviceUsageDisplay: .remaining, contextUsageDisplay: .used,
            conversationBrowserPreferences: ConversationBrowser().preferences, statusLine: [], providerImportTypes: [],
            protocols: store.protocols, selectedRuntimeInstanceId: nil, runtimeAvailability: defaultRuntimeAvailability(store.runtimeInstances))
        store.directory.accept(configuration)
        configuration.showsArchived = false
        // Replacing a key can leave every user-facing account field unchanged.
        configuration.gateways[0].providers[0].authenticationGenerations = .init(model: 2, quota: 1)
        store.applyQuotaConfiguration(configuration)
        let current = request()
        guard store.directory.showsArchived, store.usageDisplay == .remaining,
              previous.binding != current.binding, conversation.quotaEntries(for: previous).isEmpty,
              let currentRead = store.quotaStore.beginComposerRead(current, for: conversation) else { return false }
        reply(26, to: current, token: currentRead)
        reply(99, to: previous, token: inFlight)
        return conversation.quotaEntries(for: current).first?.windows.first?.usedPercent == 26
            && conversation.quotaEntries(for: previous).isEmpty
    }

    private static func checkQuotaFocus() -> Bool {
        let store = DeviceStore.preview()
        guard let id = store.providers.first?.id else { fail("缺少测试提供商") }
        var opened: (provider: String, metric: QuotaMetric?)?
        let detail = ConversationStatusDetailsController(section: .quota, device: store) { provider, metric in
            opened = (provider, metric)
        }
        let window = reviewWindow(detail)
        defer { window.close() }
        let first = quotaFixture(26)
        let second = quotaFixture(48, named: "window:604800")
        var account = ComposerQuotaEntry(id: "provider:\(store.gateway.id):\(id)", name: "Fixture", origin: .provider,
                                         observation: quotaObservation([first, second]), limits: [], credits: nil)
        detail.update(status: .init(), accounts: [account], branch: nil, display: .used, quotaDisplay: .used, quotaProblem: nil)
        guard nativeCheckButton(detail.view, "历史…") == nil else { fail("账户面板不应保留每窗口历史按钮") }
        guard let button = nativeCheckButton(detail.view, "设置…"), window.makeFirstResponder(button),
              window.firstResponder === button else { fail("无法准备账户设置按钮键盘焦点") }
        account.observation.windows[1].usedPercent = 62
        detail.update(status: .init(), accounts: [account], branch: nil, display: .used, quotaDisplay: .used, quotaProblem: nil)
        let preserved = window.firstResponder === button && button.window === window
        (window.firstResponder as? NSButton)?.performClick(nil)
        return preserved && opened?.provider == id && opened?.metric == nil
    }

    private static func checkHistoryRoute(settings: NSWindow, local: DeviceStore, windows: AuxiliaryWindows) -> Bool {
        guard let settings = settings as? AuxiliaryCheckWindow,
              let controller = windows.showSettings(tab: .providers) as? SettingsWindowController,
              let page = controller.currentPage as? ProviderSettingsController, let provider = local.providers.last else {
            fail("无法准备设置 Sheet 路由")
        }
        let composer = reviewWindow()
        defer { composer.close() }
        let otherSheet = reviewWindow()
        settings.attachedSheetForCheck = otherSheet
        defer { settings.attachedSheetForCheck = nil; otherSheet.close(); page.presentHistoryForCheck = nil }
        var delivered: [(String, QuotaMetric?)] = []
        page.presentHistoryForCheck = { delivered.append(($0, $1)) }
        let first = QuotaMetric.window(id: "window:18000", modelIDs: nil)
        let latest = QuotaMetric.window(id: "window:604800", modelIDs: ["fixture-model"])
        let jump = ToolButton("历史…") { windows.showProviderSettings(device: local, id: provider.id, metric: first) }
        composer.contentView = jump
        jump.performClick(nil)
        windows.showProviderSettings(device: local, id: provider.id, metric: latest)
        let waited = delivered.isEmpty && settings.attachedSheet === otherSheet
        settings.attachedSheetForCheck = nil
        NotificationCenter.default.post(name: NSWindow.didEndSheetNotification, object: settings)
        settle(settings)
        return waited && delivered.count == 1 && delivered.first?.0 == provider.id && delivered.first?.1 == latest
    }

    private static func checkReopenedCatalog() -> Bool {
        let store = DeviceStore.preview()
        var complete: ((Result<[CatalogModel], Error>) -> Void)?
        var reads = 0
        let reader: ModelTemplatePickerController.CatalogRead = { callback in
            reads += 1
            store.beginOperation(.publicModels)
            complete = callback
        }
        var first: ModelTemplatePickerController? = .init(store: store, mode: .library, dismiss: {}, readCatalog: reader)
        let window = reviewWindow(first)
        defer { window.close() }
        window.contentViewController = nil
        first = nil
        let second = ModelTemplatePickerController(store: store, mode: .library, dismiss: {}, readCatalog: reader)
        window.contentViewController = second
        settle(window)
        let pending = descendants(second.view).compactMap { $0 as? NSTextField }.contains { $0.stringValue == "正在读取目录。" }
        store.endOperation(.publicModels)
        complete?(.success([CatalogModel(sourceProviderID: "fixture", sourceProviderName: "Fixture", modelID: "model",
                                        name: "Reopened model", contextWindow: nil, maxOutputTokens: nil, reasoningLevels: nil)]))
        settle(window)
        let table = descendants(second.view).compactMap { $0 as? NSTableView }.first
        return pending && reads == 1 && table?.numberOfRows == 1
    }
}
#endif
