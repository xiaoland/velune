import UIKit

/// One file of a skill. Text files are editable; anything else is shown and kept byte for byte.
final class LibrarySkillFileController: UIViewController, UITextViewDelegate {
    private let library: LibraryService
    private let key: LibraryEditKey
    private let fileID: UUID
    private let path = UITextField()
    private let executable = UISwitch()
    private let text = UITextView()

    init(library: LibraryService, key: LibraryEditKey, fileID: UUID) {
        self.library = library
        self.key = key
        self.fileID = fileID
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    private var file: LibrarySkillFile? { library.session(key)?.draft.skillFiles.first { $0.id == fileID } }

    private func modify(_ change: @escaping (inout LibrarySkillFile) -> Void) {
        library.update(key) { session in
            guard let index = session.draft.skillFiles.firstIndex(where: { $0.id == fileID }) else { return }
            change(&session.draft.skillFiles[index])
        }
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemGroupedBackground
        title = file?.path
        path.borderStyle = .roundedRect
        path.placeholder = L10n.text("相对路径")
        path.accessibilityLabel = L10n.text("文件路径")
        path.text = file?.path
        path.autocapitalizationType = .none
        path.autocorrectionType = .no
        path.font = .monospacedSystemFont(ofSize: 15, weight: .regular)
        path.addAction(UIAction { [weak self] _ in
            let value = self?.path.text ?? ""
            self?.modify { $0.path = value }
            self?.title = value
        }, for: .editingChanged)
        executable.isOn = file?.executable ?? false
        executable.addAction(UIAction { [weak self] _ in
            let value = self?.executable.isOn ?? false
            self?.modify { $0.executable = value }
        }, for: .valueChanged)
        let label = UILabel()
        label.text = L10n.text("可执行")
        let header = UIStackView(arrangedSubviews: [path, label, executable])
        header.spacing = 10
        header.alignment = .center
        text.font = .monospacedSystemFont(ofSize: 14, weight: .regular)
        text.autocorrectionType = .no
        text.autocapitalizationType = .none
        text.backgroundColor = .secondarySystemGroupedBackground
        text.layer.cornerRadius = 10
        text.textContainerInset = UIEdgeInsets(top: 12, left: 8, bottom: 12, right: 8)
        text.delegate = self
        text.accessibilityLabel = L10n.text("文件内容")
        if let file, let content = file.text {
            text.text = content
        } else if let file {
            text.text = L10n.text("二进制文件（{value} 字节）", file.bytes.count)
            text.isEditable = false
            text.textColor = .secondaryLabel
        }
        let stack = UIStackView(arrangedSubviews: [header, text])
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: safe.topAnchor, constant: 12), stack.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor, constant: -12),
            stack.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: 20), stack.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -20)
        ])
    }

    func textViewDidChange(_ textView: UITextView) {
        let value = textView.text ?? ""
        modify { $0.text = value }
    }
}
