import AppKit
import VeluneBindings

extension PermissionMode {
    var allowsFullAccess: Bool { id == "full-access" || id == "bypassPermissions" || id == "bypass" }
}

@MainActor final class ExecutionOptionsMenu {
    private let window: ConversationWindowModel
    private let input: ComposerContext
    private let current: () -> ComposerContext?
    private let showQuota: () -> Void
    private let presentForm: (@escaping (@escaping () -> Void) -> NSViewController) -> Void

    init(window: ConversationWindowModel, input: ComposerContext, current: @escaping () -> ComposerContext?,
         showQuota: @escaping () -> Void, presentForm: @escaping (@escaping (@escaping () -> Void) -> NSViewController) -> Void) {
        self.window = window
        self.input = input
        self.current = current
        self.showQuota = showQuota
        self.presentForm = presentForm
    }

    func permissions() -> NSMenu {
        let menu = ExecutionMenuItem.menu()
        let enabled = input.executionChoicesEditable && input.nextTurn != nil
        let modes = input.permissionModeOptions
        if modes.isEmpty && input.nextTurn?.chosenPermissionUnavailable != true {
            if input.nextTurn == nil, let issue = input.inputIssue {
                menu.addItem(ExecutionMenuItem(issue, enabled: false))
            } else {
                menu.addItem(ExecutionMenuItem(L10n.text("代理默认权限"), detail: L10n.text("此代理未提供下一轮权限模式")))
            }
            return menu
        }
        let inherited = input.nextTurn?.currentPermissionMode
        let selected = modes.first { $0.id == input.nextTurn?.choice.permissionMode }
        let defaultLabel = inherited.map { L10n.text("沿用当前（{value}）", $0.localizedLabel) } ?? L10n.text("代理默认")
        let defaultDetail = inherited?.localizedDetail ?? L10n.text("按代理自己的默认规则审批和访问")
        if !enabled { menu.addItem(ExecutionMenuItem(L10n.text("当前只可查看"), enabled: false)) }
        menu.addItem(ExecutionMenuItem(defaultLabel, detail: defaultDetail,
                                       checked: selected == nil && input.nextTurn?.chosenPermissionUnavailable != true,
                                       enabled: enabled, symbol: inherited?.allowsFullAccess == true ? "exclamationmark.shield.fill" : nil) { [current] in
            current()?.selectPermissionMode(nil)
        })
        if !modes.isEmpty { menu.addItem(.separator()) }
        for mode in modes {
            menu.addItem(ExecutionMenuItem(mode.localizedLabel, detail: mode.localizedDetail,
                                           checked: mode.id == selected?.id,
                                           enabled: enabled, symbol: mode.allowsFullAccess ? "exclamationmark.shield.fill" : nil) { [current] in
                guard let value = current(), value.permissionModeOptions.contains(where: { $0.id == mode.id }) else { return }
                value.selectPermissionMode(mode.id)
            })
        }
        return menu
    }

    func more() -> NSMenu {
        let menu = ExecutionMenuItem.menu()
        let store = input.store
        let device = store.device
        if input.showsAccountQuota {
            menu.addItem(ExecutionMenuItem(L10n.text("账户与额度…")) { [current, showQuota] in
                if current()?.showsAccountQuota == true { showQuota() }
            })
            menu.addItem(.separator())
        }
        addSection(L10n.text("执行位置"), to: menu, choices: location())
        menu.addItem(.separator())
        let reloadPhase = input.store.manualModelReloadPhase
        let reloadTitle = reloadPhase == .done ? L10n.text("已刷新") : L10n.text("重新读取模型")
        menu.addItem(ExecutionMenuItem(reloadTitle, enabled: input.canSwitchModel && input.modelCatalog?.isLoading != true && reloadPhase != .reading) { [current] in
            current()?.reloadModelCatalog()
        })
        appendAutoCompaction(to: menu)
        if !input.sessionOptions.isEmpty {
            menu.addItem(.separator())
            menu.addItem(ExecutionMenuItem(L10n.text("立即应用到当前会话"),
                                           detail: store.canChangeSessionOptions ? L10n.text("ACP 会话选项") : L10n.text("会话就绪后可修改 ACP 选项")))
            for option in input.sessionOptions {
                appendSessionOption(option, to: menu)
            }
        }
        menu.addItem(.separator())
        let manage = ExecutionMenuItem.menu()
        manage.addItem(ExecutionMenuItem(L10n.text("代理设置…")) { AuxiliaryWindows.shared.showSettings(tab: .runtimes, peer: device.peerID) })
        if let runtime = input.nextTurnAgentID {
            manage.addItem(ExecutionMenuItem(L10n.text("在资源库中查看代理…")) { AuxiliaryWindows.shared.showResourceLibrary(runtime: runtime, on: device) })
        }
        manage.addItem(ExecutionMenuItem(L10n.text("AI 提供商设置…")) { AuxiliaryWindows.shared.showSettings(tab: .providers) })
        addSection(L10n.text("管理"), to: menu, choices: manage)
        return menu
    }

    func createProject() {
        guard let context = current(), context.canChangeProject else { return }
        window.createComposerProject(for: context)
    }

    func manageProjects() {
        guard let context = current() else { return }
        let project = window.composerProject(for: context)
        AuxiliaryWindows.shared.manageProjects(projectID: project?.project?.path, on: project?.owner)
    }

    func location() -> NSMenu {
        let menu = ExecutionMenuItem.menu()
        let location = ComposerExecutionLocation(input, window: window)
        guard input.canChangeProject else {
            menu.addItem(ExecutionMenuItem(location.title, detail: location.detail))
            return menu
        }
        let project = window.composerProject(for: input)
        if let selection = input.draftProject {
            let targets = project.map { window.composerProjectTargets(for: $0, input: input) } ?? []
            if targets.isEmpty {
                menu.addItem(ExecutionMenuItem(L10n.text("请在管理项目中检查可用的执行目录")))
                menu.addItem(ExecutionMenuItem(L10n.text("管理项目…")) { [self] in manageProjects() })
            }
            for target in targets {
                let selected = !location.unresolved && target.device.store === input.store.device
                    && target.agent.id == input.nextTurnAgentID && input.store.unsentConversation?.explicitWorkingDirectory != true
                menu.addItem(ExecutionMenuItem(target.title(among: targets), detail: target.folderName,
                                               checked: selected, enabled: !target.isOffline) { [window, current] in
                    guard !selected, let value = current() else { return }
                    window.chooseComposerLocation(target, projectID: selection.id, for: value)
                })
            }
        } else {
            for target in window.aggregated.devices {
                let selected = target.store === input.store.device
                menu.addItem(ExecutionMenuItem(target.name, detail: selected ? location.path : nil, checked: selected,
                                               enabled: !target.store.enabledRuntimeInstances.isEmpty) { [window, current] in
                    if let value = current() { window.chooseComposerDevice(target.store, for: value) }
                })
            }
        }
        guard input.canChangeWorkingDirectory, !input.usesCohubSpaces, project?.project?.nativeRuntimeId == nil else { return menu }
        menu.addItem(.separator())
        if let runtime = input.workspaceRuntime { appendProvision(for: runtime, to: menu) }
        menu.addItem(ExecutionMenuItem(L10n.text("新建临时工作目录"), checked: input.store.unsentConversation?.temporaryWorkingDirectory == true) { [current] in
            guard let store = current()?.store else { return }
            store.setUnsentProjectSelection(nil, cwd: nil, native: nil, temporary: true)
            store.noteExecutionEdit()
        })
        if window.canChooseLocalWorkingDirectory(input) {
            menu.addItem(ExecutionMenuItem(L10n.text("选择临时工作文件夹…")) { [window, current] in
                if let value = current() { window.chooseWorkingDirectory(value) }
            })
        }
        menu.addItem(ExecutionMenuItem(L10n.text("输入临时工作目录…")) { [window, current] in
            if let value = current() { window.enterWorkingDirectory(value) }
        })
        let paths = Set(input.workingDirectoryProjects.flatMap(\.directories)).sorted()
        if !paths.isEmpty {
            let choices = ExecutionMenuItem.menu()
            for path in paths {
                choices.addItem(ExecutionMenuItem(path) { [current] in current()?.selectWorkingDirectory(path) })
            }
            addSection(L10n.text("从已有目录中选取"), to: menu, choices: choices)
        }
        if input.store.unsentConversation?.explicitWorkingDirectory == true || input.store.unsentConversation?.temporaryWorkingDirectory == true {
            menu.addItem(ExecutionMenuItem(L10n.text("使用项目默认目录")) { [window, current] in
                guard let value = current() else { return }
                let project = window.composerProject(for: value)
                let target = value.store.device.enabledRuntimeInstances.first { $0.id == value.nextTurnAgentID }
                    .flatMap { project?.workspace(on: value.store.device, agent: $0) }
                value.store.setUnsentProjectSelection(value.draftProject, cwd: target?.cwd, native: target?.native)
                value.store.noteExecutionEdit()
            })
        }
        return menu
    }

    private func appendProvision(for runtime: AgentRuntimeSummary, to menu: NSMenu) {
        let modes = input.workspaceProvisionModes
        let enabled = !input.store.device.runtimeWorkspaces.mutatingRuntimeIDs.contains(runtime.id)
        let directoryModes = modes.filter { $0 == .createDirectory || $0 == .gitClone }
        if modes.contains(.hostMount) {
            let device = input.store.device
            let local = device.peerID == nil && device.transport?.isRemote == false
            let title = local ? L10n.text("映射本机目录到「{value}」…", runtime.localizedName) : L10n.text("映射执行设备上的目录到「{value}」…", runtime.localizedName)
            menu.addItem(ExecutionMenuItem(title, enabled: enabled) { [self] in
                provision(runtime, modes: [.hostMount], initial: .hostMount)
            })
        }
        if let first = directoryModes.first {
            let title = directoryModes.count == 2 ? L10n.text("创建目录或克隆仓库") : first.workspaceTitle
            menu.addItem(ExecutionMenuItem(L10n.text("在「{0}」中{1}…", runtime.localizedName, title), enabled: enabled) { [self] in
                provision(runtime, modes: directoryModes, initial: first)
            })
        }
        let workspaces = input.store.device.runtimeWorkspaces
        switch workspaces.feedback(for: runtime.id).phase {
        case .reading: menu.addItem(ExecutionMenuItem(L10n.text("正在读取工作区…"), enabled: false) {})
        case .done: menu.addItem(ExecutionMenuItem(L10n.text("已刷新"), enabled: false) {})
        case .idle:
            if case .failed = workspaces.catalogs[runtime.id] {
                menu.addItem(ExecutionMenuItem(L10n.text("重新读取运行环境的工作区")) { [current] in
                    current()?.loadRuntimeWorkspaces(force: true, manual: true)
                })
            }
        }
    }

    private func provision(_ runtime: AgentRuntimeSummary, modes: [WorkspaceProvisionMode], initial: WorkspaceProvisionMode) {
        guard let context = current(), context.workspaceRuntime?.id == runtime.id else { return }
        let presentation = WorkspaceProvisionPresentation(runtime: runtime, modes: modes, initialMode: initial)
        let target = ComposerWorkspaceProvisionTarget(presentation: presentation, input: context)
        if initial == .hostMount, context.store.device.peerID == nil, context.store.device.transport?.isRemote == false {
            window.chooseWorkspaceFolders(for: context) { [self] paths in
                window.mountComposerWorkspace(paths: paths, for: target) { [self] retry in
                    if let retry, current() != nil { showProvision(retry) }
                }
            }
        } else {
            showProvision(target)
        }
    }

    private func showProvision(_ target: ComposerWorkspaceProvisionTarget) {
        presentForm { [window] close in
            let controller = RuntimeWorkspaceController(store: target.tab.store.device, presentation: target.presentation) { workspace in
                window.selectProvisionedWorkspace(workspace, for: target)
            }
            controller.onDismiss = close
            return controller
        }
    }

    private func appendAutoCompaction(to menu: NSMenu) {
        let targets = input.nativeModelAutoCompactionTargets
        let store = input.store
        let device = store.device
        if let selected = targets.selected {
            menu.addItem(ExecutionMenuItem(L10n.text("自动压缩…"), enabled: !device.isPerforming(.autoCompaction) && !device.isShuttingDown) { [self] in
                openCompaction(selected)
            })
        }
        if !targets.retained.isEmpty {
            let retained = ExecutionMenuItem.menu()
            for target in targets.retained {
                retained.addItem(ExecutionMenuItem(target.title + "…", enabled: !device.isPerforming(.autoCompaction) && !device.isShuttingDown) { [self] in openCompaction(target) })
            }
            addSection(L10n.text("已保存的原生模型压缩设置"), to: menu, choices: retained)
        }
        guard let runtime = input.modelAutoCompactionRuntime, runtime.typeId.usesACPClient,
              let model = store.acpAutoCompactionModel(runtimeID: runtime.id, selectedModel: input.chosenModel ?? input.nextTurnModel),
              !store.acpAutoCompactionOptions.isEmpty || store.acpAutoCompactionSetting != nil else { return }
        let choices = ExecutionMenuItem.menu()
        let options = store.acpAutoCompactionOptions
        let setting = store.acpAutoCompactionSetting
        let enabled = store.canChangeSessionOptions
        let save: (AutoCompactionSetting?) -> Void = { [current] value in
            current()?.store.saveAcpAutoCompaction(value, runtimeID: runtime.id, model: model)
        }
        choices.addItem(ExecutionMenuItem(L10n.text("跟随代理设置"), checked: setting == nil, enabled: enabled && setting != nil) { save(nil) })
        let other = ExecutionMenuItem.menu()
        for option in options {
            let actions = ExecutionMenuItem.menu()
            for (title, value, detail) in optionValues(option) {
                let selection = AutoCompactionSetting.acp(optionId: option.id, value: value)
                actions.addItem(ExecutionMenuItem(title, detail: detail, checked: selection == setting, enabled: enabled) { save(selection) })
            }
            addSection(option.name, detail: option.description, to: isAcpAutoCompactionOption(option: option) ? choices : other, choices: actions)
        }
        if !other.items.isEmpty { addSection(L10n.text("从代理选项中选取"), detail: L10n.text("仅用于此代理的自动压缩选项"), to: choices, choices: other) }
        if case let .acp(optionID, value)? = setting,
           !options.contains(where: { $0.id == optionID && acpAutoCompactionAccepts(option: $0, value: value) }) {
            choices.addItem(ExecutionMenuItem(L10n.text("已保存的压缩设置当前不可用")))
        }
        addSection(L10n.text("自动压缩"), detail: L10n.text("对当前模型的后续轮次生效"), to: menu, choices: choices)
    }

    private func openCompaction(_ target: ModelAutoCompactionTarget) {
        guard let value = current(), value.store.device.hasModelAutoCompactionWriter, !value.store.device.isPerforming(.autoCompaction), !value.store.device.isShuttingDown else { return }
        presentForm { close in RuntimeAutoCompactionController(store: value.store.device, target: target, dismiss: close) }
    }

    private func appendSessionOption(_ option: AcpConfigOption, to menu: NSMenu) {
        let enabled = input.store.canChangeSessionOptions
        let set: (AcpConfigValue) -> Void = { [current] value in
            guard let context = current(), let updated = context.sessionOptions.first(where: { $0.id == option.id }) else { return }
            context.store.setSessionOption(updated, value: value)
        }
        switch option.value {
        case .boolean(let value):
            menu.addItem(ExecutionMenuItem(option.name, detail: option.description, checked: value, enabled: enabled) {
                set(.boolean(!value))
            })
        case .select:
            let choices = ExecutionMenuItem.menu()
            var group: String?
            for choice in option.choices {
                if choice.groupLabel != group {
                    group = choice.groupLabel
                    if let group { choices.addItem(ExecutionMenuItem(group)) }
                }
                let value = AcpConfigValue.select(choice.value)
                choices.addItem(ExecutionMenuItem(choice.name, detail: choice.description,
                                                  checked: value == option.value, enabled: enabled) { set(value) })
            }
            addSection(option.name, detail: option.description, to: menu, choices: choices)
        }
    }

    private func optionValues(_ option: AcpConfigOption) -> [(String, AcpConfigValue, String?)] {
        switch option.value {
        case .boolean: [(L10n.text("开启"), .boolean(true), nil), (L10n.text("关"), .boolean(false), nil)]
        case .select: option.choices.map { ($0.name, .select($0.value), $0.description) }
        }
    }

    private func addSection(_ title: String, detail: String? = nil, to menu: NSMenu, choices: NSMenu) {
        let item = ExecutionMenuItem(title, detail: detail)
        item.isEnabled = true
        item.submenu = choices
        menu.addItem(item)
    }
}
