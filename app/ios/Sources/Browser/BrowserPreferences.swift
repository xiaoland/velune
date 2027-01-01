import Foundation

extension ConversationBrowserModel {
    func setCollapsed(_ group: ConversationGroupKey, _ collapsed: Bool) {
        guard let before = preferences else { return }
        var next = before
        next.collapsed.removeAll { $0 == group }
        if collapsed { next.collapsed.append(group) }
        preferences = next
        setPreferences(next, previous: before, source: "折叠会话分组")
    }
    func update(_ change: (inout ConversationBrowserPreferences) -> Void) {
        guard let before = preferences else { return }
        var next = before
        change(&next)
        guard next != before else { return }
        preferences = next
        setPreferences(next, previous: before, source: "调整会话列表")
    }
    private func setPreferences(_ next: ConversationBrowserPreferences, previous: ConversationBrowserPreferences, source: String) {
        let intent = BrowserIntent(preferences: next, archived: showsArchived)
        onIntentChange?(BrowserIntent(preferences: previous, archived: showsArchived), intent)
        configure(intent, source: source)
    }
    func setShowsArchived(_ archived: Bool) {
        guard archived != showsArchived else { return }
        let previous = BrowserIntent(preferences: preferences, archived: showsArchived)
        showsArchived = archived
        let intent = BrowserIntent(preferences: preferences, archived: archived)
        onIntentChange?(previous, intent)
        configure(intent, source: archived ? "显示已归档会话" : "返回会话列表")
    }

    func restoreIntent(_ restored: BrowserIntent?) {
        guard let restored else { return }
        preferences = restored.preferences
        showsArchived = restored.archived
        configure(restored, source: "恢复会话列表")
    }

    func applyPresentation(_ presentation: ListPresentation?) {
        guard windowPresentation != presentation, let preferences else { return }
        windowPresentation = presentation
        configure(BrowserIntent(preferences: preferences, archived: showsArchived), source: "调整会话列表")
    }

    private func configure(_ value: BrowserIntent, source: String) {
        guard !isPreview else { return }
        var effective = value
        if var preferences = effective.preferences {
            windowPresentation?.apply(to: &preferences)
            effective.preferences = preferences
        }
        pendingIntent = effective
        configuration(source) { [effective] in try effective.apply(to: $0) }
    }
    func moveGroup(_ key: ConversationGroupKey, before other: ConversationGroupKey?, shown: [ConversationGroupKey]) {
        update { preferences in
            var order = shown
            order.removeAll { $0 == key }
            let index = other.flatMap { order.firstIndex(of: $0) } ?? order.count
            order.insert(key, at: index)
            preferences.groupOrder = order; preferences.groupSort = .manual
        }
    }

    private func configuration(_ source: String, _ body: @escaping (VeluneApplication) throws -> ConfigurationSnapshot) {
        guard !isPreview else { return }
        // The host stores preferences per view. Keep writes in user order even
        // when a second selection arrives before the first response.
        viewRevision &+= 1
        let revision = viewRevision
        let previous = viewWrite
        viewWrite = Task {
            await previous?.value
            do {
                let snapshot = try await client.application(peer, operation: .configurationWrite, body)
                guard revision == viewRevision else { return }
                viewWrite = nil
                pendingIntent = nil
                apply(snapshot)
                await runSearch()
            } catch {
                guard revision == viewRevision else { return }
                viewWrite = nil
                report(error, source)
                requestRefresh()
            }
        }
    }
}

extension ConversationGroupKey {
    var isOrderable: Bool {
        switch self { case .project, .runtime: true; case .all, .pinned, .status: false }
    }
    var projectPath: String? { if case .project(let path) = self { return path }; return nil }
}
