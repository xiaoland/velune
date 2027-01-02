import UIKit

@MainActor
enum ExecutionMenu {
    static func summary(model: ConversationModel, controller: WorkspaceController?) -> String {
        let composer = model.composer
        let agent = controller?.browser(for: model)?.runtimeName(model.runtimeID)
        let name = composer.nextTurn?.chosenModelUnavailable == true ? composer.nextTurn?.unavailableModelLabel
            : composer.nextTurn?.modelName ?? composer.modelEntries.first { $0.selection == composer.shownModel }?.name
        let modelLabel = name.map(L10n.diagnostic).map { name in
            composer.effectiveEffort.map { L10n.text("{0}（{1}）", name, $0) } ?? name
        }
        let parts = [agent, modelLabel].compactMap { $0 }.filter { !$0.isEmpty }
        return parts.isEmpty ? L10n.text("执行设置") : parts.joined(separator: L10n.text("，"))
    }

    static func readOnlyReason(_ model: ConversationModel) -> String? {
        if model.snapshot?.followUp.externalController?.usesOwnerSettings == true { return L10n.text("沿用持有方的模型、推理强度和权限。") }
        if model.composer.continuedByParent { return L10n.text("子代理的执行配置由父会话继续") }
        if model.editing != nil { return L10n.text("此消息的执行配置只可查看") }
        if model.snapshot?.actions.inputAccess == .readOnly { return L10n.text("此会话的执行配置只可查看") }
        return model.composer.canEditExecution ? nil : L10n.text("暂时无法修改执行设置")
    }

    static func modelChoices(_ model: ConversationModel) -> (inherited: PaletteItem, unavailable: PaletteItem?, native: [PaletteItem], managed: [PaletteItem]) {
        let composer = model.composer
        let next = composer.nextTurn
        let entries = composer.modelEntries
        let editable = readOnlyReason(model) == nil && composer.projectAvailable
        let inheritsCurrent = next?.hasCurrent == true
        let defaultName = if inheritsCurrent {
            entries.first { $0.selection == next?.currentModel }?.name
                ?? (composer.selection == nil ? next?.modelName : nil)
        } else {
            entries.first(where: \.isDefault)?.name
        }
        let inherited = PaletteItem(
            id: "default:model", title: inheritsCurrent ? L10n.text("沿用当前") : L10n.text("代理默认"),
            detail: defaultName.map(L10n.diagnostic)
                ?? (inheritsCurrent ? L10n.text("使用当前会话的模型设置") : L10n.text("使用代理的默认模型设置")),
            checked: composer.selection == nil && next?.chosenModelUnavailable != true,
            enabled: editable && composer.selection != nil
        ) { composer.chooseModel(nil) }
        let selected = next?.choice.model ?? composer.selection
        let unavailable = next?.chosenModelUnavailable == true ? PaletteItem(
            id: "model:unavailable", title: next?.unavailableModelLabel ?? L10n.text("所选模型不可用"),
            detail: next?.unavailableModelMessage, checked: true, enabled: false
        ) {} : (selected != nil && runtimeModelEntry(selection: selected, models: entries) == nil
            ? PaletteItem(id: "model:retained", title: next?.modelName ?? L10n.text("所选模型"),
                          detail: L10n.text("已选模型，尚未确认"), checked: true, enabled: false) {} : nil)
        var native: [PaletteItem] = [], managed: [PaletteItem] = []
        for entry in entries {
            let itemID = "model:" + String(describing: entry.selection)
            let checked = selected == entry.selection
            let choose = { composer.chooseModel(entry.selection) }
            switch entry.selection {
            case .native(let provider, let id):
                let detail = [provider, entry.name == id ? nil : id].compactMap { $0 }.joined(separator: " / ")
                native.append(.init(id: itemID, title: entry.name, detail: detail.nonEmpty,
                                    aliases: [id, L10n.text("原生模型")], checked: checked,
                                    enabled: editable && !checked, action: choose))
            case .managed(let key):
                // The catalog names managed models with their provider and identifies named routes.
                let association = next?.sameAccountModelKeys.contains(key) == true ? L10n.text("与 Codex 同一账号") : nil
                let detail = [entry.providerModelId, association].compactMap { $0 }.joined(separator: L10n.text("，"))
                managed.append(.init(id: itemID, title: L10n.diagnostic(entry.name), detail: detail.nonEmpty,
                                     aliases: [key, L10n.text("托管模型")], checked: checked,
                                     enabled: editable && !checked, action: choose))
            }
        }
        return (inherited, unavailable, native, managed)
    }

    static func moreChoices(model: ConversationModel, workspace: WorkspaceController) -> [PaletteItem] {
        let composer = model.composer
        var items: [PaletteItem] = []
        if readOnlyReason(model) == nil {
            if composer.hasFixedExecution, composer.canResetExecution {
                items.append(.init(id: "reset", title: L10n.text("恢复默认执行设置"),
                                   detail: L10n.text("移除固定的代理、模型、推理强度和权限选择。")) {
                    composer.resetExecution()
                })
            }
            if !composer.catalog.loading, !model.runtimeID.isEmpty, model.peer != "preview",
               workspace.windowStore.directory.isConnected(model.peer) {
                items.append(.init(id: "reload", title: L10n.text("重新读取模型")) {
                    Task { await composer.loadModels(mode: .refresh) }
                })
            }
        }
        if let cwd = model.cwd?.nonEmpty {
            items.append(.init(id: "copy", title: L10n.text("拷贝工作目录")) {
                UIPasteboard.general.string = cwd
            })
        }
        return items
    }

    private static func defaultChoice(_ category: String, pinned: Bool, enabled: Bool, action: @escaping () -> Void) -> [PaletteItem] {
        guard pinned else { return [] }
        return [.init(id: "default:" + category, title: L10n.text("取消固定选择"), enabled: enabled, action: action)]
    }

    static func choices(_ mode: PaletteMode, model: ConversationModel, workspace: WorkspaceController) -> [PaletteItem] {
        let composer = model.composer
        let browser = workspace.browser(for: model)
        let editable = readOnlyReason(model) == nil
        switch mode {
        case .runtime:
            return (browser?.agentChoices(for: model) ?? []).map { agent in
                PaletteItem(id: "agent:" + agent.id, title: agent.displayName,
                            detail: agent.enabled ? agent.environmentDetail : agent.availabilityMessage,
                            aliases: [agent.id, L10n.text("选择代理")], checked: agent.id == model.runtimeID && composer.projectAvailable,
                            enabled: agent.enabled && editable && composer.canChooseAgent &&
                                (agent.id != model.runtimeID || composer.needsAgentSelection || !composer.projectAvailable || composer.targetWriteFailed)) {
                    browser?.choose(agent.id, for: model)
                }
            }
        case .model:
            let models = modelChoices(model)
            let inherited = models.inherited.enabled ? [models.inherited] : []
            return (models.unavailable.map { [$0] } ?? []) + inherited + models.native + models.managed
        case .effort:
            let defaults = defaultChoice("effort", pinned: composer.chosenEffort != nil, enabled: editable && composer.projectAvailable) {
                composer.chooseEffort(nil)
            }
            return defaults + composer.effortOptions.map { effort in
                PaletteItem(id: "effort:" + effort, title: effort, detail: L10n.text("推理强度"),
                            aliases: effortAliases(effort), checked: composer.chosenEffort == effort,
                            enabled: editable && composer.projectAvailable && composer.chosenEffort != effort) {
                    composer.chooseEffort(effort)
                }
            }
        case .permission:
            let plan = composer.executionPlan
            let selected = plan?.next.permissionMode?.id
            let pinned = plan.map { $0.executionSource != .defaults && $0.next.deliveryChoice?.permissionMode != nil } ?? false
            let defaults = defaultChoice("permission", pinned: pinned, enabled: editable && composer.projectAvailable) {
                composer.choosePermission(nil)
            }
            return defaults + (plan?.next.permissionModes ?? []).map { option in
                PaletteItem(id: "permission:" + option.id, title: L10n.text(option.label), detail: L10n.text(option.detail),
                            aliases: [option.id, L10n.text("权限模式")], checked: selected == option.id,
                            enabled: editable && composer.projectAvailable && (!pinned || selected != option.id)) {
                    composer.choosePermission(option.id)
                }
            }
        default:
            return []
        }
    }
}
