import UIKit

final class ComposerTextView: UITextView {
    static weak var focusedInstance: ComposerTextView?
    static let textLeadingInset: CGFloat = 7

    static func alignNoticeWithText(_ notice: UIStackView) {
        notice.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: textLeadingInset, bottom: 0, trailing: 0)
        notice.isLayoutMarginsRelativeArrangement = true
    }

    func applyComposerTextInsets() {
        let horizontal = Self.textLeadingInset - textContainer.lineFragmentPadding
        textContainerInset = UIEdgeInsets(top: 8, left: horizontal, bottom: 8, right: horizontal)
    }

    var submit: ((UIKeyModifierFlags) -> Bool)?
    var usesSendPreference = false
    var pasteAttachments: (() -> Bool)?
    var composerKeyInputs: (() -> [String])?
    var composerKey: ((String) -> Bool)?

    override var keyCommands: [UIKeyCommand]? {
        let inherited = super.keyCommands ?? []
        guard markedTextRange == nil, let inputs = composerKeyInputs?() else { return inherited }
        return inputs.map { input in
            let key = UIKeyCommand(input: input, modifierFlags: [], action: #selector(handleComposerKey))
            key.wantsPriorityOverSystemBehavior = true
            return key
        } + inherited
    }

    @objc private func handleComposerKey(_ sender: UIKeyCommand) {
        if markedTextRange == nil, let input = sender.input { _ = composerKey?(input) }
    }
    let placeholder = UILabel()
    private var taken = Set<UIPress>()

    override init(frame: CGRect, textContainer: NSTextContainer?) {
        super.init(frame: frame, textContainer: textContainer)
        placeholder.textColor = .placeholderText
        placeholder.font = .preferredFont(forTextStyle: .body)
        placeholder.adjustsFontForContentSizeCategory = true
        placeholder.translatesAutoresizingMaskIntoConstraints = false
        addSubview(placeholder)
        NSLayoutConstraint.activate([
            placeholder.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Self.textLeadingInset),
            placeholder.topAnchor.constraint(equalTo: topAnchor, constant: 8),
        ])
    }
    required init?(coder: NSCoder) { fatalError() }

    func updatePlaceholder() { placeholder.isHidden = !text.isEmpty }

    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        if action == #selector(paste(_:)), pasteAttachments != nil, UIPasteboard.general.hasImages { return true }
        return super.canPerformAction(action, withSender: sender)
    }

    override func paste(_ sender: Any?) {
        if pasteAttachments?() != true { super.paste(sender) }
    }
    @discardableResult
    override func becomeFirstResponder() -> Bool {
        let became = super.becomeFirstResponder()
        if became { Self.focusedInstance = self }
        return became
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var rest = presses
        for press in presses {
            guard let key = press.key, key.keyCode == .keyboardReturnOrEnter || key.keyCode == .keypadEnter else { continue }
            if handleReturn(key.modifierFlags) { taken.insert(press); rest.remove(press) }
        }
        if !rest.isEmpty { super.pressesBegan(rest, with: event) }
    }
    func handleReturn(_ flags: UIKeyModifierFlags) -> Bool {
        let modifiers = flags.intersection([.shift, .command, .alternate, .control])
        guard markedTextRange == nil, !modifiers.contains(.shift) else { return false }
        if modifiers.isEmpty, composerKey?("\r") == true { return true }
        if usesSendPreference { return submit?(modifiers) == true }
        return submit?(modifiers) == true || modifiers.isEmpty
    }
    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let rest = presses.subtracting(taken)
        taken.subtract(presses)
        if !rest.isEmpty { super.pressesEnded(rest, with: event) }
    }
    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let rest = presses.subtracting(taken)
        taken.subtract(presses)
        if !rest.isEmpty { super.pressesCancelled(rest, with: event) }
    }
}
