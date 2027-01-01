import Darwin
import Foundation
import VeluneBindings

@MainActor final class MessageEditAttachments {
    let urls: [URL]
    private let source: MessageEdit.Source
    private let editor: ComposerModel
    var onChange: () -> Void = {}
    private struct OriginalAttachment {
        let block: Int
        let inline: String?
        let deferred: Bool
        let previewPath: String?
    }
    private var originals: [URL: OriginalAttachment] = [:]
    private var loadingAttachments: Set<URL> = []
    private var attachmentFailures: [URL: String] = [:]
    private var started = false
    private var closed = false

    init(source: MessageEdit.Source, editor: ComposerModel, directory: URL) {
        self.source = source
        self.editor = editor
        var files: [URL] = []
        for (index, block) in source.message.blocks.enumerated() {
            let name: String
            var inline: String?
            var deferred = false
            var previewPath: String?
            switch block {
            case .file(let path, _), .image(_, .path(let path)):
                name = URL(fileURLWithPath: path).lastPathComponent
                if source.address.device.isPreview { previewPath = path }
            case .image(let mediaType, .data(let payload)):
                let suffix = Self.imageExtension(mediaType)
                name = L10n.text("原消息图片 {0}.{1}", index + 1, suffix)
                switch payload {
                case .inline(let value): inline = value
                case .deferred: deferred = true
                }
            default: continue
            }
            let url = directory.appendingPathComponent(String(index), isDirectory: true)
                .appendingPathComponent(name.isEmpty ? L10n.text("原附件") : name)
            files.append(url)
            originals[url] = OriginalAttachment(block: index, inline: inline, deferred: deferred, previewPath: previewPath)
        }
        urls = files
    }

    func start() {
        guard !started, !closed else { return }
        started = true
        for url in editor.attachments { retry(url) }
    }

    func close() {
        closed = true
        loadingAttachments.removeAll()
    }

    private static func imageExtension(_ mediaType: String?) -> String {
        switch mediaType?.lowercased() {
        case "image/jpeg": "jpg"
        case "image/gif": "gif"
        case "image/webp": "webp"
        case "image/bmp": "bmp"
        case "image/heic", "image/heif": "heic"
        case "image/avif": "avif"
        case "image/tiff": "tiff"
        default: "png"
        }
    }
    func retry(_ url: URL) {
        guard !closed, editor.attachments.contains(url),
              let original = originals[url], !loadingAttachments.contains(url) else { return }
        loadingAttachments.insert(url)
        attachmentFailures[url] = nil
        onChange()
        let transport = source.address.device.transport
        let runtimeID = source.contextRuntimeID
        let conversationID = source.address.conversationID
        let messageID = source.message.id
        let messageStamp = source.message.stamp
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let result: Result<Data, Error> = Result {
                if let path = original.previewPath { return try Data(contentsOf: URL(fileURLWithPath: path)) }
                var inline = original.inline
                if inline == nil {
                    guard let transport else {
                        throw TransportError.rejected(L10n.text("原会话连接不可用"))
                    }
                    if original.deferred {
                        let messages = try transport.messagePayloads(runtimeID: runtimeID, conversationID: conversationID, messageIDs: [messageID])
                        guard let message = messages.first(where: { $0.id == messageID }), message.stamp == messageStamp else {
                            throw TransportError.rejected(L10n.text("原消息已有更新，请重新打开编辑"))
                        }
                        if message.blocks.indices.contains(original.block),
                           case .image(_, .data(.inline(let value))) = message.blocks[original.block] { inline = value }
                    }
                    if inline == nil {
                        return try transport.readAttachment(runtimeID: runtimeID, conversationID: conversationID,
                                                            messageID: messageID, block: UInt32(original.block)).bytes
                    }
                }
                guard let inline, let bytes = Data(base64Encoded: inline), !bytes.isEmpty else {
                    throw TransportError.rejected(L10n.text("原图片数据无法解码"))
                }
                return bytes
            }
            let staging = url.deletingLastPathComponent().appendingPathComponent(".\(UUID().uuidString).partial")
            let prepared: Result<URL, Error> = Result {
                do {
                    let bytes = try result.get()
                    try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
                                                            attributes: [.posixPermissions: 0o700])
                    try bytes.write(to: staging, options: .withoutOverwriting)
                    try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: staging.path)
                    return staging
                } catch {
                    try? FileManager.default.removeItem(at: staging)
                    throw error
                }
            }
            DispatchQueue.main.async {
                defer {
                    DispatchQueue.global(qos: .utility).async { try? FileManager.default.removeItem(at: staging) }
                }
                guard let self, !self.closed else { return }
                self.loadingAttachments.remove(url)
                guard self.editor.attachments.contains(url) else { return }
                do {
                    let ready = try prepared.get()
                    guard Darwin.rename(ready.path, url.path) == 0 else {
                        throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
                    }
                    self.attachmentFailures[url] = nil
                } catch {
                    self.attachmentFailures[url] = error.localizedDescription
                }
                self.onChange()
            }
        }
    }
    var issue: String? {
        let active = editor.attachments
        if active.contains(where: { loadingAttachments.contains($0) }) { return L10n.text("正在保留原附件，请稍候；也可移除该附件。") }
        if let url = active.first(where: { attachmentFailures[$0] != nil }) {
            return L10n.text("无法保留原附件「{0}」：{1}。点击附件重试，或重新添加后移除原附件；也可明确移除该附件。", url.lastPathComponent, attachmentFailures[url] ?? L10n.text("读取失败"))
        }
        return active.contains(where: { !FileManager.default.isReadableFile(atPath: $0.path) })
            ? L10n.text("附件不可用。请点击附件重试，或重新添加后移除原附件；也可明确移除该附件。") : nil
    }
}
