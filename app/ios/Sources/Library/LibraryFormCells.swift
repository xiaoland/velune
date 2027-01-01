import UIKit

/// A titled single-line field. Edits go straight to the caller's draft; the cell never decides what is saved.
final class LibraryFieldCell: UITableViewCell, UITextFieldDelegate {
    static let reuse = "library.field"
    private let caption = UILabel()
    let field = UITextField()
    private var onChange: ((String) -> Void)?

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        selectionStyle = .none
        caption.font = .preferredFont(forTextStyle: .body)
        caption.adjustsFontForContentSizeCategory = true
        caption.setContentHuggingPriority(.required, for: .horizontal)
        caption.setContentCompressionResistancePriority(.required, for: .horizontal)
        field.font = .preferredFont(forTextStyle: .body)
        field.adjustsFontForContentSizeCategory = true
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.clearButtonMode = .whileEditing
        field.delegate = self
        field.addAction(UIAction { [weak self] _ in self?.onChange?(self?.field.text ?? "") }, for: .editingChanged)
        let stack = UIStackView(arrangedSubviews: [caption, field])
        stack.axis = .horizontal
        stack.spacing = 12
        stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(stack)
        let margins = contentView.layoutMarginsGuide
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: margins.leadingAnchor), stack.trailingAnchor.constraint(equalTo: margins.trailingAnchor),
            stack.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 4), stack.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -4),
            stack.heightAnchor.constraint(greaterThanOrEqualToConstant: 36), caption.widthAnchor.constraint(equalToConstant: 132)
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(title: String, text: String, placeholder: String?, monospaced: Bool = false, secure: Bool = false, enabled: Bool = true,
                   onChange: @escaping (String) -> Void) {
        caption.text = title
        field.accessibilityLabel = title
        if field.text != text { field.text = text }
        field.placeholder = placeholder
        field.isSecureTextEntry = secure
        field.isEnabled = enabled
        field.font = monospaced ? .monospacedSystemFont(ofSize: UIFont.preferredFont(forTextStyle: .body).pointSize, weight: .regular) : .preferredFont(forTextStyle: .body)
        self.onChange = onChange
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool { textField.resignFirstResponder() }
}

/// A multi-line editor that grows with its text.
final class LibraryTextCell: UITableViewCell, UITextViewDelegate {
    static let reuse = "library.text"
    let editor = UITextView()
    private var onChange: ((String) -> Void)?
    var onGrow: (() -> Void)?

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        selectionStyle = .none
        editor.isScrollEnabled = false
        editor.adjustsFontForContentSizeCategory = true
        editor.backgroundColor = .clear
        editor.autocorrectionType = .no
        editor.delegate = self
        editor.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(editor)
        let margins = contentView.layoutMarginsGuide
        NSLayoutConstraint.activate([
            editor.leadingAnchor.constraint(equalTo: margins.leadingAnchor, constant: -5), editor.trailingAnchor.constraint(equalTo: margins.trailingAnchor, constant: 5),
            editor.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 4), editor.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -4)
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    private var minimumHeight: NSLayoutConstraint?

    func configure(label: String, text: String, height: CGFloat, monospaced: Bool, onChange: @escaping (String) -> Void) {
        editor.accessibilityLabel = label
        if editor.text != text { editor.text = text }
        editor.font = monospaced ? .monospacedSystemFont(ofSize: UIFont.preferredFont(forTextStyle: .callout).pointSize, weight: .regular) : .preferredFont(forTextStyle: .body)
        editor.autocapitalizationType = monospaced ? .none : .sentences
        minimumHeight?.isActive = false
        minimumHeight = editor.heightAnchor.constraint(greaterThanOrEqualToConstant: height)
        minimumHeight?.isActive = true
        self.onChange = onChange
    }

    func textViewDidChange(_ textView: UITextView) {
        onChange?(textView.text)
        onGrow?()
    }
}

final class LibrarySegmentCell: UITableViewCell {
    static let reuse = "library.segment"
    private let caption = UILabel()
    private let control = UISegmentedControl()

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        selectionStyle = .none
        caption.font = .preferredFont(forTextStyle: .body)
        caption.adjustsFontForContentSizeCategory = true
        caption.setContentHuggingPriority(.required, for: .horizontal)
        let stack = UIStackView(arrangedSubviews: [caption, control])
        stack.spacing = 12
        stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(stack)
        let margins = contentView.layoutMarginsGuide
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: margins.leadingAnchor), stack.trailingAnchor.constraint(equalTo: margins.trailingAnchor),
            stack.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 6), stack.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -6),
            caption.widthAnchor.constraint(equalToConstant: 132)
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(title: String, options: [String], selected: Int, onChange: @escaping (Int) -> Void) {
        caption.text = title
        control.accessibilityLabel = title
        control.removeAllSegments()
        for (index, option) in options.enumerated() { control.insertSegment(withTitle: option, at: index, animated: false) }
        control.selectedSegmentIndex = selected
        control.removeTarget(nil, action: nil, for: .valueChanged)
        control.addAction(UIAction { [weak control] _ in onChange(control?.selectedSegmentIndex ?? 0) }, for: .valueChanged)
    }
}

/// An environment variable or header: a name and a value, the value hidden unless revealed.
final class LibraryPairCell: UITableViewCell, UITextFieldDelegate {
    static let reuse = "library.pair"
    private let name = UITextField()
    private let value = UITextField()
    private var onName: ((String) -> Void)?
    private var onValue: ((String) -> Void)?

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        selectionStyle = .none
        for field in [name, value] {
            field.font = .monospacedSystemFont(ofSize: UIFont.preferredFont(forTextStyle: .callout).pointSize, weight: .regular)
            field.autocorrectionType = .no
            field.autocapitalizationType = .none
            field.clearButtonMode = .whileEditing
            field.delegate = self
        }
        name.addAction(UIAction { [weak self] _ in self?.onName?(self?.name.text ?? "") }, for: .editingChanged)
        value.addAction(UIAction { [weak self] _ in self?.onValue?(self?.value.text ?? "") }, for: .editingChanged)
        let stack = UIStackView(arrangedSubviews: [name, value])
        stack.spacing = 12
        stack.distribution = .fillEqually
        stack.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(stack)
        let margins = contentView.layoutMarginsGuide
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: margins.leadingAnchor), stack.trailingAnchor.constraint(equalTo: margins.trailingAnchor),
            stack.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 4), stack.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -4),
            stack.heightAnchor.constraint(greaterThanOrEqualToConstant: 36)
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(key: String, value text: String, reveals: Bool, onKey: @escaping (String) -> Void, onValue: @escaping (String) -> Void) {
        name.placeholder = L10n.text("名称")
        name.accessibilityLabel = L10n.text("名称")
        value.placeholder = L10n.text("值")
        value.accessibilityLabel = L10n.text("值")
        if name.text != key { name.text = key }
        if value.text != text { value.text = text }
        value.isSecureTextEntry = !reveals
        self.onName = onKey
        self.onValue = onValue
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool { textField.resignFirstResponder() }
}
