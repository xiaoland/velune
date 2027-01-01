import AppKit
import VeluneBindings

extension RuntimeEditorController {
    func renderExecution() {
        let content = form
        switch draft.execution {
        case .loading:
            content.add(waiting(L10n.text("正在读取运行环境…")))
        case .failed(let detail):
            let error = SettingsControls.label(detail, secondary: true)
            error.isSelectable = true
            content.add(error)
            content.add(SettingsControls.button(L10n.text("重试")) { [weak self] in self?.loadExecution() })
        case .ready:
            if draft.legacy {
                content.row(L10n.text("运行位置"), SettingsControls.popup(L10n.text("运行位置"), options: [L10n.text("本机"), "SSH"],
                    selected: draft.location.rawValue) { [weak self] index in
                        guard let self, let location = HarnessEditorDraft.LocationChoice(rawValue: index) else { return }
                        draft.location = location
                        render()
                    })
            } else if !draft.fixesEnvironment {
                let environments = store.executionEnvironments
                let picker = SettingsControls.popup(L10n.text("运行环境"), options: [L10n.text("选择运行环境")] + environments.map { $0.agentLocation(on: store) },
                    selected: environments.firstIndex(where: { $0.id == draft.runtimeID }).map { $0 + 1 } ?? 0) { [weak self] index in
                        guard let self else { return }
                        draft.runtimeID = index == 0 ? nil : environments[index - 1].id
                        render()
                    }
                picker.setAccessibilityIdentifier("runtime-editor-environment")
                alignPicker(picker)
                content.row(L10n.text("运行环境"), picker)
                if draft.savedBinding == .legacyUnresolved {
                    content.note(L10n.text("请选择运行环境与 HOME，再保存以修复旧版配置。"))
                }
            }

            if draft.legacySSH {
                renderControl(draft.sshBinaryField, value: draft.sshBinary, remote: store.peerID != nil, in: content) { [weak self] in
                    self?.draft.sshBinary = $0
                    self?.updateValidation()
                }
                renderControl(draft.sshDestinationField, value: draft.sshDestination, remote: true, in: content) { [weak self] in
                    self?.draft.sshDestination = $0
                    self?.updateValidation()
                }
                renderControl(draft.sshPortField, value: draft.sshPort, remote: true, in: content) { [weak self] in
                    self?.draft.sshPort = $0
                    self?.updateValidation()
                }
                renderControl(draft.remoteResourcesField, value: draft.remoteResources, remote: true, in: content) { [weak self] in
                    self?.draft.remoteResources = $0
                    self?.updateValidation()
                }
                content.note(L10n.text("执行设备需有 POSIX 环境、Python 3 和代理。请填写该设备上的路径。"))
            }
        }
    }

    func renderHome(in content: SettingsFormView) {
        let picker = SettingsControls.popup("HOME", options: HarnessEditorDraft.HomeChoice.allCases.map(\.title),
            selected: draft.home.rawValue) { [weak self] index in
                guard let self, let choice = HarnessEditorDraft.HomeChoice(rawValue: index) else { return }
                draft.home = choice
                render()
            }
        alignPicker(picker)
        content.row("HOME", picker)
        switch draft.home {
        case .inherit:
            picker.toolTip = draft.remote ? L10n.text("以执行机器上用户的 HOME 启动，与在终端中直接运行相同。") : L10n.text("以你的 HOME 启动，与在终端中直接运行相同。")
            picker.setAccessibilityHelp(picker.toolTip)
        case .existing:
            renderControl(draft.homeField, value: draft.homePath, remote: draft.remote, in: content) { [weak self] in
                self?.draft.homePath = $0
                self?.updateValidation()
            }
            picker.toolTip = L10n.text("以此目录作为 HOME 启动。代理的配置目录可单独设置。")
            picker.setAccessibilityHelp(picker.toolTip)
        case .managed:
            if draft.legacySSH {
                renderControl(draft.remoteRootField, value: draft.remoteRoot, remote: true, in: content) { [weak self] in
                    self?.draft.remoteRoot = $0
                    self?.updateValidation()
                }
            }
            content.note(L10n.text("独立 HOME 不复制登录、配置或会话。代理仍有原用户权限，不提供沙箱隔离。"))
            if let managedHome = draft.managedHome, !draft.remote {
                let location = SettingsControls.label(managedHome, secondary: true)
                location.isSelectable = true
                location.maximumNumberOfLines = 1
                location.lineBreakMode = .byTruncatingMiddle
                location.toolTip = managedHome
                let reveal = SettingsControls.button(L10n.text("在 Finder 中显示")) {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: managedHome)])
                }
                disable(reveal, reason: FileManager.default.fileExists(atPath: managedHome) ? nil : L10n.text("第一次启动此代理后可查看目录。"))
                content.row(L10n.text("位置"), ToolUI.row(location, reveal))
            }
        }
    }

    func loadExecution() {
        draft.execution = .loading
        render()
        if draft.legacy {
            // Preview has no transport. Its sample instances use the in-memory defaults.
            draft.savedExecution = draft.legacyExecution
            finishLoadingExecution(directory: nil, launch: nil)
            return
        }
        guard let instance else {
            draft.runtimeID = startingEnvironmentID ?? store.executionEnvironments.first { $0.builtIn && $0.kind == .local }?.id
            finishLoadingExecution(directory: nil, launch: nil)
            return
        }
        store.loadAgentEditorDetails(for: AgentID(instance.id)) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let details):
                draft.savedBinding = details.binding
                if case .bound(let runtimeID, let home) = details.binding {
                    draft.runtimeID = runtimeID
                    setHome(home)
                }
                finishLoadingExecution(directory: details.managedHome, launch: details.launch)
            case .failure(let error):
                draft.execution = .failed(AppProblem.failure(error, source: L10n.text("读取代理执行配置")).localizedDetail)
                render()
            }
        }
    }

    private func setHome(_ policy: HarnessHomePolicy) {
        switch policy {
        case .inherit:
            draft.home = .inherit
        case .existing(let path):
            draft.home = .existing
            draft.homePath = path
        case .managed:
            draft.home = .managed
        }
    }

    private func finishLoadingExecution(directory: String?, launch: AcpLaunch?) {
        draft.managedHome = directory
        if let launch {
            draft.launchArguments = launch.args.map { HarnessEditorDraft.LaunchArgument(value: $0) }
            draft.environment = launch.environment.sorted { $0.key < $1.key }.map {
                HarnessEditorDraft.EnvironmentEntry(name: $0.key, value: $0.value)
            }
        }
        draft.execution = .ready
        render()
        inspectCurrentPage()
    }

    func updateDiscoveryControls() {
        let reason = !draft.executionReady ? L10n.text("请先读取运行环境。") : executableDiscoveryRunning ? L10n.text("探测中…") : nil
        for button in discoveryButtons { disable(button, reason: reason) }
    }

    func redetectExecutable(_ field: SettingField) {
        guard draft.executionReady, !executableDiscoveryRunning,
              let runtime = store.runtimeInstances.first(where: { $0.id == instance?.id }),
              runtime.typeId == draft.typeID else { return }
        discoveringKey = field.key
        executableCandidates = nil
        render()
        let kind: ExecutableField = field.key == "binary" ? .binary : .nodeBinary
        store.redetectExecutable(runtime, field: kind) { [weak self] result in
            guard let self else { return }
            discoveringKey = nil
            if runtime.typeId == draft.typeID {
                switch result {
                case .success(let items): executableCandidates = (field.key, items)
                case .failure(let error): store.recordProblem(error, source: L10n.text("重新检测"))
                }
            }
            if page == .program || page == .setup { render() }
        }
    }
}
