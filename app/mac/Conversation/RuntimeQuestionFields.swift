import AppKit
import VeluneBindings

func runtimeOptionTitle(_ label: String, at index: Int) -> String {
    index < 9 ? "\(index + 1)  \(label)" : label
}

@MainActor final class RuntimeQuestionFields: NSStackView, NSTextFieldDelegate, NSTextViewDelegate {
    private let question: InteractionQuestion
    private let draft: RuntimeInteractionDraft
    private let readOnly: Bool
    private let changed: () -> Void
    private let submit: () -> Void
    private var choices: [(button: ConversationActionButton, height: NSLayoutConstraint)] = []
    private var measuredWidth: CGFloat = 0
    private var other: ConversationActionButton?
    private var textField: NSTextField?
    private var multiline: NSTextView?
    var answerControl: NSView? {
        if let textField, textField.isEnabled { return textField }
        if let multiline, multiline.isEditable { return multiline }
        return nil
    }

    init(question: InteractionQuestion, draft: RuntimeInteractionDraft, readOnly: Bool,
         changed: @escaping () -> Void, submit: @escaping () -> Void) {
        self.question = question
        self.draft = draft
        self.readOnly = readOnly
        self.changed = changed
        self.submit = submit
        super.init(frame: .zero)
        orientation = .vertical
        alignment = .leading
        spacing = 7 * AppearancePreferences.shared.values.spacingScale

        if readOnly { addLabel(L10n.text("请回到父会话回答这个问题。"), secondary: true) }
        addLabel(question.text, heading: true)
        if readOnly {
            for option in question.options { addLabel(option.displayLabel, secondary: true) }
            if let text = question.defaultText, !text.isEmpty {
                addLabel(question.secret ? L10n.text("默认回答已隐藏") : text, secondary: question.secret)
            }
        } else if question.options.isEmpty {
            if question.multiline && !question.secret { addMultilineAnswer() }
            else { addTextAnswer(placeholder: L10n.text("回答")) }
        } else {
            for (index, option) in question.options.enumerated() {
                let button = ConversationActionButton(runtimeOptionTitle(option.displayLabel, at: index)) { [weak self] in
                    _ = self?.choose(at: index)
                }
                addChoice(button)
                button.toolTip = option.displayLabel
                let height = button.heightAnchor.constraint(greaterThanOrEqualToConstant: 18)
                height.isActive = true
                choices.append((button, height))
            }
            if question.allowOther {
                if !question.multiple {
                    let button = ConversationActionButton(L10n.text("其他回答")) { [weak self] in self?.chooseOther() }
                    addChoice(button)
                    other = button
                }
                addTextAnswer(placeholder: question.multiple ? L10n.text("补充回答（可选）") : L10n.text("输入其他回答"))
            }
        }
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private func addChoice(_ button: ConversationActionButton) {
        button.setButtonType(question.multiple ? .switch : .radio)
        button.font = AppearancePreferences.shared.values.uiFont(size: 12)
        button.lineBreakMode = .byWordWrapping
        button.cell?.wraps = true
        button.alignment = .left
        addFullWidth(button)
    }

    override func layout() {
        super.layout()
        if bounds.width > 30, bounds.width != measuredWidth {
            measuredWidth = bounds.width
            for (button, height) in choices {
                let titleHeight = (button.title as NSString).boundingRect(
                    with: NSSize(width: bounds.width - 28, height: CGFloat.greatestFiniteMagnitude),
                    options: [.usesLineFragmentOrigin, .usesFontLeading],
                    attributes: [.font: button.font ?? NSFont.systemFont(ofSize: 12)]
                ).height
                height.constant = max(18, ceil(titleHeight) + 4)
            }
        }
    }

    func apply(enabled: Bool) {
        let selected = draft.selectedOptions[question.id, default: []]
        let choseOther = draft.otherAnswers.contains(question.id)
        for (index, choice) in choices.enumerated() {
            let button = choice.button
            button.state = selected.contains(question.options[index].id) ? .on : .off
            button.isEnabled = enabled
        }
        other?.state = choseOther ? .on : .off
        other?.isEnabled = enabled
        let showText = question.options.isEmpty || question.multiple || choseOther
        let value = draft.values[question.id, default: ""]
        if let textField {
            textField.isEnabled = enabled && showText
            textField.alphaValue = showText ? 1 : 0
            textField.setAccessibilityElement(showText)
            if textField.currentEditor() == nil, textField.stringValue != value {
                textField.stringValue = value
            }
        }
        if let multiline {
            multiline.isEditable = enabled
            if window?.firstResponder !== multiline, multiline.string != value { multiline.string = value }
        }
    }

    @discardableResult func choose(at index: Int) -> Bool {
        guard choices.indices.contains(index), choices[index].button.isEnabled else { return false }
        let id = question.options[index].id
        if question.multiple {
            if draft.selectedOptions[question.id, default: []].contains(id) {
                draft.selectedOptions[question.id]?.remove(id)
            } else {
                draft.selectedOptions[question.id, default: []].insert(id)
            }
        } else {
            draft.selectedOptions[question.id] = [id]
            draft.otherAnswers.remove(question.id)
        }
        changed()
        return true
    }

    private func chooseOther() {
        draft.selectedOptions[question.id] = []
        draft.otherAnswers.insert(question.id)
        changed()
        if let textField, textField.isEnabled { window?.makeFirstResponder(textField) }
    }

    private func addLabel(_ title: String, heading: Bool = false, secondary: Bool = false) {
        let label = NSTextField(wrappingLabelWithString: title)
        label.font = AppearancePreferences.shared.values.uiFont(size: heading ? 14 : 12, weight: heading ? .semibold : .regular)
        label.isSelectable = !secondary
        if secondary { label.textColor = .secondaryLabelColor }
        addFullWidth(label)
    }

    private func addTextAnswer(placeholder: String) {
        let field: NSTextField = question.secret ? NSSecureTextField(frame: .zero) : NSTextField(frame: .zero)
        field.isEditable = true
        field.placeholderString = placeholder
        field.setAccessibilityLabel(question.text)
        field.setAccessibilityIdentifier("interaction-answer-\(question.id)")
        field.font = AppearancePreferences.shared.values.uiFont(size: 13)
        field.delegate = self
        textField = field
        addFullWidth(field)
    }

    private func addMultilineAnswer() {
        let scroll = NSTextView.scrollableTextView()
        scroll.borderType = .bezelBorder
        scroll.hasVerticalScroller = true
        guard let text = scroll.documentView as? NSTextView else { return }
        text.isRichText = false
        text.importsGraphics = false
        text.allowsUndo = true
        text.textContainerInset = NSSize(width: 4, height: 4)
        text.font = AppearancePreferences.shared.values.uiFont(size: 13)
        text.delegate = self
        text.setAccessibilityLabel(question.text)
        text.setAccessibilityIdentifier("interaction-answer-\(question.id)")
        multiline = text
        scroll.heightAnchor.constraint(equalToConstant: 68).isActive = true
        addFullWidth(scroll)
    }

    private func addFullWidth(_ field: NSView) {
        addArrangedSubview(field)
        field.widthAnchor.constraint(equalTo: widthAnchor).isActive = true
    }

    func controlTextDidChange(_ notification: Notification) {
        guard let field = notification.object as? NSTextField else { return }
        draft.values[question.id] = field.currentEditor()?.string ?? field.stringValue
        changed()
    }

    func textDidChange(_ notification: Notification) {
        guard let text = notification.object as? NSTextView else { return }
        draft.values[question.id] = text.string
        changed()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
        guard commandSelector == #selector(NSResponder.insertNewline(_:)), !textView.hasMarkedText() else { return false }
        submit()
        return true
    }
}
