import AppKit
import Combine

@MainActor final class IPadInstallationController: SettingsSheetController {
    private let model: IPadInstallationModel
    private var watch: AnyCancellable?
    private let repository = SettingsControls.label("", secondary: true)
    private let status = SettingsControls.label("", secondary: true)
    private lazy var choose = SettingsControls.button(L10n.text("选择…")) { [weak self] in self?.model.chooseRepository() }
    private lazy var team = SettingsControls.field(L10n.text("签名团队 ID"), value: model.teamID, prompt: L10n.text("填写团队 ID")) { [weak self] in self?.model.teamID = $0 }
    private lazy var device = SettingsControls.popup("iPad", options: [], selected: -1) { [weak self] index in
        guard let self else { return }
        model.selectedDeviceID = index > 0 && model.devices.indices.contains(index - 1) ? model.devices[index - 1].id : ""
    }
    private lazy var refresh = SettingsControls.button(L10n.text("刷新")) { [weak self] in self?.model.refreshDevices(manual: true) }
    private lazy var install = SettingsControls.button(L10n.text("安装")) { [weak self] in self?.model.install() }
    private lazy var close = ToolButton(L10n.text("关闭"), key: "\u{1b}") { [weak self] in self?.dismiss?() }

    init(model: IPadInstallationModel, dismiss: @escaping () -> Void) {
        self.model = model
        super.init()
        self.dismiss = dismiss
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        form.section(L10n.text("安装到 iPad"))
        form.row(L10n.text("源码目录"), ToolUI.row(repository, NSView(), choose))
        repository.isSelectable = true
        repository.maximumNumberOfLines = 1
        repository.lineBreakMode = .byTruncatingMiddle
        choose.setAccessibilityLabel(L10n.text("选择 Velune 源码目录"))
        form.row(L10n.text("签名团队 ID"), team)
        form.add(ToolUI.row(SettingsControls.label("iPad"), NSView(), device, refresh))
        let prerequisites = SettingsFormView()
        prerequisites.note(L10n.text("在 Xcode 中登录签名团队的 Apple 账号。"))
        prerequisites.note(L10n.text("连接并解锁 iPad，信任此 Mac，开启开发者模式。"))
        form.disclosure(L10n.text("安装前准备"), content: prerequisites)
        form.note(L10n.text("安装所选源码目录的版本，保留应用数据。"))
        status.isSelectable = true
        form.add(status)
        actions(trailing: [close, install])
        watch = model.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.update() }
        update()
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        model.refreshDevices()
    }

    private func update() {
        repository.stringValue = model.repository.isEmpty ? L10n.text("尚未选择") : model.repository
        repository.toolTip = model.repository
        let names = [L10n.text("请选择 iPad")] + model.devices.map(\.name)
        if device.itemTitles != names {
            device.removeAllItems()
            for name in names { device.menu?.addItem(NSMenuItem(title: name, action: nil, keyEquivalent: "")) }
        }
        let index = model.devices.firstIndex { $0.id == model.selectedDeviceID }.map { $0 + 1 } ?? 0
        device.selectItem(at: index)
        status.stringValue = model.status
        status.isHidden = model.status.isEmpty
        let busy = model.installing || model.refreshing
        choose.isEnabled = !model.installing
        team.isEnabled = !model.installing
        device.isEnabled = !busy
        refresh.observeFeedback(model.refreshFeedback)
        refresh.isEnabled = !busy
        close.isEnabled = !model.installing
        let reason: String?
        if model.installing { reason = L10n.text("正在安装到 iPad。") }
        else if model.refreshing { reason = L10n.text("正在查找已连接的 iPad。") }
        else if model.repository.isEmpty { reason = L10n.text("请选择 Velune 源码目录。") }
        else if model.teamID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { reason = L10n.text("请填写签名团队 ID。") }
        else { reason = index > 0 ? nil : L10n.text("请选择要安装的 iPad。") }
        ToolUI.availability(install, blocked: reason)
    }
}
