import SwiftUI
import UIKit

/// The whole user bubble is one UIKit view: its fill, text and attachment
/// controls share the same layout, so the context-menu preview is exactly the
/// visible bubble rather than a guessed SwiftUI container. Text is passive
/// until the menu's Select Text action explicitly enables UIKit selection.
struct TranscriptUserMessageBubble: UIViewRepresentable {
    let blocks: [DeliveredBlock]
    let message: DeliveredMessage
    let model: ConversationModel
    let attachmentOffset: Int
    let textSelection: TranscriptUserMessageTextSelection?
    let actions: () -> [UIAction]

    static func supports(_ blocks: [DeliveredBlock]) -> Bool {
        blocks.allSatisfy { block in
            switch block {
            case .text, .notice, .runtimeFailure, .file, .image: true
            default: false
            }
        }
    }

    func makeUIView(context: Context) -> TranscriptUserMessageBubbleView {
        TranscriptUserMessageBubbleView()
    }

    func updateUIView(_ view: TranscriptUserMessageBubbleView, context: Context) {
        textSelection?.view = view
        view.configure(blocks: blocks, message: message, model: model,
                       attachmentOffset: attachmentOffset, actions: actions)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: TranscriptUserMessageBubbleView, context: Context) -> CGSize? {
        uiView.sizeThatFits(CGSize(width: proposal.width ?? 360, height: CGFloat.greatestFiniteMagnitude))
    }
}

/// Shared by the bubble and the row's menu button for one render pass. It is
/// a small reference rather than a SwiftUI state value because the visible
/// selection itself belongs to UITextView; this object only finds the current
/// UIKit bubble for the lazily built UIKit menu actions.
final class TranscriptUserMessageTextSelection {
    weak var view: TranscriptUserMessageBubbleView?

    var hasText: Bool { view?.hasSelectableText == true }

    func selectText() {
        view?.beginTextSelection()
    }

    func action() -> UIAction {
        UIAction(title: L10n.text("选择文字"), image: UIImage(systemName: "textformat")) { [weak self] _ in
            self?.selectText()
        }
    }
}

final class TranscriptUserMessageBubbleView: UIView, UIContextMenuInteractionDelegate {
    private enum ItemKind { case text, attachment }
    private struct Input {
        var blocks: [DeliveredBlock]
        var message: DeliveredMessage
        weak var model: ConversationModel?
        var attachmentOffset: Int
    }

    private let stack = UIStackView()
    private let menuZone = TranscriptBubbleMenuSurface()
    private var input: Input?
    private var itemViews: [UIView] = []
    private var itemKinds: [ItemKind] = []
    private var itemIndexes: [Int] = []
    private var actions: (() -> [UIAction])?
    private var selectionTextView: TranscriptSelectableTextView?
    private var selectionMessageID: String?
    private var updatingSelectionMode = false
    private let horizontalInset: CGFloat = 16
    private let verticalInset: CGFloat = 10

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .secondarySystemFill
        layer.cornerRadius = 18
        clipsToBounds = true
        // The menu recognizer lives on a sibling below the content. Passive
        // text is skipped by hit-testing, so a long press on text reaches the
        // same bubble menu as a long press on padding. While selection mode is
        // active the enabled UITextView is hit first and owns the selection.
        menuZone.translatesAutoresizingMaskIntoConstraints = false
        addSubview(menuZone)
        stack.axis = .vertical
        stack.alignment = .leading
        stack.spacing = 10
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            menuZone.leadingAnchor.constraint(equalTo: leadingAnchor),
            menuZone.trailingAnchor.constraint(equalTo: trailingAnchor),
            menuZone.topAnchor.constraint(equalTo: topAnchor),
            menuZone.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: horizontalInset),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -horizontalInset),
            stack.topAnchor.constraint(equalTo: topAnchor, constant: verticalInset),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -verticalInset),
        ])
        menuZone.endSelection = { [weak self] in self?.endTextSelection() }
        menuZone.addInteraction(UIContextMenuInteraction(delegate: self))
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (view: TranscriptUserMessageBubbleView, _) in
            view.reconcileItems()
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(blocks: [DeliveredBlock], message: DeliveredMessage, model: ConversationModel,
                   attachmentOffset: Int, actions: @escaping () -> [UIAction]) {
        input = Input(blocks: blocks, message: message, model: model, attachmentOffset: attachmentOffset)
        self.actions = actions
        reconcileItems()
    }

    private func reconcileItems() {
        guard let input, let model = input.model else { return }
        var entries: [(kind: ItemKind, blockIndex: Int, block: DeliveredBlock)] = []
        for (index, block) in input.blocks.enumerated() {
            switch block {
            case .text, .notice, .runtimeFailure: entries.append((.text, index, block))
            case .file, .image: entries.append((.attachment, index, block))
            default: break
            }
        }

        for (position, entry) in entries.enumerated() {
            if position < itemViews.count, itemKinds[position] == entry.kind {
                configure(itemViews[position], entry: entry, input: input, model: model)
                itemIndexes[position] = entry.blockIndex
                continue
            }
            if position < itemViews.count {
                itemViews[position].removeFromSuperview()
                itemViews.remove(at: position)
                itemKinds.remove(at: position)
                itemIndexes.remove(at: position)
            }
            let view: UIView
            switch entry.kind {
            case .text:
                let text = TranscriptSelectableTextView()
                preparePassiveText(text)
                view = text
            case .attachment:
                view = TranscriptAttachmentButton()
            }
            if position < itemViews.count {
                stack.insertArrangedSubview(view, at: position)
                itemViews.insert(view, at: position)
                itemKinds.insert(entry.kind, at: position)
                itemIndexes.insert(entry.blockIndex, at: position)
            } else {
                stack.addArrangedSubview(view)
                itemViews.append(view)
                itemKinds.append(entry.kind)
                itemIndexes.append(entry.blockIndex)
            }
            configure(view, entry: entry, input: input, model: model)
        }
        while itemViews.count > entries.count {
            itemViews.removeLast().removeFromSuperview()
            itemKinds.removeLast()
            itemIndexes.removeLast()
        }
        if selectionTextView != nil,
           selectionMessageID != input.message.id || !itemViews.contains(where: { $0 === selectionTextView }) {
            endTextSelection()
        }
        invalidateIntrinsicContentSize()
    }

    private func preparePassiveText(_ text: TranscriptSelectableTextView) {
        text.isSelectable = false
        text.isUserInteractionEnabled = false
        text.selectionChanged = { [weak self, weak text] range in
            guard let self, let text, !updatingSelectionMode, selectionTextView === text, range.length == 0 else { return }
            endTextSelection()
        }
        text.editingEnded = { [weak self, weak text] in
            guard let self, let text, !updatingSelectionMode, selectionTextView === text else { return }
            endTextSelection()
        }
    }

    var hasSelectableText: Bool {
        firstSelectableText != nil
    }

    private var firstSelectableText: TranscriptSelectableTextView? {
        itemViews.lazy.compactMap { $0 as? TranscriptSelectableTextView }.first { $0.textStorage.length > 0 }
    }

    /// The explicit modal entry point for selection. Multiple text blocks are
    /// rare in user input; the first non-empty block is the documented target.
    func beginTextSelection() {
        endTextSelection()
        guard let input, let text = firstSelectableText else { return }
        updatingSelectionMode = true
        selectionTextView = text
        selectionMessageID = input.message.id
        text.isSelectable = true
        text.isUserInteractionEnabled = true
        _ = text.becomeFirstResponder()
        text.selectAll(nil)
        if text.selectedRange.length != text.textStorage.length {
            text.selectedRange = NSRange(location: 0, length: text.textStorage.length)
        }
        updatingSelectionMode = false
        if text.selectedRange.length == 0 { endTextSelection() }
    }

    func endTextSelection() {
        guard let text = selectionTextView else {
            selectionMessageID = nil
            return
        }
        updatingSelectionMode = true
        text.selectedRange = NSRange(location: 0, length: 0)
        text.resignFirstResponder()
        text.isSelectable = false
        text.isUserInteractionEnabled = false
        selectionTextView = nil
        selectionMessageID = nil
        updatingSelectionMode = false
    }

    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        let hit = super.hitTest(point, with: event)
        // A transparent UIStackView otherwise wins over the lower menu zone
        // even when every text child is passive. Route those structural hits
        // to the real menu surface; enabled text and attachment buttons still
        // win before this fallback because hit-testing reaches them directly.
        return hit === stack ? menuZone : hit
    }

    private func configure(_ view: UIView, entry: (kind: ItemKind, blockIndex: Int, block: DeliveredBlock),
                           input: Input, model: ConversationModel) {
        switch (view, entry.block) {
        case (let textView as TranscriptSelectableTextView, .text(let text)):
            let base = UIFont.systemFont(ofSize: 17)
            let font = UIFontMetrics(forTextStyle: .body).scaledFont(for: base, compatibleWith: traitCollection)
            // A trailing newline typed before sending is not shown as an empty line.
            textView.configure(plain: text.trimmingCharacters(in: .whitespacesAndNewlines), font: font, color: .label)
        case (let textView as TranscriptSelectableTextView, .notice(let text)):
            let base = UIFont.preferredFont(forTextStyle: .callout)
            let font = UIFontMetrics(forTextStyle: .callout).scaledFont(for: base, compatibleWith: traitCollection)
            textView.configure(plain: L10n.diagnostic(text), font: font, color: .secondaryLabel)
        case (let textView as TranscriptSelectableTextView, .runtimeFailure(_, let detail, _)):
            let base = UIFont.preferredFont(forTextStyle: .callout)
            let font = UIFontMetrics(forTextStyle: .callout).scaledFont(for: base, compatibleWith: traitCollection)
            textView.configure(plain: L10n.diagnostic(detail), font: font, color: .secondaryLabel)
        case (let button as TranscriptAttachmentButton, .file), (let button as TranscriptAttachmentButton, .image):
            button.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            if !button.constraints.contains(where: { $0.identifier == "VeluneAttachmentMaximumWidth" }) {
                let maximum = button.widthAnchor.constraint(lessThanOrEqualToConstant: 250)
                maximum.identifier = "VeluneAttachmentMaximumWidth"
                maximum.isActive = true
            }
            button.configure(model: model, message: input.message, index: input.attachmentOffset + entry.blockIndex)
        default: break
        }
    }

    /// Hugs short user text while capping long text at the width proposed by
    /// the transcript row. Height is measured after that width is known.
    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let outerWidth = size.width > 0 && size.width < CGFloat.greatestFiniteMagnitude ? size.width : 360
        let available = max(44, outerWidth - horizontalInset * 2)
        var idealContentWidth: CGFloat = 1
        for view in itemViews {
            let ideal: CGFloat
            if let text = view as? TranscriptSelectableTextView {
                ideal = text.sizeThatFits(CGSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)).width
            } else {
                ideal = min(250, max(150, view.intrinsicContentSize.width))
            }
            idealContentWidth = max(idealContentWidth, ideal)
        }
        let contentWidth = min(available, idealContentWidth)
        var height = verticalInset * 2
        for view in itemViews {
            if let text = view as? TranscriptSelectableTextView {
                height += text.sizeThatFits(CGSize(width: contentWidth, height: CGFloat.greatestFiniteMagnitude)).height
            } else {
                height += max(44, view.sizeThatFits(CGSize(width: min(250, contentWidth), height: CGFloat.greatestFiniteMagnitude)).height)
            }
        }
        if itemViews.count > 1 { height += CGFloat(itemViews.count - 1) * stack.spacing }
        return CGSize(width: ceil(contentWidth + horizontalInset * 2), height: ceil(height))
    }

    override var intrinsicContentSize: CGSize {
        sizeThatFits(CGSize(width: 360, height: CGFloat.greatestFiniteMagnitude))
    }

    func contextMenuInteraction(_ interaction: UIContextMenuInteraction,
                                configurationForMenuAtLocation location: CGPoint) -> UIContextMenuConfiguration? {
        // Selection mode is modal: while it is active, the text view owns its
        // selection interaction and the bubble does not offer a second menu.
        // Attachment buttons are separate hit-test targets with their own menu.
        guard selectionTextView == nil else { return nil }
        guard let items = actions?(), !items.isEmpty else { return nil }
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { _ in
            UIMenu(children: items)
        }
    }

    func contextMenuInteraction(_ interaction: UIContextMenuInteraction,
                                previewForHighlightingMenuWithConfiguration configuration: UIContextMenuConfiguration) -> UITargetedPreview? {
        bubblePreview()
    }

    func contextMenuInteraction(_ interaction: UIContextMenuInteraction,
                                previewForDismissingMenuWithConfiguration configuration: UIContextMenuConfiguration) -> UITargetedPreview? {
        bubblePreview()
    }

    private func bubblePreview() -> UITargetedPreview {
        let parameters = UIPreviewParameters()
        parameters.visiblePath = UIBezierPath(roundedRect: bounds, cornerRadius: 18)
        return UITargetedPreview(view: self, parameters: parameters)
    }
}

/// The passive surface behind bubble content. Ending selection in UIKit's
/// ordinary touch delivery keeps mode exit synchronous without adding a
/// competing gesture recognizer or a transparent overlay.
private final class TranscriptBubbleMenuSurface: UIView {
    var endSelection: (() -> Void)?

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        endSelection?()
        super.touchesBegan(touches, with: event)
    }
}
