import AppKit
import VeluneBindings

@MainActor final class TelemetrySettingsController: SettingsFormController {
    private let store: DeviceStore
    private let back: () -> Void
    private let hub: DeviceHub?
    private let fields = TelemetryFields()
    private let messages = SettingsFormView()
    private let status = SettingsControls.label(L10n.text("正在读取诊断配置…"), secondary: true)
    private let notice = SettingsControls.label("", secondary: true)
    private let diagnostics = SettingsFormView(grouped: true)
    private let testHint = SettingsControls.label("", secondary: true)
    private let health = SettingsControls.label("", secondary: true)
    private weak var exportStatus: DisclosureSectionView?
    private var busy = false
    private var applied = false
    var hasPendingChanges: Bool { fields.hasChanges }
    private var healthTask: Task<Void, Never>?

    private lazy var save = SettingsControls.button(L10n.text("保存")) { [weak self] in self?.saveProfile() }
    private lazy var test = SettingsControls.button(L10n.text("发送测试事件")) { [weak self] in self?.testProfile() }
    private lazy var reload = SettingsControls.button(L10n.text("重新读取")) { [weak self] in self?.reloadProfile() }

    init(store: DeviceStore, hub: DeviceHub?, back: @escaping () -> Void) {
        self.store = store
        self.hub = hub
        self.back = back
        super.init(grouped: true)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit { healthTask?.cancel() }

    override func loadView() {
        super.loadView()
        let returnButton = SettingsControls.button(L10n.text("返回通用"), action: back)
        returnButton.image = NSImage(systemSymbolName: "chevron.left", accessibilityDescription: nil)
        returnButton.imagePosition = .imageLeading
        let navigation = SettingsFormView()
        navigation.add(ToolUI.row(returnButton, NSView(), reload, save))
        form.addSection(navigation)
        form.group()
        form.row(L10n.text("本地遥测"), fields.preference)
        notice.isHidden = true
        form.add(notice)
        fields.addConnection(to: form)
        form.add(status)
        fields.changed = { [weak self] in
            guard let self else { return }
            fields.updateSummary()
            messages.clear()
            messages.isHidden = true
            status.stringValue = fields.hasChanges ? L10n.text("修改尚未保存。") : ""
            updateControls()
        }

        form.addSection(diagnostics)
        diagnostics.section(L10n.text("导出诊断"))
        exportStatus = diagnostics.disclosure(L10n.text("导出状态"), content: health)
        diagnostics.add(ToolUI.row(testHint, NSView(), test))
        messages.isHidden = true
        diagnostics.add(messages)
        if let hub {
            form.group()
            form.add(SettingsLink(L10n.text("设备遥测")) { [weak self] in
                guard let self else { return }
                RemoteTelemetryController.present(from: self, hub: hub)
            })
        }
        readProfile()
    }

    private func reloadProfile() {
        guard fields.hasChanges else { readProfile(); return }
        confirmDeviceAction(in: view.window, title: L10n.text("放弃未保存的修改？"),
                            detail: L10n.text("此操作会丢弃当前未保存的修改。"),
                            action: L10n.text("重新读取")) { [weak self] in self?.readProfile() }
    }

    private func showHealth(_ snapshot: TelemetrySnapshot) {
        applied = snapshot.applied
        notice.stringValue = TelemetryStatus.notice(snapshot) ?? ""
        notice.isHidden = notice.stringValue.isEmpty
        let summary = TelemetryStatus.exportSummary(snapshot)
        exportStatus?.isHidden = summary == nil
        exportStatus?.summary = summary
        if summary != nil { health.stringValue = TelemetryStatus.detail(snapshot) }
    }

    private func readProfile() {
        run { owner in (try owner.binding.savedSettings(), try owner.binding.snapshot()) } success: { controller, result in
            controller.show(result)
        }
    }

    private func show(_ result: (TelemetrySettings, TelemetrySnapshot)) {
        let (settings, snapshot) = result
        fields.show(settings)
        messages.clear()
        messages.isHidden = true
        showHealth(snapshot)
        observeHealth()
    }

    private func saveProfile() {
        guard let revision = fields.saved?.revision else { return }
        do {
            let profile = try fields.draft()
            let value = fields.value
            run { owner in
                let saved = try owner.saveSettings(revision: revision, preference: value, profile: profile)
                return (saved, try owner.binding.snapshot())
            } success: { controller, result in controller.show(result) }
        } catch {
            status.stringValue = ClientTelemetry.message(error)
            updateControls()
        }
    }

    private func testProfile() {
        do {
            guard let profile = try fields.draft() else { return }
            run { owner in (try owner.binding.sendTest(profile: profile), try owner.binding.snapshot()) } success: { controller, outcome in
                let (result, snapshot) = outcome
                controller.showHealth(snapshot)
                if controller.fields.hasChanges { controller.status.stringValue = L10n.text("修改尚未保存。") }
                controller.messages.isHidden = false
                controller.messages.clear()
                controller.messages.row(L10n.text("链路"), SettingsControls.label(TelemetryStatus.testResult(result.traces)))
                controller.messages.row(L10n.text("日志"), SettingsControls.label(TelemetryStatus.testResult(result.logs)))
                controller.messages.row(L10n.text("指标"), SettingsControls.label(TelemetryStatus.testResult(result.metrics)))
            }
        } catch {
            status.stringValue = ClientTelemetry.message(error)
            updateControls()
        }
    }

    private func observeHealth() {
        healthTask?.cancel()
        guard let transport = store.transport else { return }
        healthTask = Task { [weak self] in
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(1)) } catch { return }
                let snapshot = await Task.detached { try? transport.telemetryCoordinator().binding.snapshot() }.value
                guard let self, !Task.isCancelled else { return }
                guard let snapshot, !busy else { continue }
                if snapshot.revision != fields.saved?.revision {
                    if fields.hasChanges {
                        status.stringValue = L10n.text("配置已更改，请重新读取后再编辑。")
                        status.isHidden = false
                    } else {
                        readProfile()
                    }
                } else {
                    let wasApplied = applied
                    showHealth(snapshot)
                    if applied != wasApplied { updateControls() }
                }
            }
        }
    }

    private func run<T: Sendable>(_ work: @escaping @Sendable (ClientTelemetry) throws -> T,
                                   success: @escaping (TelemetrySettingsController, T) -> Void) {
        guard !busy else { return }
        guard let transport = store.transport else {
            status.stringValue = L10n.text("诊断配置暂不可用")
            updateControls()
            return
        }
        busy = true
        status.stringValue = L10n.text("正在处理…")
        updateControls()
        Task { [weak self] in
            let result = await Task.detached { Result { try work(transport.telemetryCoordinator()) } }.value
            guard let self else { return }
            busy = false
            switch result {
            case .success(let value):
                status.stringValue = ""
                success(self, value)
            case .failure(let error): status.stringValue = ClientTelemetry.message(error)
            }
            updateControls()
        }
    }

    private func updateControls() {
        let reason = busy ? L10n.text("正在处理诊断配置。") : fields.saved == nil ? L10n.text("请先读取诊断配置。") : nil
        status.isHidden = status.stringValue.isEmpty
        diagnostics.isHidden = fields.saved == nil
        fields.enable(reason == nil)
        let missing = fields.missingAddress ? L10n.text("请先填写 OTLP/gRPC 地址。") : nil
        testHint.stringValue = missing ?? (fields.hasChanges
            ? L10n.text("使用当前填写的连接测试，不保存修改。")
            : L10n.text("使用已保存的连接测试。"))
        let unchanged = applied && !fields.hasChanges ? L10n.text("没有待保存的修改。") : nil
        ToolUI.availability(save, blocked: reason ?? (fields.value == .on ? missing : nil) ?? unchanged)
        ToolUI.availability(test, blocked: reason ?? missing)
        ToolUI.availability(reload, blocked: busy ? L10n.text("正在处理诊断配置。") : store.transport == nil ? L10n.text("诊断配置暂不可用。") : nil)
    }
}
