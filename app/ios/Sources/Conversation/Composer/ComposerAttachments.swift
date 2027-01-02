import PhotosUI
import UIKit
import UniformTypeIdentifiers

@MainActor
final class ComposerAttachments: NSObject, PHPickerViewControllerDelegate, UIDocumentPickerDelegate, UIDropInteractionDelegate {
    let button = UIButton(type: .system)
    let strip: ComposerAttachmentStrip
    private let model: ConversationModel
    private(set) var enabled = false

    init(model: ConversationModel) {
        self.model = model
        strip = ComposerAttachmentStrip(model: model)
        super.init()
        ComposerControlStyle.apply(to: button)
        button.configuration?.image = UIImage(systemName: "paperclip")
        button.showsMenuAsPrimaryAction = true
        button.isEnabled = false
        button.accessibilityLabel = L10n.text("添加附件")
        button.menu = UIMenu(children: [UIDeferredMenuElement.uncached { [weak self] complete in
            complete([
                UIAction(title: L10n.text("照片"), image: UIImage(systemName: "photo.on.rectangle")) { _ in self?.choosePhotos() },
                UIAction(title: L10n.text("文件"), image: UIImage(systemName: "folder")) { _ in self?.chooseFiles() },
            ])
        }])
    }

    func refresh(connected: Bool = true) {
        let conversationUsable = model.loading || model.isNew || model.snapshot != nil
        let enabled = connected && conversationUsable && !model.composer.continuedByParent && !model.composer.switchingInput
            && !model.composer.discardingDraft && model.peer != "preview"
        if self.enabled != enabled {
            self.enabled = enabled
            button.isEnabled = enabled
        }
        strip.apply(model.composer.inputAttachments, imports: model.composer.attachmentImports)
    }

    func pasteImages() -> Bool {
        guard enabled, UIPasteboard.general.hasImages else { return false }
        importProviders(UIPasteboard.general.itemProviders, imagesOnly: true)
        return true
    }

    private func choosePhotos() {
        var configuration = PHPickerConfiguration()
        configuration.filter = .images
        configuration.selectionLimit = 6
        configuration.preferredAssetRepresentationMode = .current
        let picker = PHPickerViewController(configuration: configuration)
        picker.delegate = self
        button.attachmentPresenter?.present(picker, animated: true)
    }

    private func chooseFiles() {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
        picker.allowsMultipleSelection = true
        picker.delegate = self
        button.attachmentPresenter?.present(picker, animated: true)
    }

    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: true)
        importProviders(results.map(\.itemProvider), imagesOnly: true)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        for url in urls {
            model.composer.importAttachment(name: url.lastPathComponent) {
                try await Task.detached(priority: .userInitiated) { try Self.readFile(url) }.value
            }
        }
    }

    func dropInteraction(_ interaction: UIDropInteraction, canHandle session: any UIDropSession) -> Bool {
        enabled && session.items.contains { Self.accepts($0.itemProvider) }
    }

    func dropInteraction(_ interaction: UIDropInteraction, sessionDidUpdate session: any UIDropSession) -> UIDropProposal {
        UIDropProposal(operation: enabled ? .copy : .cancel)
    }

    func dropInteraction(_ interaction: UIDropInteraction, performDrop session: any UIDropSession) {
        guard enabled else { return }
        importProviders(session.items.map(\.itemProvider), imagesOnly: false)
    }

    private static func accepts(_ provider: NSItemProvider) -> Bool {
        provider.hasItemConformingToTypeIdentifier(UTType.image.identifier) ||
            provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier)
    }

    private func importProviders(_ providers: [NSItemProvider], imagesOnly: Bool) {
        for provider in providers {
            let name = provider.suggestedName
            if !imagesOnly, provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
                model.composer.importAttachment(name: name ?? L10n.text("文件")) {
                    let url: URL = try await withCheckedThrowingContinuation { continuation in
                        provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, error in
                            let url = (item as? URL) ?? (item as? Data).flatMap { URL(dataRepresentation: $0, relativeTo: nil) }
                            guard let url, url.isFileURL else {
                                continuation.resume(throwing: error ?? MobileError.rejected(L10n.text("无法读取拖入的文件")))
                                return
                            }
                            continuation.resume(returning: url)
                        }
                    }
                    return try await Task.detached(priority: .userInitiated) { try Self.readFile(url) }.value
                }
            } else if let type = provider.registeredTypeIdentifiers.compactMap({ UTType($0) }).first(where: { $0.conforms(to: .image) }) {
                let ext = type.preferredFilenameExtension ?? "jpg"
                let stem = name ?? L10n.text("图片-{value}", UUID().uuidString.prefix(8))
                let fileName = URL(fileURLWithPath: stem).pathExtension.isEmpty ? "\(stem).\(ext)" : stem
                model.composer.importAttachment(name: fileName) {
                    try await withCheckedThrowingContinuation { continuation in
                        provider.loadDataRepresentation(forTypeIdentifier: type.identifier) { data, error in
                            if let data { continuation.resume(returning: .content(fileName, data)) }
                            else { continuation.resume(throwing: error ?? MobileError.rejected(L10n.text("无法读取图片"))) }
                        }
                    }
                }
            }
        }
    }

    private nonisolated static func readFile(_ url: URL) throws -> ComposerAttachmentImport.Payload {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        if let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, UInt64(size) > composerAttachmentByteLimit() {
            return .oversized(url.lastPathComponent, UInt64(size))
        }
        return .content(url.lastPathComponent, try Data(contentsOf: url, options: .mappedIfSafe))
    }
}

@MainActor
final class ComposerAttachmentStrip: UICollectionView, UICollectionViewDelegate {
    private struct Display: Equatable {
        let name: String
        let bytes: UInt64
        let issue: String?
        var phase: ComposerAttachmentImport.Phase? = nil

        var status: String? {
            if issue != nil { return L10n.text("无法交付") }
            return switch phase {
            case .reading: L10n.text("正在读取…")
            case .uploading: L10n.text("正在上传…")
            case .failed: L10n.text("失败，轻点重试")
            case nil: nil
            }
        }

        var isImage: Bool { UTType(filenameExtension: URL(fileURLWithPath: name).pathExtension)?.conforms(to: .image) == true }
    }

    private let model: ConversationModel
    private var source: UICollectionViewDiffableDataSource<Int, String>!
    private var displays: [String: Display] = [:]
    private var order: [String] = []
    private var previewing = false

    private var inlineHeight: NSLayoutConstraint!
    private var vertical = false

    private static func attachmentLayout(vertical: Bool) -> UICollectionViewLayout {
        let width: NSCollectionLayoutDimension = vertical ? .fractionalWidth(1) : .absolute(210)
        let size = NSCollectionLayoutSize(widthDimension: width, heightDimension: .absolute(46))
        let group = NSCollectionLayoutGroup.horizontal(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
        let section = NSCollectionLayoutSection(group: group)
        section.interGroupSpacing = 6
        let configuration = UICollectionViewCompositionalLayoutConfiguration()
        configuration.scrollDirection = vertical ? .vertical : .horizontal
        return UICollectionViewCompositionalLayout(section: section, configuration: configuration)
    }

    func setVertical(_ value: Bool) {
        guard vertical != value else { return }
        vertical = value
        inlineHeight.isActive = !value
        setCollectionViewLayout(Self.attachmentLayout(vertical: value), animated: false)
    }

    init(model: ConversationModel) {
        self.model = model
        super.init(frame: .zero, collectionViewLayout: Self.attachmentLayout(vertical: false))
        backgroundColor = .clear
        showsHorizontalScrollIndicator = false
        delegate = self
        isHidden = true
        inlineHeight = heightAnchor.constraint(equalToConstant: 46)
        inlineHeight.priority = .defaultHigh
        inlineHeight.isActive = true

        let registration = UICollectionView.CellRegistration<ComposerAttachmentCell, String> { [weak self] cell, _, id in
            guard let self, let display = displays[id] else { return }
            cell.configure(name: display.name, isImage: display.isImage, status: display.status,
                           issue: display.issue ?? display.phase?.issue) { [weak model] in model?.composer.removeInputAttachment(id) }
            if display.phase == nil, display.issue == nil, display.isImage, display.bytes <= 1_500_000 {
                cell.loadThumbnail { [weak self] in
                    guard let self, let data = try? await content(id) else { return nil }
                    return await Task.detached(priority: .utility) { AttachmentThumbnail.image(data) }.value
                }
            }
        }
        source = UICollectionViewDiffableDataSource(collectionView: self) { view, path, id in
            view.dequeueConfiguredReusableCell(using: registration, for: path, item: id)
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    func apply(_ attachments: [ComposerAttachment], imports: [ComposerAttachmentImport]) {
        var next = Dictionary(uniqueKeysWithValues: attachments.map { ($0.id, Display(name: $0.name, bytes: $0.bytes, issue: $0.deliveryIssue.map(L10n.diagnostic))) })
        for item in imports { next[item.id] = Display(name: item.name, bytes: 0, issue: nil, phase: item.phase) }
        let ids = attachments.map(\.id) + imports.map(\.id)
        guard ids != order || next != displays else { return }
        var snapshot = NSDiffableDataSourceSnapshot<Int, String>()
        snapshot.appendSections([0])
        snapshot.appendItems(ids)
        snapshot.reconfigureItems(ids.filter { displays[$0] != nil && displays[$0] != next[$0] })
        order = ids
        displays = next
        isHidden = ids.isEmpty
        source.apply(snapshot, animatingDifferences: false)
    }

    private func content(_ id: String) async throws -> Data {
        let cacheKey = "composer|\(model.peer)|\(id)"
        if let cached = AttachmentContentCache.get(cacheKey) { return cached }
        let data = try await model.client.application(model.peer, operation: .conversationRead) {
            try $0.readComposerAttachment(attachmentId: id).bytes
        }
        AttachmentContentCache.set(data, for: cacheKey)
        return data
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        deselectItem(at: indexPath, animated: false)
        guard !previewing, let id = source.itemIdentifier(for: indexPath), let display = displays[id] else { return }
        if display.phase?.issue != nil { model.composer.retryAttachment(id); return }
        guard display.phase == nil, display.issue == nil else { return }
        previewing = true
        Task { [weak self] in
            guard let self else { return }
            defer { previewing = false }
            let work = await ProblemStore.shared.begin()
            do {
                let preview = try await AttachmentPreviewController.make(name: display.name, data: content(id))
                ProblemStore.shared.recover(key: "draft-attachment:" + id, origin: .conversation(model.target), work: work)
                if window != nil { attachmentPresenter?.present(preview, animated: true) }
            } catch { model.report(error, source: L10n.text("打开附件“{value}”", display.name), work: work, key: "draft-attachment:" + id) }
        }
    }
}

private final class ComposerAttachmentCell: UICollectionViewCell {
    private let preview = UIImageView()
    private let title = UILabel()
    private let status = UILabel()
    private let remove = UIButton(type: .system)
    private var removeAttachment: (() -> Void)?
    private var thumbnail: Task<Void, Never>?

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentView.backgroundColor = .secondarySystemFill
        contentView.layer.cornerRadius = 8
        preview.contentMode = .scaleAspectFill
        preview.clipsToBounds = true
        preview.layer.cornerRadius = 4
        preview.tintColor = .secondaryLabel
        title.font = .preferredFont(forTextStyle: .footnote)
        title.lineBreakMode = .byTruncatingMiddle
        title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        remove.setImage(UIImage(systemName: "xmark.circle.fill"), for: .normal)
        remove.isPointerInteractionEnabled = true
        remove.addAction(UIAction { [weak self] _ in self?.removeAttachment?() }, for: .touchUpInside)
        status.font = .preferredFont(forTextStyle: .caption2)
        status.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let labels = UIStackView(arrangedSubviews: [title, status])
        labels.axis = .vertical
        let stack = UIStackView(arrangedSubviews: [preview, labels, remove])
        stack.alignment = .center
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 6),
            stack.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -6),
            stack.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            preview.widthAnchor.constraint(equalToConstant: 32),
            preview.heightAnchor.constraint(equalTo: preview.widthAnchor),
            remove.widthAnchor.constraint(equalToConstant: 34),
            remove.heightAnchor.constraint(equalToConstant: 40),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(name: String, isImage: Bool, status: String?, issue: String?, remove: @escaping () -> Void) {
        thumbnail?.cancel()
        self.status.text = status
        self.status.isHidden = status == nil
        self.status.textColor = issue == nil ? .secondaryLabel : .systemRed
        preview.image = UIImage(systemName: issue != nil ? "exclamationmark.triangle" : isImage ? "photo" : "doc")
        preview.tintColor = issue != nil ? .systemRed : .secondaryLabel
        title.accessibilityValue = issue
        title.text = name
        self.remove.accessibilityLabel = L10n.text("移除附件 {value}", name)
        removeAttachment = remove
    }

    func loadThumbnail(_ load: @escaping () async -> UIImage?) {
        thumbnail = Task { [weak self] in
            let result = await load()
            if !Task.isCancelled, let result { self?.preview.image = result }
        }
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        thumbnail?.cancel()
    }

    deinit { thumbnail?.cancel() }
}
