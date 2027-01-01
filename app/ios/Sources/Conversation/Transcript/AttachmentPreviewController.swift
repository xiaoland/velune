import ImageIO
import QuickLook
import UIKit

@MainActor
final class AttachmentPreviewController: QLPreviewController, QLPreviewControllerDataSource {
    private let url: URL

    private let temporaryDirectory: URL?

    init(url: URL, temporaryDirectory: URL? = nil) {
        self.url = url
        self.temporaryDirectory = temporaryDirectory
        super.init(nibName: nil, bundle: nil)
        dataSource = self
    }

    required init?(coder: NSCoder) { fatalError() }

    static func make(name: String, data: Data) async throws -> AttachmentPreviewController {
        let url = try await Task.detached(priority: .userInitiated) {
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
            let fileName = URL(fileURLWithPath: name).lastPathComponent
            let url = directory.appendingPathComponent(fileName.isEmpty || fileName == "." || fileName == ".." ? L10n.text("附件") : fileName)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            do { try data.write(to: url, options: .atomic) }
            catch {
                try? FileManager.default.removeItem(at: directory)
                throw error
            }
            return url
        }.value
        return AttachmentPreviewController(url: url, temporaryDirectory: url.deletingLastPathComponent())
    }

    func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }

    func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> any QLPreviewItem { url as NSURL }

    deinit {
        guard let directory = temporaryDirectory else { return }
        Task.detached(priority: .utility) { try? FileManager.default.removeItem(at: directory) }
    }
}

enum AttachmentThumbnail {
    nonisolated static func image(_ data: Data, pixels: CGFloat = 132) -> UIImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: pixels,
              ] as CFDictionary) else { return nil }
        return UIImage(cgImage: image)
    }
}

extension UIView {
    var attachmentPresenter: UIViewController? {
        var responder = next
        while let current = responder {
            if let controller = current as? UIViewController { return controller }
            responder = current.next
        }
        return nil
    }
}
