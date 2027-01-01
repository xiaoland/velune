/// Resolve the browser again when devices reconnect. The focused pane may have
/// changed while this draft was being sent.
@MainActor
struct ComposerProjects {
    weak var lists: DeviceLists?
    let peer: String

    private var browser: ConversationBrowserModel? { lists?.browser(peer) }

    func project(_ key: String, for runtime: String) -> WorkingDirectoryProject? {
        browser?.project(key, for: runtime)
    }

    func contains(_ path: String, for runtime: String) -> Bool {
        browser?.directories(runtime).contains(path) == true
    }

    func defaultAgent(for project: String) -> String? {
        let preferred = lists?.windowStore.lastProjectAgent(project, peer: peer)
        return browser?.projectAgent(for: project, preferred: preferred)?.id
    }

    func runtimeKind(_ runtime: String) -> RuntimeKind? {
        browser?.runtimes.first { $0.id == runtime }?.typeId
    }
}
