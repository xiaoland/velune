import AppKit
import Combine

@MainActor final class IPadInstallationModel: ObservableObject {
    @Published private(set) var repository: String
    @Published var teamID: String {
        didSet { UserDefaults.standard.set(teamID, forKey: "iPadInstallationTeam") }
    }
    @Published var selectedDeviceID = ""
    @Published private(set) var devices = [IPadInstaller.Device]()
    @Published private(set) var refreshing = false
    @Published private(set) var installing = false
    @Published private(set) var status = ""

    init() {
        let defaults = UserDefaults.standard
        let buildRepository = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().path
        repository = defaults.string(forKey: "iPadInstallationRepository") ??
            (FileManager.default.fileExists(atPath: buildRepository + "/app/ios/Velune.xcodeproj/project.pbxproj")
                ? buildRepository : "")
        teamID = defaults.string(forKey: "iPadInstallationTeam") ?? ""
    }

    func chooseRepository() {
        guard !installing else { return }
        let panel = NSOpenPanel()
        panel.message = L10n.text("选择Velune源码目录，将构建并安装此目录中的 iPad 版本。")
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        if !repository.isEmpty { panel.directoryURL = URL(fileURLWithPath: repository) }
        guard panel.runModal() == .OK, let url = panel.url else { return }
        guard FileManager.default.fileExists(atPath: url.appendingPathComponent("app/ios/Velune.xcodeproj/project.pbxproj").path) else {
            status = L10n.text("所选目录没有Velune iPad 工程，请选择Velune源码目录。")
            return
        }
        repository = url.path
        UserDefaults.standard.set(repository, forKey: "iPadInstallationRepository")
        status = ""
    }

    let refreshFeedback = ReloadFeedback()

    func refreshDevices(manual: Bool = false) {
        guard !refreshing, !installing, !manual || refreshFeedback.phase != .reading else { return }
        if manual { refreshFeedback.begin() }
        refreshing = true
        status = L10n.text("正在查找 iPad…")
        Task {
            let result = await Task.detached(priority: .userInitiated) {
                Result { try IPadInstaller.devices() }
            }.value
            refreshing = false
            if manual { refreshFeedback.finish(succeeded: (try? result.get()) != nil) }
            switch result {
            case .success(let found):
                devices = found
                if !found.contains(where: { $0.id == selectedDeviceID }) {
                    selectedDeviceID = found.first?.id ?? ""
                }
                status = found.isEmpty ? L10n.text("未找到已配对的 iPad。请连接并解锁 iPad，确认信任此 Mac 后刷新。") : ""
            case .failure(let error):
                status = error.localizedDescription
            }
        }
    }

    func install() {
        guard !installing && !refreshing,
              devices.contains(where: { $0.id == selectedDeviceID }) else { return }
        let source = URL(fileURLWithPath: repository)
        let deviceID = selectedDeviceID
        let team = teamID.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        teamID = team
        installing = true
        status = L10n.text("正在构建、签名并安装到 iPad，请稍候…")
        Task {
            let result = await Task.detached(priority: .userInitiated) {
                Result { try IPadInstaller.install(repository: source, deviceID: deviceID, teamID: team) }
            }.value
            installing = false
            switch result {
            case .success: status = L10n.text("已安装到 iPad。")
            case .failure(let error): status = L10n.text("安装未完成：{value}", error.localizedDescription)
            }
        }
    }
}
