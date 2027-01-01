import AppKit
import VeluneBindings

extension RuntimeEditorController {
    func renderLaunch(_ content: SettingsFormView) {
        let addArgument = SettingsControls.button(L10n.text("添加参数")) { [weak self] in
            self?.draft.launchArguments.append(.init())
            self?.render()
        }
        content.section(L10n.text("启动参数"), trailing: addArgument)
        for (index, argument) in draft.launchArguments.enumerated() {
            let field = SettingsControls.field(L10n.text("参数"), value: argument.value, prompt: L10n.text("参数")) { [weak self] value in
                self?.draft.launchArguments[index].value = value
                self?.updateValidation()
            }
            let remove = SettingsControls.button(L10n.text("移除参数")) { [weak self] in
                self?.draft.launchArguments.remove(at: index)
                self?.render()
            }
            content.add(ToolUI.row(field, remove))
        }
        let argumentHelp = L10n.text("参数按顺序传给代理，空格与引号原样保留。")
        addArgument.toolTip = argumentHelp
        addArgument.setAccessibilityHelp(argumentHelp)
        let addVariable = SettingsControls.button(L10n.text("添加变量")) { [weak self] in
            self?.draft.environment.append(.init())
            self?.render()
        }
        content.section(L10n.text("环境变量"), trailing: addVariable)
        for (index, entry) in draft.environment.enumerated() {
            let name = SettingsControls.field(L10n.text("变量名"), value: entry.name, prompt: L10n.text("变量名")) { [weak self] value in
                self?.draft.environment[index].name = value
                self?.updateValidation()
            }
            let value = SettingsControls.field(L10n.text("变量值"), value: entry.value, prompt: L10n.text("变量值")) { [weak self] value in
                self?.draft.environment[index].value = value
                self?.updateValidation()
            }
            let remove = SettingsControls.button(L10n.text("移除变量")) { [weak self] in
                self?.draft.environment.remove(at: index)
                self?.render()
            }
            content.add(ToolUI.row(name, ToolUI.label("=", secondary: true), value, remove))
            name.widthAnchor.constraint(equalTo: value.widthAnchor).isActive = true
        }
        content.note(L10n.text("仅此代理使用，变量值以明文保存在执行设备上。"))
    }

    func renderAutomaticNaming(_ content: SettingsFormView) {
        let enabled = draft.settings["automaticNaming"] == "true"
        let title = L10n.text("自动命名")
        let toggle = SettingsSwitch(title, value: enabled) { [weak self] in
            self?.draft.settings["automaticNaming"] = $0 ? "true" : "false"
            self?.render()
        }
        toggle.setAccessibilityIdentifier("runtime-editor-automatic-naming")
        content.add(ToolUI.row(SettingsControls.label(title), NSView(), toggle))
        let help = L10n.text("优先使用原生标题，否则由所选模型读取首轮对话并命名。")
        toggle.toolTip = help
        toggle.setAccessibilityHelp(help)
        if enabled {
            content.note(help)
            let models = store.veluneModelNames
            let picker = SettingsControls.popup(L10n.text("命名模型"), options: [L10n.text("选择模型")] + models.map(\.1),
                selected: models.firstIndex(where: { $0.0 == draft.settings["automaticNamingModel"] }).map { $0 + 1 } ?? 0) { [weak self] in
                    self?.draft.settings["automaticNamingModel"] = $0 == 0 ? "" : models[$0 - 1].0
                    self?.updateValidation()
                }
            alignPicker(picker)
            content.row(L10n.text("命名模型"), picker)
        }
    }

    func renderNamingPrompt(_ content: SettingsFormView) {
        content.multiline(L10n.text("命名提示词"), draft.settings["automaticNamingPrompt"] ?? "",
                          id: "automaticNamingPrompt", height: 120) { [weak self] value in
            self?.draft.settings["automaticNamingPrompt"] = value
        }
        content.note(L10n.text("留空使用默认提示词。"))
    }

    func renderAgent(_ instance: RuntimeInstance, in content: SettingsFormView) {
        let command: String
        switch agentInfo {
        case nil:
            command = L10n.text("读取代理信息")
            content.note(L10n.text("将启动一次代理，读取版本、会话能力与登录方式。"))
        case .failed(let detail):
            command = L10n.text("重试读取")
            let error = SettingsControls.label(detail, secondary: true)
            error.isSelectable = true
            content.add(error)
        case .ready(let info):
            command = L10n.text("重新读取")
            content.row(L10n.text("名称"), SettingsControls.label(info.agentInfo.map { $0.title ?? $0.name } ?? L10n.text("未报告")))
            if let agent = info.agentInfo { content.row(L10n.text("版本"), SettingsControls.label(agent.version)) }
            let capabilities = [
                (L10n.text("加载历史"), info.capabilities.loadSession), (L10n.text("列出会话"), info.capabilities.listSessions),
                (L10n.text("恢复会话"), info.capabilities.resumeSession), (L10n.text("关闭会话"), info.capabilities.closeSession),
                (L10n.text("删除会话"), info.capabilities.deleteSession)
            ]
            let details = SettingsFormView()
            for (name, supported) in capabilities {
                details.row(name, SettingsControls.label(supported ? L10n.text("支持") : L10n.text("不支持"), secondary: true))
            }
            content.disclosure(L10n.text("会话能力"), content: details, expanded: true)
            if info.authMethods.isEmpty { content.row(L10n.text("登录方式"), SettingsControls.label(L10n.text("无"))) }
            else {
                for method in info.authMethods {
                    let label = SettingsControls.label(method.name)
                    label.toolTip = method.description
                    content.row(L10n.text("登录方式"), label)
                }
                content.note(L10n.text("请使用代理自己的登录流程。"))
            }
        }
        let read = SettingsControls.button(command) { [weak self] in
            guard let self, agentInfoFeedback.phase != .reading else { return }
            agentInfoFeedback.begin()
            store.agentInfo(runtimeID: instance.id) { [weak self] result in
                switch result {
                case .success(let info):
                    self?.agentInfo = .ready(info)
                    self?.agentInfoFeedback.finish(succeeded: true)
                case .failure(let error):
                    self?.agentInfo = .failed(AppProblem.failure(error, source: "读取代理信息").localizedDetail)
                    self?.agentInfoFeedback.finish(succeeded: false)
                }
                self?.render()
            }
        }
        disable(read, reason: !instance.enabled ? L10n.text("请先启用并保存代理。") : nil)
        read.observeFeedback(agentInfoFeedback)
        content.add(read)
    }
}
