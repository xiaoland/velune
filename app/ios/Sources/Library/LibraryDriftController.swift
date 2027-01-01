import UIKit

/// What overwriting an agent's native copy with the library's would change, file by file.
final class LibraryDriftController: UIViewController {
    enum Choice { case overwrite, unmanage, takeNative }

    private let library: LibraryService
    private let peer: String
    private let id: String
    private let runtimeID: String
    private let canTake: Bool
    private let choose: (Choice) -> Void
    private var files: [LibraryDiff]?
    private var failure: String?
    private var selected = 0
    private let fileButton = UIButton(type: .system)
    private let legend = UILabel()
    private let text = UITextView()
    private var reading: Task<Void, Never>?

    init(library: LibraryService, peer: String, id: String, name: String, runtimeID: String, runtimeName: String,
         canTake: Bool, choose: @escaping (Choice) -> Void) {
        self.library = library
        self.peer = peer
        self.id = id
        self.runtimeID = runtimeID
        self.canTake = canTake
        self.choose = choose
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("“{0}”在 {1} 中的改动", name, runtimeName)
    }

    required init?(coder: NSCoder) { fatalError() }
    deinit { reading?.cancel() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemGroupedBackground
        fileButton.showsMenuAsPrimaryAction = true
        fileButton.contentHorizontalAlignment = .leading
        legend.text = L10n.text("− 当前原生内容     + 覆盖后（资源库）")
        legend.font = .preferredFont(forTextStyle: .footnote)
        legend.textColor = .secondaryLabel
        legend.adjustsFontForContentSizeCategory = true
        text.isEditable = false
        text.alwaysBounceVertical = true
        text.backgroundColor = .secondarySystemGroupedBackground
        text.layer.cornerRadius = 10
        text.textContainerInset = UIEdgeInsets(top: 12, left: 8, bottom: 12, right: 8)
        text.accessibilityLabel = L10n.text("原生内容和资源库的差异")
        func button(_ title: String, _ choice: Choice, role: UIButton.Configuration = .bordered(), enabled: Bool = true) -> UIButton {
            var config = role
            config.title = title
            config.titleLineBreakMode = .byWordWrapping
            let control = UIButton(configuration: config, primaryAction: UIAction { [weak self] _ in self?.choose(choice) })
            control.isEnabled = enabled
            return control
        }
        let actions = UIStackView(arrangedSubviews: [
            button(L10n.text("保留原生内容并停止同步"), .unmanage),
            button(L10n.text("用原生内容更新资源库…"), .takeNative, enabled: canTake),
            button(L10n.text("用资源库覆盖"), .overwrite, role: .borderedProminent())])
        actions.spacing = 12
        actions.distribution = .fillEqually
        let stack = UIStackView(arrangedSubviews: [fileButton, legend, text, actions])
        stack.axis = .vertical
        stack.spacing = 10
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: safe.topAnchor, constant: 12), stack.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -12),
            stack.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: 20), stack.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -20)
        ])
        load()
        render()
    }

    private func load() {
        failure = nil
        reading = Task { [weak self] in
            guard let self else { return }
            do { self.files = try await self.library.drift(self.peer, runtime: self.runtimeID, id: self.id) }
            catch is CancellationError { return }
            catch { self.failure = mobileError(error) }
            self.render()
        }
    }

    private func render() {
        let paths = files?.map(\.path) ?? []
        fileButton.isHidden = paths.count < 2
        if paths.indices.contains(selected) {
            fileButton.setTitle(paths[selected], for: .normal)
            fileButton.menu = UIMenu(children: paths.enumerated().map { index, path in
                UIAction(title: path, state: index == selected ? .on : .off) { [weak self] _ in self?.selected = index; self?.render() }
            })
        }
        legend.isHidden = true
        guard let files else {
            text.attributedText = NSAttributedString(string: failure.map { L10n.text("无法读取资源差异") + "\n" + $0 } ?? L10n.text("正在读取差异…"),
                                                     attributes: [.font: UIFont.preferredFont(forTextStyle: .body), .foregroundColor: failure == nil ? UIColor.secondaryLabel : UIColor.systemRed])
            return
        }
        guard files.indices.contains(selected) else {
            text.attributedText = NSAttributedString(string: L10n.text("没有差异。"), attributes: [.font: UIFont.preferredFont(forTextStyle: .body), .foregroundColor: UIColor.secondaryLabel])
            return
        }
        let file = files[selected]
        if file.binary {
            text.attributedText = NSAttributedString(string: L10n.text("二进制文件，无法逐行比较。"), attributes: [.font: UIFont.preferredFont(forTextStyle: .body), .foregroundColor: UIColor.secondaryLabel])
            return
        }
        legend.isHidden = false
        let font = UIFont.monospacedSystemFont(ofSize: 13, weight: .regular)
        let result = NSMutableAttributedString()
        for line in LibraryTextDiff.lines(native: file.native, library: file.library) {
            let (prefix, color): (String, UIColor) = switch line.change {
            case .removed: ("−", .systemRed)
            case .added: ("+", .systemGreen)
            case .same: (" ", .label)
            }
            result.append(NSAttributedString(string: prefix + " " + line.text + "\n", attributes: [.font: font, .foregroundColor: color]))
        }
        text.attributedText = result
    }
}
