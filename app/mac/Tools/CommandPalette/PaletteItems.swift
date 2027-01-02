import AppKit
import VeluneBindings

enum PaletteMode: Hashable {
    case commands, conversations, runtime, model, effort, permission, workingDirectory

    var prompt: String {
        switch self {
        case .commands: L10n.text("输入命令")
        case .conversations: L10n.text("查找会话，或粘贴会话链接、ID")
        case .runtime: L10n.text("下一轮的代理")
        case .model: L10n.text("下一轮的模型")
        case .effort: L10n.text("下一轮的推理强度")
        case .permission: L10n.text("下一轮的权限模式")
        case .workingDirectory: L10n.text("新会话的工作目录")
        }
    }
}

struct PaletteItem: Identifiable {
    let id: String
    let title: String
    var aliases: [String] = []
    /// Matched only as one unbroken run: scattered letters and lone digits hit almost any path.
    var path: String? = nil
    var detail: String? = nil
    var shortcut: String? = nil
    var checked = false
    var enabled = true
    var help = ""
    var preview: ((NSView) -> Void)? = nil
    let run: (_ newTab: Bool) -> Void
}

extension ConversationWindowModel {
    private var paletteStore: ConversationStore { commandTab.store }

    private static let unchosenAliases = ["current", "default", "keep", "none"]

    func paletteItems(_ mode: PaletteMode) -> [PaletteItem] {
        let shortcuts = KeyboardShortcutSettings.shared
        switch mode {
        case .commands:
            let commands = ShortcutCommand.allCases.filter { !$0.isGlobal && $0 != .commandPalette }.map { command in
                PaletteItem(id: command.rawValue, title: command == .stop ? paletteStore.stopTitle : command.title.replacingOccurrences(of: "…", with: ""),
                            aliases: command.searchTerms + (command == .stop && paletteStore.canForceEnd ? ["Force End"] : []),
                            detail: L10n.text(command.menu.rawValue), shortcut: shortcuts.shortcut(command)?.title, enabled: canPerform(command),
                            help: command == .stop ? paletteStore.stopHelp : (command == .showOutline ? outlineDisabledReason ?? "" : "")) { [weak self] _ in
                    guard let self else { return }
                    let opensList: Set<ShortcutCommand> = [.openConversation, .chooseRuntime, .chooseModel, .chooseEffort, .choosePermission, .chooseWorkingDirectory]
                    if opensList.contains(command) { perform(command) } else { closePalette(); perform(command) }
                }
            }
            let pages = SettingsTab.allCases.filter { $0 != .devices || DeviceHub.shared != nil }.map { tab in
                let name = tab == .telemetry ? L10n.text("通用 → 诊断") : tab.title
                let aliases = ["Settings: " + tab.english, "preferences"] + (tab == .telemetry ? ["遥测", "Telemetry", "OTLP"] : [])
                return PaletteItem(id: "settings:\(tab.rawValue)", title: L10n.text("设置：{value}", name), aliases: aliases, detail: L10n.text("设置")) { [weak self] _ in
                    self?.closePalette()
                    AuxiliaryWindows.shared.showSettings(tab: tab, peer: self?.paletteStore.device.peerID)
                }
            }
            let windows: [(AuxiliaryWindows.Kind, [String])] = [
                (.analytics, ["Analytics", "usage", "tokens", "用量"]),
                (.archivedConversations, ["Archived Conversations", "archive", "unarchive", "取消归档"]),
                (.resourceLibrary, ["Resource Library", "skills", "mcp", "instructions", "技能"]),
            ]
            let windowItems = windows.map { kind, aliases in
                PaletteItem(id: "window:\(kind.rawValue)", title: kind.title, aliases: aliases, detail: L10n.text("窗口")) { [weak self] _ in
                    self?.closePalette()
                    AuxiliaryWindows.shared.show(kind)
                }
            }
            let queued = paletteStore.followUp.queue.last.map { _ in
                [PaletteItem(id: "queue:last", title: L10n.text("编辑最后一条排队消息"), aliases: ["Edit Last Queued Message", "queue"], detail: L10n.text("输入区"), shortcut: "⌥↑") { [weak self] _ in
                    _ = self?.returnToComposer().takeLastQueued()
                }]
            } ?? []
            return commands + queued + pages + windowItems
        case .conversations:
            return conversationPaletteItems(list.conversations)
        case .runtime:
            return paletteStore.device.enabledRuntimeInstances.filter { !paletteStore.isSideChat || paletteStore.device.supportsSideChat(agentID: $0.id) }.map { runtime in
                PaletteItem(id: runtime.id, title: runtime.name, aliases: [runtime.typeId.description], checked: runtime.id == composerContext().nextTurnAgentID) { [weak self] _ in
                    guard let self else { return }
                    chooseComposerAgent(runtime, for: returnToComposer())
                }
            }
        case .model:
            let context = composerContext()
            let shown = context.nextTurnModel
            func item(id: String, title: String, selection: ModelSelection?, aliases: [String], detail: String? = nil) -> PaletteItem {
                PaletteItem(id: id, title: title, aliases: aliases, detail: detail, checked: shown == selection) { [weak self] _ in
                    self?.returnToComposer().selectModel(selection)
                }
            }
            let unknown = shown == nil ? [item(id: "default", title: L10n.text("代理默认"), selection: nil, aliases: Self.unchosenAliases)] : []
            return unknown + context.modelChoices.enumerated().map { index, model in
                let id = "\(index):\(model.name)"
                switch model.selection {
                case .native(_, let modelID):
                    return item(id: id, title: model.name, selection: model.selection, aliases: [modelID])
                case .managed:
                    return item(id: id, title: model.name, selection: model.selection, aliases: model.providerModelId.map { [$0] } ?? [], detail: L10n.text("Velune 提供商"))
                }
            }
        case .effort:
            let input = composerContext()
            let defaults = input.nextTurn?.choice.effort != nil
                ? [PaletteItem(id: "default", title: L10n.text("沿用会话 / 代理默认")) { [weak self] _ in
                    self?.returnToComposer().selectEffort(nil)
                }] : []
            return defaults + input.reasoningEffortOptions.map { level in
                PaletteItem(id: level, title: level, checked: input.nextTurnEffort == level) { [weak self] _ in
                    self?.returnToComposer().selectEffort(level)
                }
            }
        case .workingDirectory:
            let input = composerContext()
            guard input.canChangeWorkingDirectory else { return [] }
            let path = input.store.loadedConversationWorkingDirectory
            var items = [PaletteItem(id: "default", title: input.defaultWorkspaceTitle, aliases: Self.unchosenAliases + ["no workspace", "无项目"], checked: path == nil && input.selectedWorkingProject == nil) { [weak self] _ in
                self?.returnToComposer().selectWorkingDirectory(nil)
            }]
            if input.usesCohubSpaces {
                return items + input.workingDirectoryProjects.map { project in
                    PaletteItem(id: project.project, title: project.name, checked: input.selectedWorkingProject?.key == project.project) { [weak self] _ in
                        self?.returnToComposer().selectWorkingProject(project)
                    }
                }
            }
            if canChooseLocalWorkingDirectory(input) {
                items.append(PaletteItem(id: "browse", title: L10n.text("选择目录…"), aliases: ["browse", "choose folder", "浏览目录"]) { [weak self] _ in
                    guard let self else { return }
                    let input = composerContext()
                    closePalette()
                    DispatchQueue.main.async { self.chooseWorkingDirectory(input) }
                })
            }
            items.append(PaletteItem(id: "input", title: L10n.text("输入路径…"), aliases: ["enter path", "manual", "手动输入"]) { [weak self] _ in
                guard let self else { return }
                let input = composerContext()
                closePalette()
                DispatchQueue.main.async { self.enterWorkingDirectory(input) }
            })
            return items + input.workingDirectoryProjects.flatMap { project in
                project.directories.map { directory in
                    PaletteItem(id: "directory:" + directory, title: directory, aliases: [project.name], detail: project.name, checked: path == directory) { [weak self] _ in
                        self?.returnToComposer().selectWorkingDirectory(directory)
                    }
                }
            }
        case .permission:
            let chosen = composerContext().effectivePermissionMode?.id
            let unknown = chosen == nil ? [PaletteItem(id: "", title: L10n.text("代理默认"), aliases: Self.unchosenAliases, checked: true) { [weak self] _ in self?.returnToComposer() }] : []
            return unknown
                + composerContext().permissionModeOptions.map { option in
                    PaletteItem(id: option.id, title: option.localizedLabel, aliases: [option.id, option.label], detail: option.localizedDetail, checked: chosen == option.id) { [weak self] _ in
                        self?.returnToComposer().selectPermissionMode(option.id)
                    }
                }
        }
    }

    func conversationPaletteItems(_ conversations: [Conversation]) -> [PaletteItem] {
        conversationPaletteItems(conversations.filter { $0.parentConversationID == nil && !$0.archived }, on: list.device)
    }

    /// What a link names among the conversations already loaded, or the link itself when it needs no lookup.
    func linkedPaletteItems(_ link: PaletteConversationLink) -> [PaletteItem] {
        for device in linkDevices {
            let known = (device === list.device ? list.conversations : []) + device.conversations
            if let match = known.first(where: link.names) { return conversationPaletteItems([match], on: device) }
        }
        guard link.opensDirectly else { return [] }
        return [PaletteItem(id: link.id, title: L10n.text("打开会话"), detail: link.id) { [weak self] _ in
            guard let self else { return }
            closePalette()
            openInNewTab(resolveLink(link.id))
            composer(for: commandTab).focusWhenShown()
        }]
    }

    /// Asks each connected device in turn, starting with the one the list shows.
    func findLinkedConversation(_ link: PaletteConversationLink) async -> [PaletteItem] {
        for device in linkDevices {
            guard let transport = device.transport else { continue }
            var matches: [Conversation] = []
            for _ in 0..<2 {
                guard !Task.isCancelled, case .success(let result) = await transport.searchConversationsAsync(link.id) else { break }
                matches = result.conversations.map(BindingMapping.listed).filter(link.names)
                if !matches.isEmpty || !result.coverage.hasPendingHistory { break }
            }
            if matches.isEmpty {
                for uri in link.agentURIs where !Task.isCancelled {
                    let result = await withCheckedContinuation { done in device.resolveAgentURI(uri) { done.resume(returning: $0) } }
                    if case .success(let value) = result { matches += value.conversations.map(BindingMapping.listed) }
                }
            }
            if !matches.isEmpty { return conversationPaletteItems(matches, on: device) }
        }
        return []
    }

    private var linkDevices: [DeviceStore] {
        [list.device] + aggregated.devices.map(\.store).filter { $0 !== list.device }
    }

    private func conversationPaletteItems(_ conversations: [Conversation], on sourceDevice: DeviceStore) -> [PaletteItem] {
        let runtimes = Dictionary(sourceDevice.runtimeInstances.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
        return conversations.map { conversation in
            let place = conversation.project.map { sourceDevice.directory.projectNames[$0] }
                ?? conversation.cwd.map { URL(fileURLWithPath: $0).lastPathComponent }
            let indicator = conversationListIndicator(activity: sourceDevice.activityFacts[conversation.id], status: conversation.status)
            let read: String? = if indicator.unread { conversation.failed ? L10n.text("失败") : L10n.text("未读") }
                else if indicator.activity == .none && conversation.failed { L10n.text("失败") }
                else { nil }
            let detail = [place, runtimes[conversation.runtimeID], indicator.activity.label, read].compactMap { $0 }.joined(separator: L10n.text("，"))
            let aliases = [place].compactMap { $0 }
            return PaletteItem(id: conversation.id, title: conversation.title.isEmpty ? L10n.text("未命名会话") : conversation.title, aliases: aliases, path: conversation.cwd, detail: detail,
                               checked: paletteStore.device === sourceDevice && conversation.id == paletteStore.loadedConversationID,
                               preview: { [weak self] origin in
                                   self?.previewConversation(sourceDevice.address(of: conversation.id), resolved: conversation, from: origin)
                               }) { [weak self] _ in
                guard let self else { return }
                closePalette()
                openInNewTab(sourceDevice.address(of: conversation.id), resolved: conversation)
                composer(for: commandTab).focusWhenShown()
            }
        }
    }
}
