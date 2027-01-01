import Foundation

/// A saved-state file that no longer decodes is moved aside, never overwritten,
/// so the app can keep saving under the original name.
enum UnreadableStateFile {
    /// Returns the name the original was kept under.
    static func setAside(_ url: URL) throws -> String {
        var backup = url.appendingPathExtension("unreadable.bak")
        var number = 2
        while FileManager.default.fileExists(atPath: backup.path) {
            backup = url.appendingPathExtension("unreadable-\(number).bak")
            number += 1
        }
        try FileManager.default.moveItem(at: url, to: backup)
        return backup.lastPathComponent
    }

    /// For settings that fall back to defaults. Returns whether the file may be written again.
    static func replaceWithDefaults(_ url: URL, report: (Error) -> Void) -> Bool {
        let message: String
        let kept: Bool
        do {
            message = L10n.text("无法读取 {0}，已恢复默认设置。原文件保留为 {1}。", url.lastPathComponent, try setAside(url))
            kept = true
        } catch {
            message = L10n.text("无法读取 {0}，也无法另存原文件：{1}。更改不会保存。", url.lastPathComponent, error.localizedDescription)
            kept = false
        }
        report(NSError(domain: "VelunePersistence", code: 1, userInfo: [NSLocalizedDescriptionKey: message]))
        return kept
    }
}
