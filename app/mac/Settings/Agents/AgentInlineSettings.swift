import AppKit
import VeluneBindings

extension AgentDetailController {
    enum InlineField: String {
        case enabled, model, effort, permission, naming, environment, home

        var id: String { "settings-agent-\(rawValue)" }
    }

    func addSessionSettings(_ row: Row) {
        let agent = row.instance
        let policy = (try? runtimeNewConversationChoice(runtime: agent)) ?? .lastChosen
        let current: TurnChoice
        if case .chosen(let choice) = policy { current = choice } else { current = TurnChoice() }
        let last = policy == .lastChosen
        let inherited = L10n.text("沿用上次")
        let defaultValue = HarnessEditorDraft.NewConversationMode.runtimeDefault.title
        let next = nextTurn(row, choice: current)

        form.section(L10n.text("新会话"))
        var choices: [(ModelSelection, String)] = next.models.map { ($0.selection, $0.name) }
        if let model = current.model, !choices.contains(where: { $0.0 == model }) {
            let title: String
            switch model {
            case .managed(let key):
                let base = store.veluneModelNames.first { $0.key == key }?.name ?? key
                title = switch next.modelUnavailableReason {
                case .providerDisabled, .routeDisabled: L10n.text("{value}（已停用）", base)
                case .noAvailableMembers: L10n.text("{value}（无可用成员）", base)
                case .missing, nil: L10n.text("{value}（当前不可用）", base)
                }
            case .native(_, let id): title = id
            }
            choices.insert((model, title), at: 0)
        }
        if next.modelUnavailable != nil, next.modelUnavailableReason != .missing {
            let message: String
            switch next.modelUnavailableReason {
            case .providerDisabled:
                message = L10n.text("新会话默认模型属于已停用的提供商。")
            case .routeDisabled:
                message = L10n.text("新会话默认模型路由已停用。")
            case .noAvailableMembers:
                message = L10n.text("新会话默认模型路由没有可用成员。")
            case .missing, nil:
                message = ""
            }
            if !message.isEmpty {
                let object = store.disabledManagedObject(for: next.modelUnavailable, reason: next.modelUnavailableReason)
                let action = object.map { target in
                    SettingsControls.button(target.enableTitle) { target.enable(on: self.store) }
                }
                form.warning(message, id: "settings-agent-default-model-disabled", action: action)
            }
        }
        let modelIndex = current.model.flatMap { model in choices.firstIndex { $0.0 == model } }.map { $0 + 2 } ?? (last ? 0 : 1)
        let reload = models?.models == nil ? L10n.text("读取模型…") : L10n.text("重新读取模型")
        let modelLabels = [inherited, defaultValue] + choices.map(\.1) + [reload]
        let model = inlinePicker(.model, L10n.text("模型"), options: modelLabels, selected: modelIndex, agent: agent) { [weak self] index in
            guard let self else { return }
            if index == modelLabels.count - 1 {
                loadModels(agent)
            } else if index == 0 {
                saveChoice(.lastChosen, field: .model, agent: agent)
            } else {
                var edited = current
                edited.model = index == 1 ? nil : choices[index - 2].0
                if edited.model != current.model, let effort = edited.effort,
                   !nextTurn(row, choice: edited).efforts.contains(effort) { edited.effort = nil }
                saveChoice(.chosen(choice: edited), field: .model, agent: agent)
            }
        }
        model.itemArray.last?.isEnabled = agent.enabled && !row.needsBinding && models?.isLoading != true && inlineModelFeedback.phase != .reading
        if models?.isLoading == true { form.note(L10n.text("正在读取模型…")) }
        let modelReadStatus = ToolUI.label()
        modelReadStatus.textColor = form.style.secondaryText
        let modelReadObservation = ToolObservation { [weak model, weak modelReadStatus, weak self] in
            guard let self else { return }
            modelReadStatus?.isHidden = inlineModelFeedback.phase != .done
            model?.itemArray.last?.isEnabled = agent.enabled && !row.needsBinding && models?.isLoading != true
                && inlineModelFeedback.phase != .reading
        }
        modelReadStatus.stringValue = L10n.text("已刷新")
        modelReadStatus.isHidden = inlineModelFeedback.phase != .done
        form.add(modelReadStatus)
        modelReadObservation.watch(inlineModelFeedback)
        inlineModelObservation = modelReadObservation
        if let failure = models?.failure { form.warning(L10n.text("无法读取代理的模型：{value}", failure)) }

        var levels = next.efforts
        if let effort = current.effort, !levels.contains(effort) { levels.append(effort) }
        let options = [inherited, defaultValue] + levels
        let effortIndex = current.effort.flatMap { levels.firstIndex(of: $0) }.map { $0 + 2 } ?? (last ? 0 : 1)
        inlinePicker(.effort, L10n.text("推理强度"), options: options, selected: effortIndex, agent: agent) { [weak self] index in
            var edited = current
            edited.effort = index < 2 ? nil : levels[index - 2]
            self?.saveChoice(index == 0 ? .lastChosen : .chosen(choice: edited), field: .effort, agent: agent)
        }
        if let modes = row.descriptor?.permissionModes, !modes.isEmpty {
            let permissions: [AgentPermissionDefault] = [.lastChosen, .agentDefault] + modes.map { .fixed(mode: $0.id) }
            let permission = (try? runtimeDefaultPermission(runtime: agent)) ?? .lastChosen
            let picker = inlinePicker(.permission, L10n.text("权限模式"), options: [inherited, defaultValue] + modes.map(\.localizedLabel),
                                      selected: permissions.firstIndex(of: permission) ?? 0, agent: agent) { [weak self] index in
                guard let self else { return }
                do {
                    let latest = store.agentSummaries.first { $0.id == agent.id }?.instance ?? agent
                    let updated = try runtimeWithDefaultPermission(runtime: latest, permission: permissions[index])
                    saveInline(updated, field: .permission)
                } catch {
                    finishInlineSave(.permission, agentID: agent.id, result: .failure(error))
                }
            }
            for (index, mode) in modes.enumerated() { picker.item(at: index + 2)?.toolTip = mode.localizedDetail }
        }
        if row.descriptor?.supportsAutomaticNaming == true { addNaming(agent) }
    }

    private func nextTurn(_ row: Row, choice: TurnChoice) -> NextTurn {
        resolveNextTurn(input: NextTurnInput(runtimeId: row.instance.id, runtimeType: row.descriptor,
            providers: store.gateway.providers, catalog: models?.models, conversationRuntimeId: nil,
            modelRecordKey: nil, kept: nil, runtimeChoices: nil, newConversation: .chosen(choice: choice), routes: store.gateway.routes))
    }

    private func loadModels(_ agent: RuntimeInstance) {
        guard inlineModelFeedback.phase != .reading else { return }
        inlineModelFeedback.begin()
        let ticket = UUID()
        modelRequest = ticket
        models = models?.models.map(RuntimeModelCatalog.refreshing) ?? .loading
        redrawInline()
        store.readModelCatalog(runtimeID: agent.id) { [weak self] catalog in
            guard let self, modelRequest == ticket, selected?.id == agent.id else { return }
            models = catalog
            inlineModelFeedback.finish(succeeded: catalog.failure == nil)
            redrawInline()
        }
    }

    private func addNaming(_ agent: RuntimeInstance) {
        var namedModels = store.veluneModelNames
        let model = agent.settings["automaticNamingModel"]
        let enabled = agent.settings["automaticNaming"] == "true"
        if enabled, let model, !namedModels.contains(where: { $0.key == model }) {
            namedModels.insert((model, L10n.text("需要处理")), at: 0)
        }
        let index = !enabled ? 0 : namedModels.firstIndex { $0.key == model }.map { $0 + 1 } ?? -1
        let help = L10n.text("优先使用原生标题，否则由所选模型读取首轮对话并命名。")
        inlinePicker(.naming, L10n.text("自动命名"), options: [L10n.text("关闭")] + namedModels.map(\.name),
                     selected: index, agent: agent, help: help) { [weak self] index in
            var edited = agent
            edited.settings["automaticNaming"] = index == 0 ? "false" : "true"
            if index > 0 { edited.settings["automaticNamingModel"] = namedModels[index - 1].key }
            self?.saveInline(edited, field: .naming)
        }
        addEditorLink(.prompt, agent: agent)
    }

    func addExecutionSettings(_ row: Row) {
        let agent = row.instance
        let reveal = row.agent.path.flatMap { key -> NSButton? in
            guard browser?.revealEnvironment != nil else { return nil }
            let action = SettingsControls.button(L10n.text("查看环境")) { [weak self] in
                self?.browser?.revealEnvironment?(key)
            }
            action.setAccessibilityIdentifier("agent-show-environment")
            action.setAccessibilityLabel(L10n.text("查看运行环境"))
            action.toolTip = row.agent.route
            return action
        }
        form.section(L10n.text("运行"), trailing: reveal)
        let environments = store.executionEnvironments
        let draft = executionDraft(row)
        if !environments.isEmpty {
            let index = environments.firstIndex { $0.id == draft.runtimeID }.map { $0 + 1 } ?? 0
            let node = browser?.directory.node(for: store.peerID)
            let labels = environments.map { $0.agentLocation(on: store, nodeName: node?.name) }
            let picker = inlinePicker(.environment, L10n.text("运行位置"),
                                      options: [L10n.text("选择运行环境")] + labels,
                                      selected: index, agent: agent) { [weak self] index in
                guard let self, index > 0 else { return }
                let updated = executionDraft(row)
                updated.runtimeID = environments[index - 1].id
                saveExecution(updated, field: .environment, agent: agent)
            }
            picker.item(at: 0)?.isEnabled = false
        } else {
            form.readOnlyValue(L10n.text("运行环境"), row.environment)
        }
        let program: String
        if case .available(let resolved)? = row.health, let binary = resolved.first(where: { $0.field == .binary }) {
            program = binary.path
        } else if let binary = agent.settings["binary"], binary == "search" {
            program = L10n.text("跟随搜索")
        } else {
            program = agent.settings["binary"] ?? row.type
        }
        addEditorLink(.program, value: program, agent: agent)
        if row.descriptor?.runtimeAuthentication == true && !row.needsBinding {
            let needsAuth: Bool
            if case .unavailable(.authenticationRequired, _, _, _, _)? = row.health { needsAuth = true }
            else { needsAuth = false }
            addEditorLink(.account, value: needsAuth ? L10n.text("需要处理") : "", agent: agent)
        }
        if !row.needsBinding {
            addHome(row, draft: draft)
            let directories = draft.primaryFields.filter(HarnessEditorDraft.isDirectory)
            if !directories.isEmpty {
                let paths = directories.compactMap { agent.settings[$0.key] }.filter { !$0.isEmpty }
                addEditorLink(.directories, value: paths.count == 1 ? paths[0] : "", agent: agent)
            }
        }
        if row.descriptor?.launchOptions == true {
            let value = editorDetails?.launch.map { launch in
                switch (launch.args.count, launch.environment.count) {
                case (0, 0): ""
                case (let args, 0): L10n.text("{value} 个参数", args)
                case (0, let variables): L10n.text("{value} 个变量", variables)
                case (let args, let variables): L10n.text("{0} 个参数，{1} 个变量", args, variables)
                }
            } ?? ""
            addEditorLink(.launch, value: value, agent: agent)
        }
        if row.descriptor?.fields.contains(where: { $0.key == "nativeViewBinary" || $0.key == "nativeViewArgs" }) == true {
            addEditorLink(.viewer, agent: agent)
        }
        if row.descriptor?.agentInfo == true && !row.needsBinding { addEditorLink(.agentInfo, agent: agent) }
    }

    private func executionDraft(_ row: Row) -> HarnessEditorDraft {
        let draft = HarnessEditorDraft(store: store, instance: row.instance,
                                       startingEnvironmentID: nil, startingType: nil, fixesEnvironment: false)
        draft.execution = .ready
        if case .bound(let id, let home) = row.binding {
            draft.runtimeID = id
            switch home {
            case .inherit: draft.home = .inherit
            case .managed: draft.home = .managed
            case .existing(let path):
                draft.home = .existing
                draft.homePath = path
            }
        }
        return draft
    }

    private func addHome(_ row: Row, draft: HarnessEditorDraft) {
        let agent = row.instance
        let edit = homeEdit.flatMap { $0.agentID == agent.id ? $0.text : nil }
        let title = L10n.text("主目录")
        let choice = edit == nil ? draft.home : .existing
        let picker = inlinePicker(.home, title, options: HarnessEditorDraft.HomeChoice.allCases.map(\.inspectorTitle),
                     selected: choice.rawValue, agent: agent, help: choice.title) { [weak self] index in
            guard let self, let home = HarnessEditorDraft.HomeChoice(rawValue: index) else { return }
            if home == .existing && draft.homePath.isEmpty {
                homeEdit = (agent.id, "")
                inlineErrors[agent.id]?[.home] = nil
                redrawInline()
                if let field = editControls.first(where: { $0.control.accessibilityIdentifier() == "settings-agent-home-path" })?.control {
                    field.window?.makeFirstResponder(field)
                }
            } else {
                homeEdit = nil
                draft.home = home
                saveExecution(draft, field: .home, agent: agent)
            }
        }
        picker.setAccessibilityLabel(L10n.text("主目录来源"))
        if choice == .existing {
            let fullPath = edit ?? draft.homePath
            let path = ToolField("", placeholder: L10n.text("绝对路径"))
            path.formatter = SettingsValueFormatter { TargetPathDisplay.path($0, keeping: 1) }
            path.objectValue = fullPath
            path.font = SettingsInspector.caption()
            path.cell?.usesSingleLineMode = true
            SettingsControls.inlineField(path)
            path.toolTip = fullPath
            path.setAccessibilityValue(fullPath)
            path.setAccessibilityIdentifier("settings-agent-home-path")
            path.changed = { [weak self, weak path] _ in
                if let text = path?.currentEditor()?.string { self?.homeEdit = (agent.id, text) }
            }
            path.committed = { [weak self, weak path] _ in
                guard let self, homeEdit?.agentID == agent.id, let value = path?.objectValue as? String else { return }
                homeEdit = nil
                // AppKit still owns the shared field editor during this callback.
                DispatchQueue.main.async { [weak self] in
                    guard let self else { return }
                    if draft.home == .existing && draft.homePath == value {
                        if selected?.id == agent.id { redrawInline() }
                        return
                    }
                    draft.home = .existing
                    draft.homePath = value
                    saveExecution(draft, field: .home, agent: agent)
                }
            }
            editControls.append((path, fullPath))
            form.row(L10n.text("路径"), path)
            path.setAccessibilityLabel(L10n.text("主目录路径"))
        } else if choice == .managed, let path = editorDetails?.managedHome {
            guard !draft.remote else {
                form.value(L10n.text("路径"), path, displayValue: TargetPathDisplay.path(path, keeping: 1))
                return
            }
            let reveal = SettingsControls.button(L10n.text("在 Finder 中显示")) {
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
            }
            ToolUI.availability(reveal, blocked: FileManager.default.fileExists(atPath: path) ? nil : L10n.text("第一次启动此代理后可查看目录。"))
            form.value(L10n.text("路径"), path, displayValue: TargetPathDisplay.path(path, keeping: 1), actions: [reveal])
        }
    }

    private func addEditorLink(_ page: RuntimeEditorController.Page, value: String = "", agent: RuntimeInstance) {
        let summary: String? = switch page {
        case .program: TargetPathDisplay.program(value)
        case .directories: TargetPathDisplay.path(value, keeping: 2)
        default: nil
        }
        let link = SettingsLink(page.inspectorTitle, value: value, displayValue: summary, symbol: "ellipsis") { [weak self] in
            self?.edit(agent, page: page)
        }
        link.setAccessibilityLabel(page.title)
        link.setAccessibilityIdentifier("settings-agent-editor-\(page)")
        editControls.append((link, value.isEmpty ? nil : value))
        form.add(link)
    }

    @discardableResult
    private func inlinePicker(_ field: InlineField, _ title: String, options: [String], selected: Int,
                              agent: RuntimeInstance, help: String? = nil, change: @escaping (Int) -> Void) -> NSPopUpButton {
        let picker = SettingsControls.popup(title, options: options, selected: selected, change: change)
        picker.menu?.autoenablesItems = false
        picker.setAccessibilityIdentifier(field.id)
        SettingsControls.pickerWidth(picker)
        form.row(title, picker)
        let hint = help ?? picker.titleOfSelectedItem
        picker.toolTip = hint
        picker.setAccessibilityHelp(hint)
        editControls.append((picker, hint))
        addInlineError(field, agent: agent)
        return picker
    }

    func addInlineError(_ field: InlineField, agent: RuntimeInstance) {
        if let error = inlineErrors[agent.id]?[field] {
            form.warning(error, id: field.id + "-error")
        }
    }

    private func saveExecution(_ draft: HarnessEditorDraft, field: InlineField, agent: RuntimeInstance) {
        guard let binding = draft.binding else {
            inlineErrors[agent.id, default: [:]][field] = draft.problem ?? L10n.text("请选择运行环境。")
            if selected?.id == agent.id { redrawInline() }
            return
        }
        saveInline(agent, field: field, binding: binding)
    }

    private func saveChoice(_ choice: NewConversationChoice, field: InlineField, agent: RuntimeInstance) {
        saveInline(agent, field: field, choice: choice)
    }

    private func saveInline(_ agent: RuntimeInstance, field: InlineField, binding: HarnessRuntimeBinding? = nil,
                            choice: NewConversationChoice? = nil) {
        guard editUnavailable(agent) == nil else {
            finishInlineSave(field, agentID: agent.id, result: .failure(
                TransportError.rejected(L10n.text("正在更新代理配置。"))))
            return
        }
        let latest = field == .home || choice != nil ? store.agentSummaries.first(where: { $0.id == agent.id })?.instance ?? agent : agent
        store.saveAgent(latest, binding: binding, newConversation: choice) { [weak self] result in
            self?.finishInlineSave(field, agentID: agent.id, result: result)
        }
        updateActions()
    }

    func finishInlineSave(_ field: InlineField, agentID: String, result: Result<AgentSaveReceipt, Error>) {
        switch result {
        case .success:
            inlineErrors[agentID]?[field] = nil
        case .failure(let error):
            inlineErrors[agentID, default: [:]][field] = AppProblem.failure(error, source: L10n.text("保存代理")).localizedDetail
        }
        browser?.refresh()
        if selected?.id == agentID { redrawInline() }
    }

    private func redrawInline() {
        showDetail(selectedRow)
        updateActions()
    }
}
