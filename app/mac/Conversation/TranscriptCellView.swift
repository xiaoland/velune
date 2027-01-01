import AppKit
import VeluneBindings

@MainActor final class TranscriptCellView: NSView {
    private(set) var rowID: String?
    var contextMenu: (() -> NSMenu?)?
    override func menu(for event: NSEvent) -> NSMenu? { contextMenu?() ?? super.menu(for: event) }
    struct Configuration: Equatable {
        let content: TranscriptRowContent.Key
        let width: CGFloat
        let outlineToggle: Bool
    }
    var configurationToken: Configuration?
    private var textViews: [TranscriptTextView] = []
    private var disclosures: [TranscriptDisclosureView] = []
    private var codeBlocks: [TranscriptCodeBlockView] = []
    private var attachments: [TranscriptAttachmentView] = []
    private let bubble = TranscriptBubbleView()
    private var spinner: NSProgressIndicator?
    private var workStatusLabel: ShimmeringLabel?
    private var workStatusPresentation: (TranscriptWorkStatus, NSAttributedString)?
    private var workStatusQuiet = false

    func setWorkStatusQuiet(_ quiet: Bool) {
        guard workStatusQuiet != quiet, let (status, text) = workStatusPresentation else { return }
        workStatusQuiet = quiet
        let animate = !quiet && !ShimmerBand.reduceMotion
        spinner?.isHidden = !animate
        if animate { spinner?.startAnimation(nil) } else { spinner?.stopAnimation(nil) }
        workStatusLabel?.show(text, shimmering: !quiet && status.isLive)
        workStatusLabel?.isHidden = quiet || status.text.isEmpty
        setAccessibilityRole(quiet ? nil : .staticText)
        setAccessibilityLabel(quiet ? nil : L10n.text("工作状态"))
        setAccessibilityValue(quiet ? nil : status.text)
        setAccessibilityElement(!quiet)
    }
    private var turnSettings: TranscriptTurnSettingsView?
    private var copyButton: MessageCopyButton?
    private var editButton: MessageEditButton?
    private var forkButton: MessageForkButton?
    private var olderHistoryButton: NSButton?
    private var olderHistoryAction: (() -> Void)?
    private var timeLabel: TranscriptTextView?
    private var outlineToggle: (() -> Void)?
    private var editAction: (() -> Void)?
    private var forkAction: (() -> Void)?
    private var hovered = false

    override var isFlipped: Bool { true }

    override init(frame: NSRect) {
        super.init(frame: frame)
        addSubview(bubble)
        bubble.setAccessibilityIdentifier("message-bubble")
        bubble.isHidden = true
        bubble.addGestureRecognizer(NSClickGestureRecognizer(target: self, action: #selector(bubbleClicked)))
    }
    convenience init() { self.init(frame: .zero) }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    @objc private func bubbleClicked() { outlineToggle?() }
    @objc private func olderHistoryClicked() { olderHistoryAction?() }

    override func prepareForReuse() {
        super.prepareForReuse()
        clipsToBounds = false
        rowID = nil
        contextMenu = nil
        configurationToken = nil
        outlineToggle = nil
        editAction = nil
        forkAction = nil
        olderHistoryAction = nil
        hovered = false
        turnSettings?.hideSettings()
        copyButton?.text = ""
        copyButton?.alphaValue = 0
        editButton?.alphaValue = 0
        forkButton?.alphaValue = 0
        timeLabel?.alphaValue = 0
        timeLabel?.clear()
        for view in textViews { view.clear() }
        for view in codeBlocks { view.clear() }
        spinner?.stopAnimation(nil)
        workStatusLabel?.show(NSAttributedString(string: ""), shimmering: false)
    }

    func apply(_ layout: TranscriptRowLayout, rowID: String, outlineToggle: (() -> Void)?, edit: (() -> Void)?, fork: (() -> Void)?, toggleHelp: String?, textDelegate: NSTextViewDelegate, openAttachment: @escaping (Int) -> Void = { _ in }, resolveAttachment: @escaping (Int, @escaping (URL?) -> Void) -> Void = { _, reply in reply(nil) }, loadOlderHistory: @escaping () -> Void = {}, openArtifact: @escaping (String) -> Void, toggle: @escaping (String) -> Void) {
        let sameRow = self.rowID == rowID
        self.rowID = rowID
        self.outlineToggle = outlineToggle
        editAction = edit
        forkAction = fork
        var textIndex = 0, disclosureIndex = 0, codeIndex = 0, attachmentIndex = 0
        bubble.isHidden = true
        bubble.toolTip = toggleHelp
        spinner?.isHidden = true; spinner?.stopAnimation(nil)
        workStatusLabel?.isHidden = true
        if workStatusPresentation != nil {
            workStatusPresentation = nil
            setAccessibilityRole(nil)
            setAccessibilityLabel(nil)
            setAccessibilityValue(nil)
            setAccessibilityElement(false)
        }
        var hasTurnSettings = false
        copyButton?.isHidden = true
        editButton?.isHidden = true
        forkButton?.isHidden = true
        olderHistoryButton?.isHidden = true
        olderHistoryAction = nil
        timeLabel?.isHidden = true
        for element in layout.elements {
            switch element {
            case .olderHistory(let status, let font, let frame):
                if olderHistoryButton == nil {
                    let button = NSButton(title: "", target: self, action: #selector(olderHistoryClicked))
                    button.bezelStyle = .rounded
                    button.setAccessibilityIdentifier("transcript-load-older-history")
                    addSubview(button)
                    olderHistoryButton = button
                }
                olderHistoryButton?.title = status.title
                olderHistoryButton?.font = font
                olderHistoryButton?.frame = frame
                olderHistoryButton?.isBordered = !status.automatic
                olderHistoryButton?.isEnabled = status.enabled && !status.automatic
                olderHistoryButton?.isHidden = false
                olderHistoryAction = status.automatic ? nil : loadOlderHistory
            case .bubble(let frame):
                bubble.frame = frame
                bubble.isHidden = false
            case .text(let text, let frame, let inBubble):
                if textIndex == textViews.count {
                    let view = TranscriptTextView()
                    textViews.append(view)
                    addSubview(view)
                }
                let view = textViews[textIndex]; textIndex += 1
                view.delegate = textDelegate
                view.passesClicks = inBubble && outlineToggle != nil
                view.show(text, frame: frame)
            case .code(let language, let label, let source, let text, let frame, let textFrame, let controlsFont):
                if codeIndex == codeBlocks.count {
                    let view = TranscriptCodeBlockView()
                    codeBlocks.append(view)
                    addSubview(view)
                }
                let view = codeBlocks[codeIndex]; codeIndex += 1
                view.isHidden = false
                view.show(language: language, label: label, source: source, text: text, frame: frame,
                          textFrame: textFrame.offsetBy(dx: -frame.minX, dy: -frame.minY), controlsFont: controlsFont,
                          textDelegate: textDelegate,
                          openArtifact: { openArtifact(source) })
            case .disclosure(let key, let title, let symbol, let expanded, let frame, let live):
                if disclosureIndex == disclosures.count {
                    let view = TranscriptDisclosureView()
                    disclosures.append(view)
                    addSubview(view)
                }
                let view = disclosures[disclosureIndex]; disclosureIndex += 1
                view.frame = frame
                view.configure(title: title, symbol: symbol, expanded: expanded, animate: sameRow,
                               standaloneAction: key == "changes", live: live) { toggle(key) }
                view.isHidden = false
            case .attachment(let item, let name, let frame):
                if attachmentIndex == attachments.count {
                    let view = TranscriptAttachmentView()
                    attachments.append(view)
                    addSubview(view)
                }
                let view = attachments[attachmentIndex]; attachmentIndex += 1
                view.frame = frame
                view.show(item, title: name, rowID: rowID,
                          open: { openAttachment(item.blockIndex) },
                          resolve: { resolveAttachment(item.blockIndex, $0) })
                view.isHidden = false
            case .turnSettings(let settings, let brief, let frame):
                if turnSettings == nil {
                    let view = TranscriptTurnSettingsView()
                    addSubview(view)
                    turnSettings = view
                }
                turnSettings?.frame = frame
                turnSettings?.show(settings, brief: brief, titleWidth: disclosures.first?.contentWidth ?? 0)
                turnSettings?.isHidden = false
                hasTurnSettings = true
            case .workStatus(let workStatus, let text, let frame):
                if spinner == nil {
                    let indicator = NSProgressIndicator()
                    indicator.style = .spinning; indicator.controlSize = .small; indicator.isDisplayedWhenStopped = false
                    let label = ShimmeringLabel()
                    addSubview(indicator); addSubview(label)
                    spinner = indicator; workStatusLabel = label
                }
                spinner?.frame = NSRect(x: frame.minX, y: frame.minY + 1, width: 16, height: 16)
                workStatusLabel?.frame = NSRect(x: frame.minX + 22, y: frame.minY, width: frame.width - 22, height: frame.height)
                workStatusPresentation = (workStatus, text)
                workStatusQuiet = true
                setWorkStatusQuiet(false)
            case .copy(let text, let frame):
                if copyButton == nil {
                    let button = MessageCopyButton()
                    button.alphaValue = hovered ? 1 : 0
                    addSubview(button)
                    copyButton = button
                }
                copyButton?.frame = frame
                copyButton?.text = text
                copyButton?.isHidden = false
            case .edit(let frame):
                if editButton == nil {
                    let button = MessageEditButton()
                    button.alphaValue = hovered ? 1 : 0
                    addSubview(button)
                    editButton = button
                }
                editButton?.frame = frame
                editButton?.isHidden = false
                editButton?.clicked = { [weak self] in self?.editAction?() }
            case .time(let text, let frame):
                if timeLabel == nil {
                    let label = TranscriptTextView()
                    label.isSelectable = false
                    label.setAccessibilityRole(.staticText)
                    label.setAccessibilityIdentifier("message-created-at")
                    addSubview(label)
                    timeLabel = label
                }
                timeLabel?.show(text, frame: frame)
                timeLabel?.alphaValue = hovered ? 1 : 0
                timeLabel?.isHidden = false
            case .fork(let frame):
                if forkButton == nil {
                    let button = MessageForkButton()
                    button.alphaValue = hovered ? 1 : 0
                    addSubview(button)
                    forkButton = button
                }
                forkButton?.frame = frame
                forkButton?.isHidden = false
                forkButton?.clicked = { [weak self] in self?.forkAction?() }
            }
        }
        if !hasTurnSettings { turnSettings?.hideSettings() }
        for view in textViews[textIndex...] { view.isHidden = true; view.clear() }
        for view in disclosures[disclosureIndex...] { view.isHidden = true }
        for view in codeBlocks[codeIndex...] { view.isHidden = true; view.clear() }
        for view in attachments[attachmentIndex...] { view.isHidden = true }
    }

    func highlight(_ query: String) {
        for view in textViews { view.highlight(query) }
        for view in codeBlocks { view.highlight(query) }
        for view in disclosures { view.highlight(query) }
    }

    private var hoverTrackingArea: NSTrackingArea?
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let hoverTrackingArea { removeTrackingArea(hoverTrackingArea) }
        let area = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .mouseMoved, .activeInActiveApp, .inVisibleRect], owner: self)
        hoverTrackingArea = area
        addTrackingArea(area)
    }
    override func mouseEntered(with event: NSEvent) { reveal(true) }
    override func mouseMoved(with event: NSEvent) { reveal(true) }
    override func mouseExited(with event: NSEvent) { reveal(false) }
    private func reveal(_ shown: Bool) {
        guard hovered != shown else { return }
        hovered = shown
        NSAnimationContext.runAnimationGroup { context in
            context.duration = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? 0 : 0.12
            copyButton?.animator().alphaValue = shown ? 1 : 0
            editButton?.animator().alphaValue = shown ? 1 : 0
            forkButton?.animator().alphaValue = shown ? 1 : 0
            timeLabel?.animator().alphaValue = shown ? 1 : 0
        }
    }
}
