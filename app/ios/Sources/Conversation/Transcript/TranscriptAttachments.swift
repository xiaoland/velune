import ImageIO
import QuickLook
import SwiftUI
import UIKit

/// Attachment content read from its device, kept for a while so a thumbnail
/// and a later preview of the same attachment read it once.
@MainActor enum AttachmentContentCache {
    private static let cache: NSCache<NSString, NSData> = {
        let cache = NSCache<NSString, NSData>()
        cache.totalCostLimit = 64 << 20
        return cache
    }()
    static func get(_ key: String) -> Data? { cache.object(forKey: key as NSString) as Data? }
    static func set(_ data: Data, for key: String) { cache.setObject(data as NSData, forKey: key as NSString, cost: data.count) }
}

extension ConversationModel {
    /// An attachment of a delivered message: inline image data directly,
    /// everything else read from the device that holds the conversation.
    func attachmentContent(_ message: DeliveredMessage, index: Int) async throws -> Data {
        guard let snapshot else { throw MobileError.missingConversation }
        let runtime = snapshot.contextRuntimeId, conversation = snapshot.conversation.id
        if message.blocks.indices.contains(index), case .image(_, .data(.inline(let text))) = message.blocks[index],
           let data = await Task.detached(priority: .utility, operation: {
               Data(base64Encoded: text, options: .ignoreUnknownCharacters)
           }).value, !data.isEmpty {
            return data
        }
        let key = [peer, runtime, conversation, message.id, String(message.stamp), String(index)].joined(separator: "|")
        if let cached = AttachmentContentCache.get(key) { return cached }
        let file = try await openTranscriptFile(message, source: .attachment(blockIndex: UInt32(index)))
        let url = URL(fileURLWithPath: file.path)
        let data = try await Task.detached(priority: .utility) { try Data(contentsOf: url, options: .mappedIfSafe) }.value
        AttachmentContentCache.set(data, for: key)
        return data
    }
}

extension DeliveredMessage {
    /// The name the attachment at block `index` is shown and saved under: its
    /// file name, else an image numbered among the message's images.
    func attachmentDisplayName(_ index: Int) -> String {
        guard blocks.indices.contains(index) else { return L10n.text("附件") }
        switch blocks[index] {
        case .file(let path, _):
            return URL(fileURLWithPath: path).lastPathComponent.nonEmpty ?? L10n.text("附件")
        case .image(let mediaType, let source):
            if case .path(let path) = source, let name = URL(fileURLWithPath: path).lastPathComponent.nonEmpty { return name }
            let images = blocks.filter { if case .image = $0 { true } else { false } }.count
            let ordinal = blocks[..<index].filter { if case .image = $0 { true } else { false } }.count + 1
            return (images > 1 ? L10n.text("图片 {value}", ordinal) : L10n.text("图片")) + "." + imageExtension(mediaType)
        default:
            return L10n.text("附件")
        }
    }
}

extension DeliveredBlock {
    /// Where the attachment lives on its device, when it is a file there.
    var attachmentPath: String? {
        switch self {
        case .file(let path, _), .image(_, .path(let path)): path
        default: nil
        }
    }
}

/// An attachment in a message, as on the Mac: a thumbnail or file icon with
/// its name. Tapping reads it from its device and opens Quick Look, which
/// saves to Files or Photos and shares it.
struct AttachmentChip: View {
    let message: DeliveredMessage
    let block: DeliveredBlock
    @ObservedObject var model: ConversationModel
    @State private var thumbnail: UIImage?
    @State private var preview: URL?
    @State private var opening = false

    /// Thumbnails are read without asking only when small: a large image is
    /// read when opened.
    private static let automaticThumbnailBytes: UInt64 = 1_500_000

    let index: Int
    private var isImage: Bool { if case .image = block { true } else { false } }
    private var name: String { message.attachmentDisplayName(index) }
    private var size: UInt64? {
        if case .file(_, let bytes?) = block { return bytes }
        // Image data the device holds back carries its (base64) length.
        if case .image(_, .data(.deferred(let bytes))) = block { return bytes * 3 / 4 }
        return nil
    }

    var body: some View {
        Button { Task { await open() } } label: {
            HStack(spacing: 10) {
                ZStack {
                    RoundedRectangle(cornerRadius: 6, style: .continuous).fill(Color(.tertiarySystemFill))
                    if let thumbnail {
                        Image(uiImage: thumbnail).resizable().scaledToFill()
                    } else {
                        Image(systemName: isImage ? "photo" : "doc").foregroundStyle(.secondary)
                    }
                    if opening { ProgressView().controlSize(.small) }
                }
                .frame(width: 44, height: 44).clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                VStack(alignment: .leading, spacing: 2) {
                    Text(name).lineLimit(1).truncationMode(.middle)
                    if let size { Text(ByteCountFormatter.string(fromByteCount: Int64(size), countStyle: .file)).font(.caption).foregroundStyle(.secondary) }
                }
                .frame(maxWidth: 220, alignment: .leading)
            }
            .padding(6).padding(.trailing, 6)
            .background(Color(.quaternarySystemFill), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .contentShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        }
        .buttonStyle(.plain)
        .disabled(opening)
        .hoverEffect(.highlight)
        .accessibilityLabel(L10n.text("打开附件 {value}", name))
        .help(block.attachmentPath ?? name)
        .contextMenu {
            Button(L10n.text("预览"), systemImage: "eye") { Task { await open() } }
            if isImage {
                Button(L10n.text("拷贝图片"), systemImage: "doc.on.doc") { Task { await copyImage() } }
            }
            if let path = block.attachmentPath {
                Button(L10n.text("拷贝路径"), systemImage: "link") { UIPasteboard.general.string = path }
            }
        }
        .quickLookPreview($preview)
        .task(id: "\(message.id)|\(message.stamp)") { await loadThumbnail() }
    }

    private func loadThumbnail() async {
        guard isImage, thumbnail == nil else { return }
        let inline: Bool = if case .image(_, .data(.inline)) = block { true } else { false }
        guard inline || (size ?? .max) <= Self.automaticThumbnailBytes else { return }
        guard let data = try? await model.attachmentContent(message, index: index) else { return }
        thumbnail = await Task.detached(priority: .utility) { AttachmentThumbnail.image(data) }.value
    }

    private func open() async {
        guard !opening else { return }
        opening = true
        defer { opening = false }
        do {
            let data = try await model.attachmentContent(message, index: index)
            let directory = FileManager.default.temporaryDirectory
                .appendingPathComponent("attachments", isDirectory: true)
                .appendingPathComponent("\(message.id.filter { $0.isLetter || $0.isNumber || $0 == "-" })-\(message.stamp)-\(index)", isDirectory: true)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let url = directory.appendingPathComponent(name.replacingOccurrences(of: "/", with: "-"))
            try data.write(to: url, options: .atomic)
            if isImage, thumbnail == nil { thumbnail = await Task.detached(priority: .utility) { AttachmentThumbnail.image(data) }.value }
            preview = url
        } catch {
            model.failure = L10n.text("无法打开附件“{0}”：{1}", name, mobileError(error))
        }
    }

    private func copyImage() async {
        do {
            let data = try await model.attachmentContent(message, index: index)
            guard let image = UIImage(data: data) else { throw MobileError.rejected(L10n.text("图片数据无法解码")) }
            UIPasteboard.general.image = image
        } catch {
            model.failure = L10n.text("无法拷贝图片“{0}”：{1}", name, mobileError(error))
        }
    }


}

/// A UIKit attachment control embedded in the existing hosted transcript row.
struct UIKitTranscriptAttachment: UIViewRepresentable {
    let model: ConversationModel
    let message: DeliveredMessage
    let index: Int

    func makeUIView(context: Context) -> TranscriptAttachmentButton { TranscriptAttachmentButton() }

    func updateUIView(_ button: TranscriptAttachmentButton, context: Context) {
        button.configure(model: model, message: message, index: index)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: TranscriptAttachmentButton, context: Context) -> CGSize? {
        let ideal = uiView.intrinsicContentSize
        return CGSize(width: min(250, proposal.width ?? ideal.width, ideal.width), height: max(44, ideal.height))
    }
}

@MainActor
final class TranscriptAttachmentButton: UIButton {
    private struct Identity: Equatable {
        let peer: String
        let message: String
        let stamp: UInt64
        let index: Int
    }

    private var identity: Identity?
    private weak var model: ConversationModel?
    private var message: DeliveredMessage?
    private var index = 0
    private var name = ""
    private var isImage = false
    private var path: String?
    private var thumbnail: UIImage?
    private var size: UInt64?
    private var thumbnailTask: Task<Void, Never>?
    private var opening = false

    init() {
        super.init(frame: .zero)
        isPointerInteractionEnabled = true
        isContextMenuInteractionEnabled = true
        addAction(UIAction { [weak self] _ in self?.open() }, for: .touchUpInside)
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(model: ConversationModel, message: DeliveredMessage, index: Int) {
        let next = Identity(peer: model.peer, message: message.id, stamp: message.stamp, index: index)
        guard identity != next, message.blocks.indices.contains(index) else { return }
        identity = next
        self.model = model
        self.message = message
        self.index = index
        let block = message.blocks[index]
        name = message.attachmentDisplayName(index)
        path = block.attachmentPath
        isImage = if case .image = block { true } else { false }
        size = switch block {
        case .file(_, let bytes): bytes
        case .image(_, .data(.deferred(let bytes))): bytes * 3 / 4
        default: nil
        }
        thumbnailTask?.cancel()
        thumbnail = nil
        opening = false
        accessibilityLabel = L10n.text("打开附件 {value}", name)
        render()
        let inline = if case .image(_, .data(.inline)) = block { true } else { false }
        guard isImage, inline || (size ?? .max) <= 1_500_000 else { return }
        thumbnailTask = Task { [weak self] in
            guard let data = try? await model.attachmentContent(message, index: index), !Task.isCancelled else { return }
            let image = await Task.detached(priority: .utility) { AttachmentThumbnail.image(data) }.value
            guard let self, !Task.isCancelled, identity == next else { return }
            thumbnail = image
            render()
        }
    }

    private func render() {
        var style = UIButton.Configuration.gray()
        style.title = name
        style.subtitle = size.map { ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) }
        style.titleLineBreakMode = .byTruncatingMiddle
        style.image = thumbnail.map { image in
            UIGraphicsImageRenderer(size: CGSize(width: 40, height: 40)).image { _ in
                let scale = min(40 / image.size.width, 40 / image.size.height)
                let size = CGSize(width: image.size.width * scale, height: image.size.height * scale)
                image.draw(in: CGRect(x: (40 - size.width) / 2, y: (40 - size.height) / 2, width: size.width, height: size.height))
            }.withRenderingMode(.alwaysOriginal)
        } ?? UIImage(systemName: isImage ? "photo" : "doc")
        style.imagePadding = 8
        style.showsActivityIndicator = opening
        configuration = style
    }

    private func open() {
        guard !opening, let model, let message, let identity else { return }
        opening = true
        render()
        let (index, name) = (index, name)
        Task { [weak self] in
            let work = await ProblemStore.shared.begin()
            do {
                let data = try await model.attachmentContent(message, index: index)
                let preview = try await AttachmentPreviewController.make(name: name, data: data)
                ProblemStore.shared.recover(key: "open-attachment:\(message.id):\(index)", origin: .conversation(model.target), work: work)
                guard let self, self.identity == identity, window != nil else { return }
                opening = false
                render()
                attachmentPresenter?.present(preview, animated: true)
            } catch {
                if let self, self.identity == identity {
                    opening = false
                    render()
                }
                model.report(error, source: L10n.text("打开附件“{value}”", name), work: work, key: "open-attachment:\(message.id):\(index)")
            }
        }
    }

    private func copyImage() {
        guard let model, let message else { return }
        let (index, name) = (index, name)
        Task {
            let work = await ProblemStore.shared.begin()
            do {
                let data = try await model.attachmentContent(message, index: index)
                guard let image = UIImage(data: data) else { throw MobileError.rejected(L10n.text("图片数据无法解码")) }
                UIPasteboard.general.image = image
                ProblemStore.shared.recover(key: "copy-image:\(message.id):\(index)", origin: .conversation(model.target), work: work)
            } catch { model.report(error, source: L10n.text("拷贝图片“{value}”", name), work: work, key: "copy-image:\(message.id):\(index)") }
        }
    }

    override func contextMenuInteraction(_ interaction: UIContextMenuInteraction,
                                configurationForMenuAtLocation location: CGPoint) -> UIContextMenuConfiguration? {
        let name = name
        let thumbnail = thumbnail
        let symbol = isImage ? "photo" : "doc"
        return UIContextMenuConfiguration(identifier: nil, previewProvider: {
            let content = UIViewController()
            content.preferredContentSize = CGSize(width: 260, height: 160)
            var configuration = UIContentUnavailableConfiguration.empty()
            configuration.text = name
            configuration.image = thumbnail ?? UIImage(systemName: symbol)
            content.view = UIContentUnavailableView(configuration: configuration)
            return content
        }) { [weak self] _ in
            guard let self else { return nil }
            var actions = [UIAction(title: L10n.text("预览"), image: UIImage(systemName: "eye")) { [weak self] _ in self?.open() }]
            if isImage {
                actions.append(UIAction(title: L10n.text("拷贝图片"), image: UIImage(systemName: "doc.on.doc")) { [weak self] _ in self?.copyImage() })
            }
            if let path {
                actions.append(UIAction(title: L10n.text("拷贝路径"), image: UIImage(systemName: "link")) { _ in UIPasteboard.general.string = path })
            }
            return UIMenu(children: actions)
        }
    }

    deinit { thumbnailTask?.cancel() }
}
