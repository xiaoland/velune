import AppKit
import Combine

@MainActor final class RememberedToolLayout {
    private struct File: Codable {
        static let schema = 1
        var schema = File.schema
        var tools: ToolWindowLayout
    }
    @Published private(set) var layout: ToolWindowLayout
    private let url: URL?
    private let problemTransport: Transport?
    private let failed: (Error) -> Void
    private var pending: DispatchWorkItem?
    private var canWrite = true

    init(home: URL?, problemTransport: Transport? = nil, failed: @escaping (Error) -> Void) {
        url = home?.appendingPathComponent("mac-tool-layout.json")
        self.failed = failed
        self.problemTransport = problemTransport
        if let url, FileManager.default.fileExists(atPath: url.path) {
            let attempt = ProblemWork.beforeSynchronousOperation(transport: problemTransport)
            var data = try? Data(contentsOf: url)
            var migrated = false
            if let original = data, let upgraded = ToolWindowLayout.migratingFloatingTools(in: original) {
                let backup = url.appendingPathExtension("before-floating-tools.bak")
                do {
                    if !FileManager.default.fileExists(atPath: backup.path) { try original.write(to: backup, options: .atomic) }
                    data = upgraded
                    migrated = true
                } catch { ProblemWork.$current.withValue(attempt) { failed(error) } }
            }
            let file = data.flatMap { try? JSONDecoder().decode(File.self, from: $0) }
            if let file, file.schema == File.schema {
                layout = file.tools.normalized()
                if migrated { write() }
            } else {
                layout = ToolWindowLayout()
                canWrite = ProblemWork.$current.withValue(attempt) { UnreadableStateFile.replaceWithDefaults(url, report: failed) }
            }
        } else {
            layout = ToolWindowLayout()
        }
    }

    func remember(_ tools: ToolWindowLayout) {
        guard canWrite else { return }
        var tools = tools
        if tools.isEditorOnly { tools.toggleEditorOnly() }
        guard tools != layout else { return }
        layout = tools
        pending?.cancel()
        let write = DispatchWorkItem { [weak self] in self?.write() }
        pending = write
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3, execute: write)
    }

    func flush() {
        guard let pending, !pending.isCancelled else { return }
        pending.cancel()
        write()
    }

    private func write() {
        pending = nil
        guard canWrite, let url else { return }
        let attempt = ProblemWork.beforeSynchronousOperation(transport: problemTransport)
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try JSONEncoder().encode(File(tools: layout)).write(to: url, options: .atomic)
        } catch { ProblemWork.$current.withValue(attempt) { failed(error) } }
    }
}

struct ToolFrame: Codable, Equatable {
    struct Attachment: Codable, Equatable {
        var fromTrailing: Bool
        var fromTop: Bool
        var dx: Double
        var dy: Double
    }
    var width: Double
    var height: Double
    var x: Double
    var y: Double
    var attachment: Attachment?

    init(_ frame: NSRect, attachedTo window: NSRect?) {
        width = frame.width; height = frame.height; x = frame.minX; y = frame.minY
        attachment = window.map { window in
            let fromTrailing = abs(frame.minX - window.maxX) < abs(frame.minX - window.minX)
            let fromTop = abs(frame.maxY - window.maxY) <= abs(frame.minY - window.minY)
            return Attachment(fromTrailing: fromTrailing, fromTop: fromTop,
                              dx: frame.minX - (fromTrailing ? window.maxX : window.minX),
                              dy: fromTop ? frame.maxY - window.maxY : frame.minY - window.minY)
        }
    }

    func frame(beside window: NSRect) -> NSRect {
        guard let attachment else { return NSRect(x: x, y: y, width: width, height: height) }
        let minX = (attachment.fromTrailing ? window.maxX : window.minX) + attachment.dx
        let minY = attachment.fromTop ? window.maxY + attachment.dy - height : window.minY + attachment.dy
        return NSRect(x: minX, y: minY, width: width, height: height)
    }

    static func initialWindow(_ kind: ToolWindowKind, beside window: NSRect, screen: NSRect) -> ToolFrame {
        let size = kind == .composer ? NSSize(width: 640, height: 120) : NSSize(width: 320, height: min(640, window.height))
        let frame = NSRect(x: window.minX + 40, y: window.maxY - 60 - size.height, width: size.width, height: size.height)
        return ToolFrame(frame.fitted(in: screen), attachedTo: nil)
    }
}

extension NSRect {
    /// 保留希望的左上角，把新窗口完整放进目标屏幕的可用区域。
    func fitted(in visible: NSRect) -> NSRect {
        let w = min(width, visible.width), h = min(height, visible.height)
        return NSRect(x: min(max(minX, visible.minX), visible.maxX - w),
                      y: min(max(maxY - h, visible.minY), visible.maxY - h), width: w, height: h)
    }
}
