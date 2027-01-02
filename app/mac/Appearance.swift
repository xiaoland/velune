import AppKit
import Combine
import CoreFoundation

enum AppearanceSize: String, Codable, CaseIterable, Sendable {
    case small, standard, large, extraLarge
    var title: String { switch self { case .small: L10n.text("小"); case .standard: L10n.text("默认"); case .large: L10n.text("大"); case .extraLarge: L10n.text("超大") } }
    var scale: CGFloat { switch self { case .small: 0.92; case .standard: 1; case .large: 1.15; case .extraLarge: 1.3 } }
}
enum AppearanceDensity: String, Codable, CaseIterable, Sendable {
    case compact, standard, spacious
    var title: String { switch self { case .compact: L10n.text("紧凑"); case .standard: L10n.text("默认"); case .spacious: L10n.text("宽松") } }
    var spacing: CGFloat { switch self { case .compact: 0.75; case .standard: 1; case .spacious: 1.3 } }
}
struct AppearanceValues: Codable, Equatable, Sendable {
    static let zoomSteps = [80, 90, 100, 110, 125, 150]
    var ui = AppearanceSize.standard
    var messages = AppearanceSize.standard
    var code = AppearanceSize.standard
    var density = AppearanceDensity.standard
    var composerWidthRatio = 0.75
    private var savedZoomPercent: Int?
    enum CodingKeys: String, CodingKey, CaseIterable {
        case ui, messages, code, density, composerWidthRatio
        case savedZoomPercent = "zoomPercent"
    }

    var zoomPercent: Int {
        get { savedZoomPercent ?? 100 }
        set { savedZoomPercent = newValue == 100 ? nil : newValue }
    }
    var zoomScale: CGFloat { CGFloat(zoomPercent) / 100 }
    var uiScale: CGFloat { ui.scale * zoomScale }
    var messageScale: CGFloat { messages.scale * zoomScale }
    var codeScale: CGFloat { code.scale * zoomScale }
    var spacingScale: CGFloat { density.spacing * zoomScale }

    func uiFont(size: CGFloat, weight: NSFont.Weight = .regular, monospaced: Bool = false, digits: Bool = false) -> NSFont {
        let points = size * uiScale
        if monospaced { return .monospacedSystemFont(ofSize: points, weight: weight) }
        if digits { return .monospacedDigitSystemFont(ofSize: points, weight: weight) }
        return .systemFont(ofSize: points, weight: weight)
    }

    func composerColumn(in bounds: NSRect, reserved: CGFloat = 0) -> (x: CGFloat, width: CGFloat) {
        let available = max(0, bounds.width - 32)
        let width = min(max(0, available - reserved), max(560, available * CGFloat(composerWidthRatio)))
        return (bounds.midX - width / 2, width)
    }
}

final class AppearanceRendering: @unchecked Sendable {
    private let lock = NSLock()
    private var value = AppearanceValues()
    func read() -> AppearanceValues { lock.withLock { value } }
    fileprivate func set(_ value: AppearanceValues) { lock.withLock { self.value = value } }
}

extension Notification.Name {
    static let veluneAppearanceChanged = Notification.Name("VeluneAppearanceChanged")
}

@MainActor final class AppearancePreferences: ObservableObject {
    static let shared = AppearancePreferences()
    nonisolated static let rendering = AppearanceRendering()
    @Published var values = AppearanceValues() {
        didSet {
            guard values != oldValue else { return }
            Self.rendering.set(values)
            NotificationCenter.default.post(name: .veluneAppearanceChanged, object: nil)
            if let file { persist(file) }
        }
    }
    private var file: URL?
    private var problemTransport: Transport?
    private var report: (String) -> Void = { _ in }

    private func zoomAfterAdjusting(by step: Int) -> Int {
        let stops = AppearanceValues.zoomSteps
        guard let current = stops.firstIndex(of: values.zoomPercent) else { return 100 }
        return stops[min(max(current + step, 0), stops.count - 1)]
    }

    func canAdjustZoom(by step: Int) -> Bool { zoomAfterAdjusting(by: step) != values.zoomPercent }
    func adjustZoom(by step: Int) { values.zoomPercent = zoomAfterAdjusting(by: step) }
    func resetZoom() { values.zoomPercent = 100 }

    func load(home: URL?, problemTransport: Transport? = nil, report: @escaping (String) -> Void) {
        self.report = report
        self.problemTransport = problemTransport
        file = nil
        values = AppearanceValues()
        guard let home else { values = AppearanceValues(); return }
        let target = home.appendingPathComponent("mac-appearance.json")
        if FileManager.default.fileExists(atPath: target.path) {
            let attempt = ProblemWork.beforeSynchronousOperation(transport: problemTransport)
            let deliver: (String) -> Void = { detail in ProblemWork.$current.withValue(attempt) { report(detail) } }
            switch Result(catching: {
                try Self.migrateLegacyWidthIfNeeded(at: target)
                return try JSONDecoder().decode(AppearanceValues.self, from: Data(contentsOf: target))
            }) {
            case .success(var saved):
                guard saved.composerWidthRatio.isFinite, (0.5...1).contains(saved.composerWidthRatio) else {
                    deliver(L10n.text("外观配置中的输入区宽度无效；保留原文件，外观更改不会写入"))
                    return
                }
                guard AppearanceValues.zoomSteps.contains(saved.zoomPercent) else {
                    deliver(L10n.text("外观配置中的缩放比例无效；保留原文件，外观更改不会写入"))
                    return
                }
                if saved.zoomPercent == 100 { saved.zoomPercent = 100 }
                values = saved
                file = target
            case .failure(let error): deliver(L10n.text("{value}；保留原文件，外观更改不会写入", error.localizedDescription))
            }
        } else {
            file = target
        }
    }
    private static func migrateLegacyWidthIfNeeded(at target: URL) throws {
        let original = try Data(contentsOf: target)
        guard var object = try JSONSerialization.jsonObject(with: original) as? [String: Any] else {
            throw NSError(domain: "VelunePersistence", code: 2, userInfo: [NSLocalizedDescriptionKey: L10n.text("mac-appearance.json 结构未知")])
        }
        if let ratio = widthNumber(object["composerWidthRatio"]) {
            let current = Set(AppearanceValues.CodingKeys.allCases.map(\.rawValue))
            guard Set(object.keys).isSubset(of: current), ratio.isFinite, (0.5...1.0).contains(ratio) else {
                throw NSError(domain: "VelunePersistence", code: 5, userInfo: [NSLocalizedDescriptionKey: L10n.text("mac-appearance.json 含未知字段或宽度无效")])
            }
            return
        }
        let allowed: Set<String> = ["ui", "messages", "code", "density", "composerWidth"]
        guard Set(object.keys).isSubset(of: allowed), let width = widthNumber(object.removeValue(forKey: "composerWidth")), width.isFinite else {
            throw NSError(domain: "VelunePersistence", code: 3, userInfo: [NSLocalizedDescriptionKey: L10n.text("mac-appearance.json 不是已知 pre-beta 外观格式")])
        }
        object["composerWidthRatio"] = min(1, max(0.5, width / 1280))
        let converted = try JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted, .sortedKeys])
        _ = try JSONDecoder().decode(AppearanceValues.self, from: converted)
        let backup = target.deletingLastPathComponent().appendingPathComponent("mac-appearance.before-beta-width.json")
        if FileManager.default.fileExists(atPath: backup.path) {
            guard try Data(contentsOf: backup) == original else {
                throw NSError(domain: "VelunePersistence", code: 4, userInfo: [NSLocalizedDescriptionKey: L10n.text("Mac 外观恢复副本与当前原文件不一致")])
            }
        } else {
            try original.write(to: backup, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: backup.path)
        }
        try converted.write(to: target, options: .atomic)
    }
    private static func widthNumber(_ value: Any?) -> Double? {
        guard let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() else { return nil }
        return number.doubleValue
    }
    private func persist(_ target: URL) {
        let attempt = ProblemWork.beforeSynchronousOperation(transport: problemTransport)
        let result = Result {
            try FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            try JSONEncoder().encode(values).write(to: target, options: .atomic)
        }
        if case .failure(let error) = result { ProblemWork.$current.withValue(attempt) { report(error.localizedDescription) } }
    }
}
