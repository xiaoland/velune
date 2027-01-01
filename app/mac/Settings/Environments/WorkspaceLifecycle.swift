import VeluneBindings

extension RuntimeInstanceLifecycle {
    var workspaceTitle: String {
        switch self {
        case .persistentHost: L10n.text("常驻宿主")
        case .onDemandSandbox: L10n.text("按需沙箱")
        }
    }
}

extension WorkspaceStorageCapability {
    var storageSummary: String {
        switch self {
        case .persistentHostDisk: L10n.text("主机磁盘")
        case .ephemeralDisk: L10n.text("重建环境时，临时文件可能丢失")
        case .blockSnapshot: L10n.text("快照恢复")
        case .versionedFilesystem: L10n.text("版本恢复")
        }
    }
}
