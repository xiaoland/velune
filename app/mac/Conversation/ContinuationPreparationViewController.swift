import AppKit
import Combine
import VeluneBindings

@MainActor final class ContinuationPreparationViewController: NSViewController {
    private let session: ContinuationPreparationSession
    private let titleLabel = NSTextField(wrappingLabelWithString: "")
    private let intro = NSTextField(wrappingLabelWithString: L10n.text("消息先在队列中等待，压缩完成后自动发送。"))
    private let notice = NSTextField(wrappingLabelWithString: "")
    private let status = NSTextField(wrappingLabelWithString: "")
    private let fee = NSTextField(wrappingLabelWithString: "")
    private let model = NSPopUpButton()
    private let effort = NSPopUpButton()
    private let provider = NSTextField(labelWithString: "")
    private let modelCaption = NSTextField(wrappingLabelWithString: "")
    private lazy var reloadModels = ConversationActionButton(L10n.text("重新读取模型")) { [weak self] in self?.session.refreshModels() }
    private lazy var settingsToggle = DisclosureRow(L10n.text("摘要设置")) { [weak self] in self?.toggleSettings() }
    private lazy var cancel = ConversationActionButton(L10n.text("取消")) { [weak self] in self?.session.cancel() }
    private lazy var proceed = ConversationActionButton("") { [weak self] in self?.session.proceed() }
    private var summarySettings: NSView?
    private var settingsHeader: NSView?
    private var effortRow: NSView?
    private var observation: AnyCancellable?
    private var settingsExpanded: Bool
    private var currentIssue: String?
    private var models: [ModelSelection?] = []
    private var efforts: [String] = []

    init(session: ContinuationPreparationSession, settingsExpanded: Bool = false) {
        self.session = session
        self.settingsExpanded = settingsExpanded || session.modelIssue != nil
        currentIssue = session.modelIssue
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        for label in [titleLabel, intro, notice, status, fee] {
            label.preferredMaxLayoutWidth = 392
            if label !== titleLabel { label.textColor = .secondaryLabelColor }
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        status.maximumNumberOfLines = 4
        let header = settingsToggle
        settingsHeader = header
        model.target = self
        model.action = #selector(chooseModel)
        model.setAccessibilityIdentifier("continuation-summary-model")
        model.menu?.autoenablesItems = false
        effort.target = self
        effort.action = #selector(chooseEffort)
        effort.setAccessibilityIdentifier("continuation-summary-effort")
        let providerRow = NSStackView(views: [NSTextField(labelWithString: L10n.text("提供商")), NSView(), provider])
        provider.setAccessibilityIdentifier("continuation-summary-provider")
        provider.textColor = .secondaryLabelColor
        provider.lineBreakMode = .byTruncatingMiddle
        provider.widthAnchor.constraint(lessThanOrEqualToConstant: 244).isActive = true
        let modelRow = NSStackView(views: [NSTextField(labelWithString: L10n.text("模型")), NSView(), model])
        let effortRow = NSStackView(views: [NSTextField(labelWithString: L10n.text("推理强度")), NSView(), effort])
        self.effortRow = effortRow
        for popup in [model, effort] { popup.widthAnchor.constraint(equalToConstant: 244).isActive = true }
        let hint = NSTextField(wrappingLabelWithString: L10n.text("来源会话的历史已加密，只能由它原来的提供商和账户生成摘要。这不影响新消息使用的模型。"))
        hint.textColor = .secondaryLabelColor
        hint.font = AppearancePreferences.shared.values.uiFont(size: 11)
        modelCaption.textColor = .secondaryLabelColor
        let catalogRow = NSStackView(views: [modelCaption, reloadModels])
        let settings = conversationStack([providerRow, modelRow, catalogRow, effortRow, hint], spacing: 8)
        settings.edgeInsets.left = DisclosureGlyph.indent
        summarySettings = settings
        cancel.keyEquivalent = "\u{1b}"
        proceed.keyEquivalent = "\r"
        let actions = NSStackView(views: [NSView(), cancel, proceed])
        view = conversationStack([titleLabel, intro, header, settings, notice, status, fee, actions], padding: 24, spacing: 12)
        observation = session.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.refresh() }
        refresh()
    }

    private func refresh() {
        let appearance = AppearancePreferences.shared.values
        titleLabel.font = appearance.uiFont(size: 13, weight: .semibold)
        for label in [intro, notice, status, fee] { label.font = appearance.uiFont(size: 12) }
        modelCaption.stringValue = session.modelCaption ?? ""
        modelCaption.isHidden = modelCaption.stringValue.isEmpty
        reloadModels.isEnabled = session.canChoose && session.summaryObservation?.attempt == nil
        let issue = session.modelIssue
        if let issue, currentIssue != issue { settingsExpanded = true }
        currentIssue = issue
        titleLabel.stringValue = L10n.text("切换到 {value} 前需要压缩上下文", session.targetName)
        notice.stringValue = issue ?? ""
        notice.isHidden = issue == nil
        status.stringValue = session.failure ?? session.status ?? ""
        status.toolTip = session.failure
        status.textColor = session.failure == nil ? .secondaryLabelColor : .systemRed
        status.isHidden = status.stringValue.isEmpty
        fee.stringValue = session.feeNotice
        fee.isHidden = session.summaryBasis == nil || session.isWorking
        proceed.title = session.primaryTitle
        proceed.isEnabled = session.canProceed
        cancel.isEnabled = session.phase != .queueing
        settingsHeader?.isHidden = session.next == nil
        summarySettings?.isHidden = session.next == nil || !settingsExpanded
        settingsToggle.setExpanded(settingsExpanded, animated: true)
        if let next = session.next, settingsExpanded {
            provider.stringValue = session.summaryProviderName ?? "—"
            provider.toolTip = provider.stringValue
            models = [nil] + next.models.map { Optional($0.selection) }
            model.removeAllItems()
            model.addItem(withTitle: session.summaryChoice.model == nil ? session.modelTitle : L10n.text("源会话模型（默认速度）"))
            model.item(at: 0)?.isEnabled = session.defaultModelIssue == nil
            for item in next.models {
                let label: String
                if case .native(let provider?, _) = item.selection {
                    label = L10n.text("{0}（{1}）", item.name, provider)
                } else { label = item.name }
                model.menu?.addItem(NSMenuItem(title: label, action: nil, keyEquivalent: ""))
            }
            if let index = models.firstIndex(of: identifyRuntimeModel(selection: session.summaryChoice.model, models: next.models)) { model.selectItem(at: index) }
            else {
                model.addItem(withTitle: session.modelTitle)
                model.lastItem?.isEnabled = false
                model.selectItem(at: models.count)
            }
            model.toolTip = session.modelTitle
            model.isEnabled = session.canChoose
            efforts = next.efforts
            effortRow?.isHidden = efforts.isEmpty
            effort.removeAllItems()
            effort.addItems(withTitles: efforts)
            if let selected = next.effectiveEffort, let index = efforts.firstIndex(of: selected) { effort.selectItem(at: index) }
            else if !efforts.isEmpty {
                effort.addItem(withTitle: session.summaryEffortTitle)
                effort.lastItem?.isEnabled = false
                effort.selectItem(at: efforts.count)
            }
            effort.isEnabled = session.canChoose
        }
        guard let window = view.window, window.sheetParent != nil else { return }
        let height = view.fittingSize.height
        if height > 0, abs(height - view.bounds.height) > 1 { window.setContentSize(NSSize(width: view.bounds.width, height: height)) }
    }

    private func toggleSettings() { settingsExpanded.toggle(); refresh() }
    @objc private func chooseModel() {
        if models.indices.contains(model.indexOfSelectedItem) { session.choose(.model(selection: models[model.indexOfSelectedItem])) }
    }
    @objc private func chooseEffort() {
        if efforts.indices.contains(effort.indexOfSelectedItem) { session.choose(.effort(level: efforts[effort.indexOfSelectedItem])) }
    }
}

@MainActor final class ContinuationPreparationPresenter {
    private weak var tab: ConversationTab?
    private weak var workspace: ConversationWindowModel?
    private weak var host: NSView?
    private weak var observedSession: ContinuationPreparationSession?
    private var sessionObservation: AnyCancellable?
    private var changes = Set<AnyCancellable>()
    private var current: (session: ContinuationPreparationSession, panel: NSPanel)?

    func refresh(tab: ConversationTab, window: ConversationWindowModel, host: NSView) {
        if self.tab !== tab || workspace !== window || self.host !== host {
            dismiss()
            self.tab = tab
            workspace = window
            self.host = host
            tab.$continuationPreparation.receive(on: RunLoop.main).sink { [weak self] _ in self?.sync() }.store(in: &changes)
            window.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.sync() }.store(in: &changes)
            for event in [NSWindow.didBecomeKeyNotification, NSWindow.didEndSheetNotification] {
                NotificationCenter.default.publisher(for: event).receive(on: RunLoop.main)
                    .sink { [weak self] _ in self?.sync() }.store(in: &changes)
            }
        }
        sync()
    }

    func dismiss() {
        changes.removeAll()
        sessionObservation = nil
        observedSession = nil
        host = nil
        tab = nil
        workspace = nil
        if let panel = current?.panel { panel.sheetParent?.endSheet(panel) }
    }

    private func sync() {
        let session = tab?.continuationPreparation
        if observedSession !== session {
            observedSession = session
            sessionObservation = session?.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.sync() }
        }
        if let current {
            if current.session !== session || !current.session.isPresented || current.panel.sheetParent !== host?.window {
                current.panel.sheetParent?.endSheet(current.panel)
            }
            return
        }
        guard let tab, let workspace, let parent = host?.window, let session, session.isPresented,
              parent.isKeyWindow, parent.attachedSheet == nil, NSApp.activationPolicy() != .prohibited,
              workspace.canTargetConversation, workspace.commandTab === tab else { return }
        let controller = ContinuationPreparationViewController(session: session)
        let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 440, height: 250),
                            styleMask: [.titled], backing: .buffered, defer: true)
        panel.isReleasedWhenClosed = false
        panel.isRestorable = false
        panel.contentViewController = controller
        controller.view.layoutSubtreeIfNeeded()
        panel.setContentSize(NSSize(width: 440, height: max(160, controller.view.fittingSize.height)))
        current = (session, panel)
        parent.beginSheet(panel) { [weak self] _ in
            self?.current = nil
            DispatchQueue.main.async { [weak self] in self?.sync() }
        }
    }
}
