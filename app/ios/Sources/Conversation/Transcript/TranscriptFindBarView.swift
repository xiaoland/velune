import Combine
import UIKit

@MainActor
final class TranscriptFindBarView: UIView, UITextFieldDelegate {
    private let model: ConversationModel
    private var find: TranscriptFind { model.find }
    private let field = FindField()
    private let count = UILabel()
    private let previous = UIButton(type: .system)
    private let nextButton = UIButton(type: .system)
    private var subscriptions = Set<AnyCancellable>()
    private var scheduled = false
    private var matches: [String] = []
    private var query = ""
    private var focusRequest = 0
    var updateHighlights: (([String], String?) -> Void)?

    init(model: ConversationModel) {
        self.model = model
        super.init(frame: .zero)
        backgroundColor = .secondarySystemBackground
        layer.cornerRadius = 12
        field.borderStyle = .roundedRect
        field.accessibilityIdentifier = "transcriptFind"
        field.returnKeyType = .search
        field.autocapitalizationType = .none
        field.autocorrectionType = .no
        field.clearButtonMode = .whileEditing
        field.delegate = self
        field.addAction(UIAction { [weak self] _ in
            guard let self, field.markedTextRange == nil else { return }
            find.query = field.text ?? ""
        }, for: .editingChanged)
        field.step = { [weak self] in self?.move($0) }
        field.close = { [weak self] in self?.find.shown = false }
        count.font = .monospacedDigitSystemFont(ofSize: UIFont.preferredFont(forTextStyle: .footnote).pointSize, weight: .regular)
        count.textColor = .secondaryLabel
        count.setContentCompressionResistancePriority(.required, for: .horizontal)

        configure(previous, symbol: "chevron.up", title: L10n.text("上一个匹配"), direction: -1)
        configure(nextButton, symbol: "chevron.down", title: L10n.text("下一个匹配"), direction: 1)
        let done = UIButton(type: .system)
        done.setTitle(L10n.text("完成"), for: .normal)
        done.setContentCompressionResistancePriority(.required, for: .horizontal)
        done.addAction(UIAction { [weak self] _ in self?.find.shown = false }, for: .touchUpInside)
        let stack = UIStackView(arrangedSubviews: [field, count, previous, nextButton, done])
        stack.alignment = .center
        stack.spacing = 8
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 10),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -10),
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
            done.heightAnchor.constraint(greaterThanOrEqualToConstant: 36),
        ])
        isHidden = true
        find.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscriptions)
        model.objectWillChange.sink { [weak self] _ in
            if self?.find.shown == true { self?.scheduleRefresh() }
        }.store(in: &subscriptions)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { refresh() }
    }

    private func configure(_ button: UIButton, symbol: String, title: String, direction: Int) {
        button.setImage(UIImage(systemName: symbol), for: .normal)
        button.accessibilityLabel = title
        button.isPointerInteractionEnabled = true
        button.widthAnchor.constraint(equalToConstant: 32).isActive = true
        button.addAction(UIAction { [weak self] _ in self?.move(direction) }, for: .touchUpInside)
    }

    private func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.refresh()
        }
    }

    private func refresh() {
        if !find.shown {
            guard !isHidden else { return }
            field.resignFirstResponder()
            isHidden = true
            updateHighlights?([], nil)
            return
        }
        let opening = isHidden
        isHidden = false
        if field.markedTextRange == nil, field.text != find.query { field.text = find.query }
        field.placeholder = model.hasOlderHistory ? L10n.text("在已加载消息中查找") : L10n.text("在会话中查找")
        let newQuery = query != find.query
        let values = find.matches(in: model)
        if newQuery {
            query = find.query
            if find.index != 0 { find.index = 0 }
        } else if values != matches {
            let selected = matches.indices.contains(find.index) ? matches[find.index] : nil
            let index = selected.flatMap { values.firstIndex(of: $0) } ?? 0
            if find.index != index { find.index = index }
        }
        matches = values
        renderMatches()
        if window != nil, focusRequest != find.focusRequest {
            focusRequest = find.focusRequest
            field.becomeFirstResponder()
        }
        if (opening || newQuery), let selected = selectedMatch { reveal(selected) }
    }

    private var selectedMatch: String? { matches.indices.contains(find.index) ? matches[find.index] : nil }

    private func renderMatches() {
        let emptyQuery = find.query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let title = emptyQuery ? "" : matches.isEmpty ? L10n.text("无结果") : "\(find.index + 1)/\(matches.count)"
        if count.text != title { count.text = title }
        previous.isEnabled = !matches.isEmpty
        nextButton.isEnabled = !matches.isEmpty
        updateHighlights?(matches, selectedMatch)
    }

    private func move(_ direction: Int) {
        guard !matches.isEmpty else { return }
        find.index = (min(find.index, matches.count - 1) + direction + matches.count) % matches.count
        renderMatches()
        if let selected = selectedMatch { reveal(selected) }
    }

    private func reveal(_ id: String) {
        find.openWork(for: id, in: model)
        model.jump(to: id)
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        if textField.markedTextRange == nil { move(1) }
        return false
    }
}

private final class FindField: UITextField {
    var step: ((Int) -> Void)?
    var close: (() -> Void)?

    override var keyCommands: [UIKeyCommand]? {
        guard markedTextRange == nil else { return super.keyCommands }
        let commands = [
            UIKeyCommand(input: UIKeyCommand.inputUpArrow, modifierFlags: [], action: #selector(backward)),
            UIKeyCommand(input: UIKeyCommand.inputDownArrow, modifierFlags: [], action: #selector(forward)),
            UIKeyCommand(input: "\r", modifierFlags: .shift, action: #selector(backward)),
            UIKeyCommand(input: "g", modifierFlags: .command, action: #selector(forward)),
            UIKeyCommand(input: "g", modifierFlags: [.command, .shift], action: #selector(backward)),
            UIKeyCommand(input: UIKeyCommand.inputEscape, modifierFlags: [], action: #selector(dismissFind)),
        ]
        for command in commands { command.wantsPriorityOverSystemBehavior = true }
        return (super.keyCommands ?? []) + commands
    }

    @objc private func forward() { step?(1) }
    @objc private func backward() { step?(-1) }
    @objc private func dismissFind() { close?() }
}
