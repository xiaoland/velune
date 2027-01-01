import AppKit
import ImageIO
import UniformTypeIdentifiers
import VeluneBindings

@MainActor final class TranscriptAttachmentView: NSView {
    private static let thumbnails = NSCache<NSString, NSImage>()
    private static let thumbnailQueue = DispatchQueue(label: "local.velune.transcript-thumbnails", qos: .userInitiated)
    private let image = NSImageView()
    private let name = NSTextField(labelWithString: "")
    private var item: TranscriptAttachment?
    private var rowID: String?
    override var isFlipped: Bool { true }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.cornerRadius = 6
        image.imageScaling = .scaleProportionallyUpOrDown
        image.wantsLayer = true
        image.layer?.cornerRadius = 4
        image.layer?.masksToBounds = true
        name.lineBreakMode = .byTruncatingMiddle
        name.maximumNumberOfLines = 1
        addSubview(image); addSubview(name)
        addGestureRecognizer(NSClickGestureRecognizer(target: self, action: #selector(open)))
        setAccessibilityRole(.button)
    }
    convenience init() { self.init(frame: .zero) }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override var wantsUpdateLayer: Bool { true }
    override func updateLayer() { layer?.backgroundColor = NSColor.quaternarySystemFill.cgColor }

    private var openAttachment: (() -> Void)?

    func show(_ item: TranscriptAttachment, title: NSAttributedString, rowID: String,
              open: @escaping () -> Void, resolve: (@escaping (URL?) -> Void) -> Void) {
        name.attributedStringValue = title
        openAttachment = open
        guard item != self.item || rowID != self.rowID else { return }
        self.item = item
        self.rowID = rowID
        toolTip = item.name
        setAccessibilityRole(.button)
        setAccessibilityLabel(L10n.text("打开附件 {value}", item.name))
        image.image = NSImage(systemSymbolName: item.isImage ? "photo" : "doc", accessibilityDescription: nil)
        switch item.content {
        case .file:
            if let type = UTType(filenameExtension: (item.name as NSString).pathExtension) {
                image.image = NSWorkspace.shared.icon(for: type)
            }
        case .imageData(let data):
            showThumbnail(key: "\(data.count):\(data.hashValue)", item: item, rowID: rowID) {
                Data(base64Encoded: data).flatMap { CGImageSourceCreateWithData($0 as CFData, nil) }
            }
        case .imageFile:
            resolve { [weak self] url in
                guard let self, let url, self.item == item, self.rowID == rowID else { return }
                self.showThumbnail(key: url.absoluteString, item: item, rowID: rowID) {
                    CGImageSourceCreateWithURL(url as CFURL, nil)
                }
            }
        case .imagePending: break
        }
    }

    private func showThumbnail(key: String, item: TranscriptAttachment, rowID: String,
                               source: @escaping @Sendable () -> CGImageSource?) {
        if let cached = Self.thumbnails.object(forKey: key as NSString) { image.image = cached; return }
        let pixels = TranscriptRowLayout.attachmentThumbnail * (window?.backingScaleFactor ?? 2)
        Self.thumbnailQueue.async { [weak self] in
            guard let source = source(), let thumbnail = Self.thumbnail(source, pixels: pixels) else { return }
            DispatchQueue.main.async {
                Self.thumbnails.setObject(thumbnail, forKey: key as NSString)
                if self?.item == item, self?.rowID == rowID { self?.image.image = thumbnail }
            }
        }
    }

    override func layout() {
        super.layout()
        let side = TranscriptRowLayout.attachmentThumbnail
        image.frame = NSRect(x: 4, y: (bounds.height - side) / 2, width: side, height: side)
        let height = min(bounds.height, ceil(name.fittingSize.height))
        name.frame = NSRect(x: image.frame.maxX + 8, y: (bounds.height - height) / 2, width: max(bounds.width - image.frame.maxX - 18, 0), height: height)
    }

    nonisolated private static func thumbnail(_ source: CGImageSource, pixels: CGFloat) -> NSImage? {
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: pixels,
              ] as CFDictionary) else { return nil }
        return NSImage(cgImage: image, size: .zero)
    }

    @objc private func open() { openAttachment?() }

    override func accessibilityPerformPress() -> Bool { open(); return true }
}
