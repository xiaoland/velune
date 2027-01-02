import AppKit
import VeluneBindings

@MainActor
final class RuntimeEditorController: SettingsSheetController {
    static let sheetHeight: CGFloat = 480
    let draft: HarnessEditorDraft
    let startingEnvironmentID: String?
    var onDismiss: (() -> Void)?
    private let continuesWithAuthentication: Bool
    private let onSaved: ((RuntimeInstance) -> Void)?
    private let openVerification: (URL) -> Void
    private var observation: ToolObservation?
    private(set) var auth: CohubAuthController?
    private var isSaving = false
    private var editing = true
    private var saveError: String?
    private var launchExpanded = false
    private let feedback = ToolUI.label(secondary: true, lines: 2)
    private lazy var saveButton = primaryButton(L10n.text("保存")) { [weak self] in self?.commit() }
    private lazy var cancel = cancelButton { [weak self] in self?.closeEditor() }
    enum Page {
        case setup, program, directories, launch, account, prompt, viewer, agentInfo

        var title: String {
            switch self {
            case .setup: L10n.text("添加代理")
            case .program: L10n.text("程序")
            case .directories: L10n.text("配置与会话目录")
            case .launch: L10n.text("启动参数与环境变量")
            case .account: L10n.text("账号登录")
            case .prompt: L10n.text("命名提示词")
            case .viewer: L10n.text("原生查看器")
            case .agentInfo: L10n.text("代理信息")
            }
        }
    }

    let page: Page
    var agentInfo: AgentInfo?
    let agentInfoFeedback = ReloadFeedback()
    var discoveryButtons: [NSButton] = []
    var executableCandidates: (key: String, items: [ExecutableCandidate])?
    var discoveringKey: String?
    var executableDiscoveryRunning: Bool { discoveringKey != nil }

    enum AgentInfo { case failed(String), ready(AcpRuntimeInfo) }

    var store: DeviceStore { draft.store }
    var instance: RuntimeInstance? { draft.instance }
    var selectedEnvironmentID: String? { draft.runtimeID }

    init(store: DeviceStore, instance: RuntimeInstance?, startingEnvironmentID: String? = nil,
         startingType: RuntimeKind? = nil, fixesEnvironment: Bool = false, page: Page? = nil,
         continuesWithAuthentication: Bool = false,
         onSaved: ((RuntimeInstance) -> Void)? = nil,
         openVerification: @escaping (URL) -> Void = { NSWorkspace.shared.open($0) }) {
        self.draft = HarnessEditorDraft(store: store, instance: instance, startingEnvironmentID: startingEnvironmentID,
                                        startingType: startingType, fixesEnvironment: fixesEnvironment)
        self.page = page ?? (instance == nil ? .setup : .program)
        self.startingEnvironmentID = startingEnvironmentID
        self.continuesWithAuthentication = continuesWithAuthentication
        self.onSaved = onSaved
        self.openVerification = openVerification
        super.init()
        preferredContentSize = NSSize(width: 590, height: startingEnvironmentID == nil ? Self.sheetHeight : 460)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        observation = ToolObservation { [weak self] in self?.updateValidation() }
        observation?.watch(store)
        saveButton.setAccessibilityIdentifier("runtime-editor-save")
        feedback.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        feedback.isSelectable = true
        updateFooter()
        if let instance {
            let work = ProblemWork.beforeSynchronousOperation(transport: store.transport)
            do { draft.restoreNewConversation(try store.newConversationChoice(for: instance.id)) }
            catch { store.recordProblem(error, source: "读取代理的新会话策略", work: work) }
        }
        loadExecution()
    }

    override func viewWillDisappear() {
        super.viewWillDisappear()
        auth?.stop()
    }

    private func updateFooter() {
        if page == .account || page == .agentInfo {
            actions(trailing: [cancelButton(L10n.text("完成")) { [weak self] in self?.closeEditor() }])
        } else {
            actions(leading: [feedback], trailing: [cancel, saveButton])
        }
    }

    func render() {
        guard editing else { return }
        discoveryButtons.removeAll()
        form.clear()
        form.section(page.title)
        defer { updateValidation() }
        guard draft.executionReady else {
            renderExecution()
            return
        }
        switch page {
        case .setup, .program:
            renderProgram()
            if page == .setup || draft.typeID != instance?.typeId {
                form.section(L10n.text("目录"))
                renderHome(in: form)
                renderDirectories()
                if draft.descriptor?.launchOptions == true {
                    let launch = SettingsFormView()
                    renderLaunch(launch)
                    let count = draft.launchArguments.count + draft.environment.count
                    let section = form.disclosure(L10n.text("启动选项"), content: launch, expanded: launchExpanded,
                                                  summary: count == 0 ? nil : DisclosureSectionView.itemCount(count))
                    section.identify("runtime-editor-launch")
                    section.onChange = { [weak self] in self?.launchExpanded = $0 }
                }
                if draft.supportsNaming { renderAutomaticNaming(form) }
                renderViewer()
            }
        case .directories: renderDirectories()
        case .launch: renderLaunch(form)
        case .prompt: renderNamingPrompt(form)
        case .viewer: renderViewer()
        case .agentInfo:
            if let instance { renderAgent(instance, in: form) }
        case .account:
            if let auth { form.add(auth.view) }
        }
    }

    private func renderProgram() {
        if instance == nil { form.add(enabledControl()) }
        form.row(L10n.text("名称"), SettingsControls.field(L10n.text("名称"), value: draft.name, prompt: L10n.text("必填")) { [weak self] name in
            self?.draft.name = name
            self?.updateValidation()
        })

        let options = draft.types
        let kind = SettingsControls.popup(L10n.text("类型"), options: options.map(\.name),
            selected: options.firstIndex(where: { $0.id == draft.typeID }) ?? -1) { [weak self] index in
            guard let self else { return }
            draft.selectType(options[index].id)
            if draft.typeID != instance?.typeId { auth?.stop() }
            executableCandidates = nil
            render()
        }
        kind.setAccessibilityIdentifier("runtime-editor-type")
        alignPicker(kind)
        disable(kind, reason: draft.executionReady ? nil : L10n.text("请先读取运行环境。"))
        form.row(L10n.text("类型"), kind)

        if draft.fixesEnvironment, let environment = draft.selectedRuntime {
            form.readOnlyValue(L10n.text("运行环境"), environment.agentLocation(on: store))
        } else if page == .setup {
            renderExecution()
        }
        renderPrimaryFields()
        if page == .program, let instance, draft.typeID == instance.typeId,
           case .available(let programs)? = store.executableHealth[instance.id], !programs.isEmpty {
            form.section(L10n.text("已检测到的程序"))
            for program in programs {
                let programLabel = program.version.map { L10n.text("{0}（{1}）", program.path, $0) } ?? program.path
                form.value(program.field == .nodeBinary ? "Node" : L10n.text("程序"), programLabel)
            }
        }
        if !draft.advancedFields.isEmpty {
            let content = SettingsFormView()
            draft.advancedFields.forEach { renderSetting($0, in: content) }
            let disclosure = form.disclosure(L10n.text("自托管端点与 OIDC"), content: content,
                                             expanded: draft.showsAdvancedEndpointFields)
            disclosure.onChange = { [weak self] open in self?.draft.showsAdvancedEndpointFields = open }
        }
    }

    private func renderDirectories() {
        for field in draft.primaryFields where HarnessEditorDraft.isDirectory(field) {
            renderSetting(field, in: form)
        }
    }

    func alignPicker(_ picker: NSPopUpButton) {
        SettingsControls.pickerWidth(picker)
    }

    private func enabledControl() -> NSButton {
        let field = SettingsControls.toggle(L10n.text("启用此代理"), value: draft.enabled) { [weak self] value in
            self?.draft.enabled = value
            self?.updateValidation()
        }
        field.toolTip = L10n.text("启用后可读取历史并创建和执行任务。")
        return field
    }

    private func renderPrimaryFields() {
        let fields = draft.primaryFields.filter { !HarnessEditorDraft.isDirectory($0) && !Self.isViewer($0) }
        for field in fields { renderSetting(field, in: form) }
    }

    private static func isViewer(_ field: SettingField) -> Bool {
        field.key == "nativeViewBinary" || field.key == "nativeViewArgs"
    }

    private func renderViewer() {
        let fields = draft.primaryFields.filter(Self.isViewer)
        guard !fields.isEmpty else { return }
        if page != .viewer { form.section(L10n.text("原生查看器")) }
        fields.forEach { renderSetting($0, in: form) }
    }

    private func renderSetting(_ field: SettingField, in content: SettingsFormView) {
        let value = draft.settings[field.key] ?? field.value
        renderControl(field, value: value, remote: draft.remote, in: content, executable: true) { [weak self] in
            self?.draft.settings[field.key] = $0
            self?.updateValidation()
        }
    }

    func renderControl(_ field: SettingField, value: String, remote: Bool, in content: SettingsFormView,
                       executable: Bool = false, change: @escaping (String) -> Void) {
        let optional = "（可选）"
        let label: String
        if field.key == "nodeBinary", let executable = field.executableDiscovery {
            label = "Node ≥ " + executable.minimumVersion
        } else {
            label = L10n.text(field.label.hasSuffix(optional) ? String(field.label.dropLast(optional.count)) : field.label)
        }
        let help = field.help.map { L10n.text($0) }
        if field.kind == .choice {
            let choices = field.options
            let picker = SettingsControls.popup(label, options: choices.map { L10n.text($0.label) },
                selected: choices.firstIndex(where: { $0.id == value }) ?? -1) { change(choices[$0].id) }
            picker.setAccessibilityIdentifier(field.key)
            picker.toolTip = help
            content.row(label, picker)
            return
        }
        let prompt: String
        var note = help
        switch field.key {
        case "binary":
            prompt = draft.typeID == .acp ? L10n.text("ACP v1 程序的绝对路径") : L10n.text("可执行文件的绝对路径")
            if draft.typeID != .cohub { note = nil }
        case "nodeBinary":
            prompt = field.required ? L10n.text("可执行文件的绝对路径") : L10n.text("可选")
            note = nil
        case "nativeViewBinary":
            prompt = L10n.text("默认使用运行时入口")
            note = nil
        default:
            prompt = field.required ? L10n.text("必填") : L10n.text("可选")
        }
        let text = SettingsControls.field(label, value: value, prompt: prompt, change: change)
        text.setAccessibilityIdentifier(field.key)
        text.setAccessibilityHelp(help)
        text.toolTip = help
        let line = ToolUI.row(text)
        let isPath = field.kind == .filePath || field.kind == .directoryPath
        if isPath && !remote {
            line.addArrangedSubview(SettingsControls.button(L10n.text("选择…")) { [weak text] in
                guard let text, let window = text.window, window.isVisible, NSApp.activationPolicy() != .prohibited else { return }
                let panel = NSOpenPanel()
                panel.canChooseDirectories = field.kind == .directoryPath
                panel.canChooseFiles = field.kind == .filePath
                panel.allowsMultipleSelection = false
                panel.beginSheetModal(for: window) { result in
                    guard result == .OK, let path = panel.url?.path else { return }
                    text.stringValue = path
                    change(path)
                }
            })
        }
        if executable, field.executableDiscovery != nil {
            let followsSearch = value == "search"
            let mode = SettingsControls.popup(label, options: [L10n.text("固定路径"), L10n.text("跟随搜索")],
                selected: followsSearch ? 1 : 0) { [weak self] index in
                    self?.draft.setSearch(index == 1, for: field)
                    self?.executableCandidates = nil
                    self?.render()
                }
            mode.setAccessibilityIdentifier("executable-mode-\(field.key)")
            alignPicker(mode)
            if instance?.typeId == draft.typeID {
                let button = SettingsControls.button(discoveringKey == field.key ? L10n.text("探测中…") : L10n.text("重新检测")) { [weak self] in
                    self?.redetectExecutable(field)
                }
                discoveryButtons.append(button)
                content.row(label, ToolUI.row(NSView(), button, mode))
            } else {
                content.row(label, mode)
            }
            if !followsSearch { content.row(L10n.text("路径"), line) }
        } else {
            content.row(label, line)
        }
        if let note { content.note(note) }
        if let preview = executableCandidates, preview.key == field.key {
            content.add(ExecutableCandidatesView(candidates: preview.items, dismiss: { [weak self] in
                self?.executableCandidates = nil
                self?.render()
            }) { [weak self] path in
                change(path)
                self?.executableCandidates = nil
                self?.render()
            })
        }
    }

    func updateValidation() {
        guard editing else { return }
        updateDiscoveryControls()
        let reason = isSaving ? L10n.text("正在保存代理…") : store.isUpdatingAgents ? L10n.text("正在更新代理配置…") : draft.problem
        disable(saveButton, reason: reason)
        disable(cancel, reason: isSaving ? L10n.text("正在保存代理，请稍候。") : nil)
        feedback.stringValue = reason ?? saveError ?? ""
        feedback.textColor = reason == nil && saveError != nil ? .systemRed : .secondaryLabelColor
        feedback.toolTip = reason ?? saveError
        feedback.isHidden = feedback.stringValue.isEmpty

        let authReason: String?
        if instance?.enabled != true { authReason = L10n.text("启用并保存代理后可管理 Cohub 登录。") }
        else if draft.runtimeAuthConfigurationChanged { authReason = L10n.text("请先保存已修改的配置，再检查或登录。") }
        else { authReason = nil }
        auth?.setUnavailableReason(authReason)
    }

    func inspectCurrentPage() {
        guard let instance, draft.canInspectSavedExecution else { return }
        if page == .account, draft.descriptor?.runtimeAuthentication == true, draft.typeID == instance.typeId, auth == nil {
            let account = CohubAuthController(store: store, runtimeID: instance.id, openVerification: openVerification)
            auth = account
            render()
            if instance.enabled && !draft.runtimeAuthConfigurationChanged { account.inspect() }
        }
    }

    private func closeEditor() {
        guard !isSaving else { return }
        auth?.stop()
        if let onDismiss { onDismiss() } else { dismiss?() }
    }

    private func commit() {
        guard !isSaving, !store.isUpdatingAgents, let saved = draft.submission() else { return }
        isSaving = true
        saveError = nil
        updateValidation()
        store.saveAgent(saved, binding: draft.binding,
            launch: draft.descriptor?.launchOptions == true ? draft.launch : nil,
            newConversation: draft.newConversationSelection) { [weak self] result in
                guard let self else { return }
                isSaving = false
                switch result {
                case .failure(let error):
                    saveError = AppProblem.failure(error, source: "保存代理").localizedDetail
                    updateValidation()
                case .success(let receipt):
                    if continuesWithAuthentication, instance == nil, receipt.agent.typeId == .cohub {
                        showSavedAccount(receipt.agent)
                    } else {
                        closeEditor()
                        onSaved?(receipt.agent)
                    }
                }
            }
    }
    private func showSavedAccount(_ saved: RuntimeInstance) {
        editing = false
        let account = CohubAuthController(store: store, runtimeID: saved.id, allowsLogout: false,
                                          openVerification: openVerification)
        auth = account
        form.clear()
        form.section(L10n.text("登录 Cohub"))
        form.note(L10n.text("已保存代理「{value}」。", saved.name))
        form.add(account.view)
        if !saved.enabled { account.setUnavailableReason(L10n.text("启用并保存代理后可管理 Cohub 登录。")) }

        let finish: () -> Void = { [weak self] in
            self?.closeEditor()
            self?.onSaved?(saved)
        }
        actions(trailing: [cancelButton(L10n.text("稍后设置"), action: finish)])
        account.statusChanged = { [weak self] signedIn in
            guard let self else { return }
            let button = signedIn ? primaryButton(L10n.text("完成"), action: finish) : cancelButton(L10n.text("稍后设置"), action: finish)
            actions(trailing: [button])
        }
        if saved.enabled { account.inspect() }
    }

}
