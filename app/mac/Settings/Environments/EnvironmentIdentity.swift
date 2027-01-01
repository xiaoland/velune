import AppKit
import VeluneBindings

extension EnvironmentSettingsController {
    func addRelatedAgents(_ catalog: CatalogSettingsController, runtime: AgentRuntimeSummary, to form: SettingsFormView) {
        guard let group = catalog.group, let key = catalog.key, key.runtime == runtime.id,
              let path = group.paths.first(where: { $0.key == key }) else { return }
        if group.paths.count > 1 {
            let picker = SettingsControls.popup(L10n.text("当前路径"), options: group.paths.map(group.routeLabel),
                selected: group.paths.firstIndex(of: path) ?? 0) { [weak catalog] index in
                guard group.paths.indices.contains(index) else { return }
                catalog?.choose(group.paths[index].key)
            }
            picker.setAccessibilityIdentifier("environment-path")
            form.row(L10n.text("当前路径"), picker)
            picker.toolTip = group.pathTitle(path)
            for (index, item) in group.paths.enumerated() { picker.item(at: index)?.toolTip = group.pathTitle(item) }
        }
        let add = runtime.kind == .cohubRuntime ? nil : environmentButton(L10n.text("添加…"), id: "environment-add-agent") { [weak catalog] in
            catalog?.addAgent?(path)
        }
        add?.setAccessibilityLabel(L10n.text("添加代理…"))
        add?.toolTip = L10n.text("添加代理…")
        let heading = form.section(L10n.text("关联代理"), trailing: add)
        let agents = catalog.directory.agents(in: group)
        if agents.isEmpty {
            if add == nil { form.note(L10n.text("暂无代理")) }
            else { heading.setAccessibilityValue(L10n.text("暂无代理")) }
        }
        for agent in agents {
            let route = group.paths.first { $0.key == agent.path }
            let value = group.paths.count == 1 ? "" : route.map(group.routeLabel) ?? agent.route
            let link = SettingsLink(agent.instance.name, value: agent.route, displayValue: value) { [weak catalog] in
                catalog?.showAgent?(agent.key)
            }
            link.setAccessibilityIdentifier("environment-agent-" + agent.key.rowID)
            form.add(link)
        }
    }

    func addEnvironmentPaths(_ catalog: CatalogSettingsController, runtime: AgentRuntimeSummary, to form: SettingsFormView) {
        guard let group = catalog.group, let key = catalog.key, key.runtime == runtime.id,
              let path = group.paths.first(where: { $0.key == key }) else { return }
        let refresh = environmentButton(L10n.text("重新识别"), id: "environment-identify") { [weak catalog] in
            catalog?.directory.refresh()
        }
        if let id = path.identity {
            let correct = environmentButton(L10n.text("纠正识别…"), id: "environment-correct",
                enabled: !pendingIDs.contains(runtime.id) && path.issue == nil) { [weak self] in
                self?.correct(path, expected: id)
            }
            form.value(L10n.text("环境 ID"), String(id.prefix(8)), actions: [refresh, correct])
            correct.toolTip = id
        } else {
            let state = path.issue == nil ? L10n.text("正在识别…") : L10n.text("未识别")
            form.value(L10n.text("环境 ID"), state, actions: [refresh])
        }
        if let issue = path.issue { form.warning(issue) }
    }

    private func correct(_ path: EnvironmentPath, expected: String) {
        guard let window = view.window, let directory = catalog?.directory, let runtimeID = path.key.runtime else { return }
        let source = directory.group(for: path.key)?.pathTitle(path) ?? path.title
        let alternatives = directory.groups.filter { group in
            guard let id = group.primary.identity else { return false }
            return id != expected && group.paths.contains { $0.issue == nil }
        }
        let alert = ToolUI.confirmationAlert(title: L10n.text("纠正环境识别"),
            detail: L10n.text("将通过「{value}」改写目标中的环境 ID。克隆环境请选择新 ID。同一目标的其他路径会一起更新，代理配置和现有会话保持原位。", source),
            action: L10n.text("更新环境 ID"))
        let options = [L10n.text("分配新 ID（克隆环境）")] + alternatives.map { group in
            L10n.text("关联到「{0}」（{1}）", directory.title(group), group.primary.identity?.prefix(8) ?? "")
        }
        let picker = ToolPicker(options, selected: 0) { _ in }
        picker.setAccessibilityLabel(L10n.text("环境 ID"))
        picker.frame = NSRect(x: 0, y: 0, width: 304, height: 28)
        alert.accessoryView = picker
        alert.beginSheetModal(for: window) { [weak self] response in
            guard let self, response == .alertSecondButtonReturn, let catalog,
                  catalog.key == path.key, picker.indexOfSelectedItem >= 0 else { return }
            let choice = picker.indexOfSelectedItem
            let replacement = choice == 0 ? nil : alternatives[choice - 1].primary.identity
            pendingIDs.insert(runtimeID)
            errors[runtimeID] = nil
            renderDetail()
            let change = EnvironmentIdentityChange(expected: expected, replacement: replacement)
            store.identify(runtimeID, change: change) { [weak self] result in
                directory.refresh()
                guard let self else { return }
                pendingIDs.remove(runtimeID)
                if case .failure(let error) = result { errors[runtimeID] = error.localizedDescription }
                updateSelection()
                renderDetail()
            }
        }
    }
}
