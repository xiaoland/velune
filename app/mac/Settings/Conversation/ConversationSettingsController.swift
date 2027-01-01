import AppKit
import Combine
import VeluneBindings

@MainActor final class ConversationSettingsController: SettingsFormController {
    private let store: DeviceStore
    private let shortcuts = KeyboardShortcutSettings.shared
    private weak var pins: DisclosureSectionView?
    private var subscriptions: Set<AnyCancellable> = []

    init(store: DeviceStore) {
        self.store = store
        super.init(grouped: true)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        super.loadView()
        inputSettings()
        openingSettings()
        presentationSettings()
        statusSettings()
        listSettings()
        var scale = AppearancePreferences.shared.values.uiScale
        AppearancePreferences.shared.$values.map(\.uiScale).removeDuplicates().dropFirst()
            .sink { [weak self] updated in
                let ratio = updated / scale
                scale = updated
                guard let self else { return }
                @MainActor func resize(_ view: NSView) {
                    if let control = view as? NSControl, let font = control.font {
                        control.font = NSFontManager.shared.convert(font, toSize: font.pointSize * ratio)
                    }
                    for child in view.subviews { resize(child) }
                }
                resize(form)
            }.store(in: &subscriptions)
    }

    private func inputSettings() {
        form.section(L10n.text("输入与编辑"))
        let modes = SendMode.allCases
        let send = SettingsSegments(L10n.text("发送消息"), options: modes.map(\.sendKey),
                                    selected: modes.firstIndex(of: shortcuts.sendMode) ?? 0) { [weak self] in
            self?.shortcuts.setSendMode(modes[$0])
        }
        let sendHelp = form.row(L10n.text("发送消息"), send, description: "")
        shortcuts.$sendMode.sink { [weak send, weak sendHelp] mode in
            send?.selectedSegment = modes.firstIndex(of: mode) ?? 0
            let newline = mode == .returnSends ? "⇧Return" : "Return"
            let keys = L10n.text("{0} 换行。运行中，{1} 排队，{2} 插入本轮。", newline, mode.sendKey, mode.steerKey)
            let help = keys + " " + L10n.text("代理不支持插入时改为排队。")
            sendHelp?.stringValue = keys
            send?.toolTip = help
            send?.setAccessibilityHelp(help)
        }.store(in: &subscriptions)
        let edit = popup(L10n.text("编辑历史消息"), values: MessageEditPresentation.allCases, value: .preferred, title: \.title) {
            UserDefaults.standard.set($0.rawValue, forKey: MessageEditPresentation.preferenceKey)
        }
        form.row(L10n.text("编辑历史消息"), edit)
    }

    private func openingSettings() {
        form.section(L10n.text("打开方式"))
        let fork = popup(L10n.text("分叉会话"), values: ForkConversationOpening.allCases, value: .preferred, title: \.title) {
            UserDefaults.standard.set($0.rawValue, forKey: ForkConversationOpening.preferenceKey)
        }
        form.row(L10n.text("分叉会话"), fork)
        let linked: [LinkedConversationOpening] = [.currentTab, .newTab, .sheet, .newWindow]
        let opening = SettingsControls.popup(L10n.text("协作 Agent"), options: [L10n.text("当前标签页"), L10n.text("新标签页"), L10n.text("浮层"), L10n.text("新窗口")],
                                             selected: linked.firstIndex(of: store.linkedConversationOpening) ?? 0) { [weak store] index in
            store?.setLinkedConversationOpening(linked[index])
        }
        store.$linkedConversationOpening.sink { [weak opening] value in opening?.selectItem(at: linked.firstIndex(of: value) ?? 0) }
            .store(in: &subscriptions)
        observeWritable(opening, operation: .linkedOpening,
                        help: L10n.text("双击协作 Agent 或从消息打开来源会话时生效。右键菜单可临时换位置。"))
        SettingsControls.pickerWidth(opening)
        form.row(L10n.text("协作 Agent"), opening)
        let sideChat = popup(L10n.text("旁聊"), values: SideChatPresentation.allCases,
                             value: store.rememberedToolLayout.layout.sideChatPresentation ?? .split, title: \.title) { [weak store] in
            guard let store else { return }
            ConversationWindowModel.setSideChatPresentation($0, application: store)
        }
        store.rememberedToolLayout.$layout.map { $0.sideChatPresentation ?? .split }.removeDuplicates()
            .sink { [weak sideChat] value in
                if let index = SideChatPresentation.allCases.firstIndex(of: value) { sideChat?.selectItem(at: index) }
            }.store(in: &subscriptions)
        let help = L10n.text("从会话列表右键发起旁聊时，始终先打开浮层。")
        sideChat.toolTip = help
        sideChat.setAccessibilityHelp(help)
        form.row(L10n.text("旁聊"), sideChat)
    }

    private func presentationSettings() {
        let outlineOptions: [OutlineForm] = [.popover, .inPlace, .listed]
        let outline = SettingsControls.popup(L10n.text("大纲"), options: [L10n.text("弹出面板"), L10n.text("就地折叠"), L10n.text("单独列出")],
                                             selected: outlineOptions.firstIndex(of: ConversationWindowModel.outlineForm(application: store)) ?? 0) { [weak store] index in
            guard let store else { return }
            ConversationWindowModel.setOutlineForm(outlineOptions[index], application: store)
        }
        store.$outlinePresentation.combineLatest(store.rememberedToolLayout.$layout)
            .receive(on: DispatchQueue.main)
            .sink { [weak store, weak outline] _ in
                guard let store, let index = outlineOptions.firstIndex(of: ConversationWindowModel.outlineForm(application: store)) else { return }
                outline?.selectItem(at: index)
            }.store(in: &subscriptions)
        observeWritable(outline, operation: .outline,
                        help: L10n.text("弹出面板从工具栏打开。就地折叠只显示用户消息。单独列出时，可右键更改停靠位置。"))
        SettingsControls.pickerWidth(outline)
        form.row(L10n.text("大纲"), outline)
    }

    private func statusSettings() {
        form.section(L10n.text("状态栏"))
        let items = SettingsFormView()
        func pin(_ item: StatusLineItem, _ title: String) -> NSButton {
            let toggle = SettingsControls.toggle(title, value: store.statusLine.contains(item)) { [weak store] pinned in
                guard let store else { return }
                let items = store.statusLine.filter { $0 != item }
                store.setStatusLine(pinned ? items + [item] : items)
            }
            store.$statusLine.sink { [weak toggle] items in toggle?.state = items.contains(item) ? .on : .off }
                .store(in: &subscriptions)
            observeWritable(toggle, operation: .statusLine, help: item == .sessionCost
                            ? L10n.text("费用根据代理的价目估算。") : L10n.text("勾选的项目固定在发送按钮左侧。"))
            return toggle
        }
        let context = usage(L10n.text("上下文"), current: store.contextUsageDisplay, changes: store.$contextUsageDisplay, operation: .contextUsage) { [weak store] in
            store?.setContextUsageDisplay($0)
        }
        let quota = usage(L10n.text("额度"), current: store.usageDisplay, changes: store.$usageDisplay, operation: .usageDisplay) { [weak store] in
            store?.setUsageDisplay($0)
        }
        items.add(pin(.contextUsage, L10n.text("上下文用量")))
        items.add(pin(.rateLimits, L10n.text("账户额度")))
        items.add(pin(.workingDirectory, L10n.text("工作目录与 Git 分支")))
        items.add(pin(.sessionTokens, L10n.text("本会话累计 Token")))
        items.add(pin(.sessionCost, L10n.text("费用估算")))
        let section = form.disclosure(L10n.text("固定项目"), content: items)
        pins = section
        section.identify("settings.status.pins")
        store.$statusLine.sink { [weak section] values in
            section?.summary = values.isEmpty ? L10n.text("无") : DisclosureSectionView.itemCount(values.count)
        }.store(in: &subscriptions)
        form.row(L10n.text("上下文用量"), context)
        form.row(L10n.text("账户额度"), quota)
    }

    func revealStatusLine() {
        guard let heading = pins else { return }
        heading.isExpanded = true
        view.window?.contentView?.layoutSubtreeIfNeeded()
        guard let scroll = heading.enclosingScrollView, let document = scroll.documentView else { return }
        var target = document.convert(heading.bounds, from: heading)
        target.origin.y -= 12
        target.size.height = scroll.documentVisibleRect.height
        document.scrollToVisible(target)
    }

    private func listSettings() {
        form.section(L10n.text("会话列表"))
        let initial = store.directory.limits
        let page = ToolField(String(initial.page))
        let total = ToolField(String(initial.total))
        let pageError = formLimit(L10n.text("每次加载会话数"), field: page)
        let totalError = formLimit(L10n.text("列表会话数上限"), field: total)
        var saving = false
        var displayed = initial
        store.directory.$limits.sink { [weak page, weak total] saved in
            if page?.currentEditor() == nil { page?.stringValue = String(saved.page) }
            if total?.currentEditor() == nil { total?.stringValue = String(saved.total) }
            displayed = saved
        }.store(in: &subscriptions)
        store.$isShuttingDown.sink { [weak page, weak total] shuttingDown in
            page?.isEnabled = !shuttingDown && !saving
            total?.isEnabled = !shuttingDown && !saving
        }.store(in: &subscriptions)
        for (field, issue, key) in [(page, pageError, \ConversationBrowserLimits.page), (total, totalError, \.total)] {
            field.committed = { [weak store, weak field, weak issue, weak page, weak total] raw in
                guard let store, let field, let issue, !saving else { return }
                let saved = displayed[keyPath: key]
                guard let value = UInt32(raw.trimmingCharacters(in: .whitespacesAndNewlines)), value > 0 else {
                    field.stringValue = String(saved)
                    issue.stringValue = L10n.text("请输入 1 至 {value} 之间的整数。", UInt32.max.formatted())
                    issue.isHidden = false
                    return
                }
                field.stringValue = String(value)
                issue.isHidden = true
                guard value != saved else { return }
                var draft = displayed
                draft[keyPath: key] = value
                saving = true
                page?.isEnabled = false
                total?.isEnabled = false
                store.setConversationBrowserLimits(draft) { [weak store, weak field, weak issue, weak page, weak total] result in
                    saving = false
                    page?.isEnabled = store?.isShuttingDown == false
                    total?.isEnabled = store?.isShuttingDown == false
                    if case .failure(let error) = result {
                        field?.stringValue = String(displayed[keyPath: key])
                        issue?.stringValue = error.localizedDescription
                        issue?.isHidden = false
                    }
                }
            }
        }
    }

    private func formLimit(_ title: String, field: ToolField) -> NSTextField {
        field.alignment = .right
        field.font = SettingsControls.font(digits: true)
        field.widthAnchor.constraint(equalToConstant: 116).isActive = true
        form.row(title, field, trailing: true)
        let issue = form.warning("")
        issue.isHidden = true
        return issue
    }

    private func usage(_ title: String, current: UsageDisplay, changes: Published<UsageDisplay>.Publisher, operation: DeviceStore.Operation,
                       set: @escaping (UsageDisplay) -> Void) -> SettingsSegments {
        let options: [UsageDisplay] = [.used, .remaining]
        let picker = SettingsSegments(title, options: [L10n.text("已用"), L10n.text("剩余")],
                                            selected: options.firstIndex(of: current) ?? 0) { set(options[$0]) }
        changes.sink { [weak picker] value in picker?.selectedSegment = options.firstIndex(of: value) ?? 0 }
            .store(in: &subscriptions)
        observeWritable(picker, operation: operation, help: L10n.text("用量显示方式也适用于状态详情。"))
        return picker
    }

    private func popup<T: Equatable>(_ title: String, values: [T], value: T, title name: (T) -> String,
                                     set: @escaping (T) -> Void) -> NSPopUpButton {
        let picker = SettingsControls.popup(title, options: values.map(name), selected: values.firstIndex(of: value) ?? 0) {
            set(values[$0])
        }
        SettingsControls.pickerWidth(picker)
        return picker
    }

    private func observeWritable(_ control: NSControl, operation: DeviceStore.Operation, help: String) {
        store.$pendingOperations.combineLatest(store.$isShuttingDown).sink { [weak control] pending, shuttingDown in
            guard let control else { return }
            let reason = shuttingDown ? L10n.text("Velune 正在关闭。") : pending[operation] != nil ? L10n.text("正在更新设置。") : nil
            ToolUI.availability(control, blocked: reason, help: help)
        }.store(in: &subscriptions)
    }
}
