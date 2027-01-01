import Foundation
#if os(iOS)
import Observation
#endif
#if canImport(VeluneBindings)
import VeluneBindings
#endif

enum InterfaceLanguage: String, CaseIterable {
    case system
    case simplified = "zh-Hans"
    case traditional = "zh-Hant-TW"
    case english = "en"

    var title: String {
        switch self {
        case .system: L10n.text("跟随系统")
        case .simplified: "简体中文"
        case .traditional: "繁體中文（台灣）"
        case .english: "English"
        }
    }

    var resolved: Self {
        guard self == .system else { return self }
        switch Bundle.main.preferredLocalizations.first {
        case "zh-Hans": return .simplified
        case "zh-Hant": return .traditional
        default: return .english
        }
    }

    private static let key = "interfaceLanguage"
    static var saved: Self {
        get { UserDefaults.standard.string(forKey: key).flatMap(Self.init(rawValue:)) ?? .system }
        set {
            if newValue == .system { UserDefaults.standard.removeObject(forKey: key) }
            else { UserDefaults.standard.set(newValue.rawValue, forKey: key) }
        }
    }
}

/// Only pass UI copy here. Conversation text, names and protocol values are never keys.
enum L10n {
    private struct Catalog {
        let language: InterfaceLanguage
        let translations: [String: String]
        let patterns: [([String], String, Bool)]

        init(_ language: InterfaceLanguage) {
            self.language = language
            let strings = Self.load(language.resolved)
            translations = strings
            // Older peers send fully formatted diagnostics. Match the most specific first.
            let prefix = "@diagnostic:"
            patterns = strings.keys.filter { $0.hasPrefix(prefix) }
                .sorted { $0.count > $1.count }
                .map { key in
                    let parts = key.dropFirst(prefix.count).split(separator: #/\{[0-9]+\}/#, omittingEmptySubsequences: false)
                    let permissionLabels = key == "@diagnostic:代理「{0}」不支持所选权限「{1}」。可用权限为「{2}」（代理地址：{3}，请求：{4}，允许：{5}）"
                    return (parts.map(String.init), strings[key]!, permissionLabels)
                }
        }

        private static func load(_ language: InterfaceLanguage) -> [String: String] {
            guard language != .simplified,
                  let url = Bundle.main.url(forResource: "Velune-" + language.rawValue, withExtension: "json"),
                  let data = try? Data(contentsOf: url),
                  let strings = try? JSONDecoder().decode([String: String].self, from: data) else { return [:] }
            return strings
        }
    }

    #if os(iOS)
    // SwiftUI tracks reads in every scene. Background errors can read the same immutable
    // snapshot while a picker replaces it, without rebuilding the window or its drafts.
    private final class LiveCatalog: Observable {
        private let observation = ObservationRegistrar()
        private let lock = NSLock()
        private var snapshot = Catalog(.saved)

        var value: Catalog {
            get {
                observation.access(self, keyPath: \.value)
                return lock.withLock { snapshot }
            }
            set {
                observation.withMutation(of: self, keyPath: \.value) { lock.withLock { snapshot = newValue } }
            }
        }
    }

    private static let live = LiveCatalog()
    private static var catalog: Catalog { live.value }

    @MainActor static func select(_ language: InterfaceLanguage) {
        guard language != catalog.language else { return }
        InterfaceLanguage.saved = language
        live.value = Catalog(language)
    }
    #else
    // Keep AppKit menus, existing windows and new windows in one language until relaunch.
    private static let catalog = Catalog(.saved)
    #endif

    static var language: InterfaceLanguage { catalog.language }

    static func text(_ source: String) -> String {
        catalog.translations[source] ?? source
    }

    static func text(_ source: String, _ first: Any, _ rest: Any...) -> String {
        format(text(source), ([first] + rest).map { String(describing: $0) })
    }

    #if canImport(VeluneBindings) || os(iOS)
    // Core-written copy (iOS compiles the bindings into the app module): translate the source template, then fill its slots.
    static func text(_ value: LocalizedText) -> String {
        format(text(value.template), value.args)
    }

    static func transcriptSummary(_ parts: [TranscriptSummaryPart], prefix: String = "") -> String {
        parts.map { format(text($0.template), $0.args) }
            .reduce(prefix) { $0.isEmpty ? $1 : text("{0}，{1}", $0, $1) }
    }
    #endif

    private static func format(_ template: String, _ values: [String]) -> String {
        // Replace only slots in the template, never braces inside a user-provided value.
        template.replacing(#/\{(value|[0-9]+)\}/#) { match in
            let index = Int(match.1) ?? 0
            return values.indices.contains(index) ? values[index] : String(match.0)
        }
    }

    // Only match complete, catalogued diagnostics. Never run this on chat text.
    static func diagnostic(_ message: String) -> String {
        let current = catalog
        if let exact = current.translations[message] { return exact }
        for (parts, template, permissionLabels) in current.patterns {
            guard let first = parts.first, let last = parts.last, message.hasPrefix(first),
                  message.hasSuffix(last), message.count >= first.count + last.count else { continue }
            var tail = message.dropFirst(first.count).dropLast(last.count)
            var values: [String] = []
            for separator in parts.dropFirst().dropLast() {
                guard let range = tail.range(of: separator) else { break }
                values.append(String(tail[..<range.lowerBound]))
                tail = tail[range.upperBound...]
            }
            if values.count == parts.count - 2 {
                values.append(String(tail))
                if permissionLabels {
                    values[1] = current.translations[values[1]] ?? values[1]
                    values[2] = values[2].components(separatedBy: "、").map { current.translations[$0] ?? $0 }
                        .joined(separator: current.language.resolved == .english ? ", " : "、")
                }
                return format(template, values)
            }
        }
        // The core prefixes a cause with the step it failed in ("原生模型目录连接：运行时版本…").
        // A chain matches no whole template, so translate the step and the cause apart.
        if let range = message.range(of: "："), let step = current.translations[String(message[..<range.lowerBound])] {
            let cause = diagnostic(String(message[range.upperBound...]))
            return step + (current.language.resolved == .english ? ": " : "：") + cause
        }
        return message
    }
}

#if !VELUNE_STANDALONE_SCRIPT
extension InteractionOption {
    // Only localize options synthesized by the runtime. Keep provider choices and IDs intact.
    var displayLabel: String {
        switch (id, label) {
        case ("yes", "是"), ("no", "否"), ("value:true", "是"), ("value:false", "否"),
             ("accept", "允许"), ("accept", "允许这一次"), ("allow", "允许这一次"), ("decline", "拒绝"), ("deny", "拒绝"), ("cancel", "取消"):
            return L10n.text(label)
        case (_, "不填写（可选）") where id.hasPrefix("velune:elicitation:omit:"):
            return L10n.text(label)
        case (_, "权限选项") where approvalKind != nil:
            return L10n.text(label)
        default: return label
        }
    }
}
#endif
