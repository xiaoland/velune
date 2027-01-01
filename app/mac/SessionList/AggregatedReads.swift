import AppKit
import Combine
import Foundation
import VeluneBindings

extension AggregatedListModel {
    func isLoading(_ page: PageSource) -> Bool {
        if scopedPreferences(for: page.device) != nil { return searches[page.device.id]?.loadingGroups.contains(page.group.key) == true }
        return page.device.store.directory.loading.contains(page.group.key)
    }

    func pageError(_ page: PageSource) -> String? {
        return searches[page.device.id]?.pageErrors[page.group.key]
            ?? listFailures(for: page.device).first { $0.group == page.group.key }
                .map { L10n.diagnostic($0.diagnostic.failure.message) }
    }

    func load(_ page: PageSource) {
        if scopedPreferences(for: page.device) != nil { searches[page.device.id]?.loadMore(page.group.key) }
        else { page.device.store.loadMoreConversations(in: page.group.key) }
    }

    func listFailures(for device: Device) -> [ConversationListFailure] {
        if device.store.isPreview { return device.store.listFailures }
        guard searches[device.id]?.currentList == true else { return [] }
        return searches[device.id]?.scopedList.failures ?? []
    }

    func listError(for device: Device) -> String? {
        searches[device.id]?.scopedList.failure
            ?? listFailures(for: device).first { $0.group == nil }
                .map { L10n.diagnostic($0.diagnostic.failure.message) }
    }

    func retryList(on device: Device) { searches[device.id]?.retryList() }

    func scopedPreferences(for device: Device) -> ConversationBrowserPreferences? {
        guard !device.store.isPreview, filter.includes(device.peerID) || usesFullListSearch && !archived else { return nil }
        let own = device.store.directory.preferences ?? ConversationBrowser().preferences
        let primary = filteredDevice.store.directory.preferences
        let groupedStatus = groupsByStatus
        var preferences = browserPreferences ?? primary ?? own
        if device.id != filteredDevice.id {
            if filter == .all || browserPreferences != nil {
                preferences.runtimeId = nil
                if case .path = preferences.project { preferences.project = .all }
                preferences.collapsed = []
                preferences.groupOrder = []
            }
        }
        if groupedStatus {
            preferences.collapsed = []
        }
        return preferences
    }

    func refreshReads(_ visible: [Device]) {
        let ids = Set(visible.map(\.id))
        for id in searches.keys where !ids.contains(id) { searches[id]?.close() }
        for device in visible {
            let scope = scopedPreferences(for: device)
            guard scope != nil || usesFullListSearch || searches[device.id] != nil else { continue }
            let read = search(for: device)
            if searchWatches[device.id] == nil {
                searchWatches[device.id] = read.objectWillChange.sink { [weak self] _ in
                    self?.scheduleSectionsRebuild()
                }
            }
            read.update(preferences: scope, archived: archived, query: searchText)
        }
    }

    func search(for device: Device) -> SidebarConversationSearch {
        if let search = searches[device.id] { return search }
        let search = SidebarConversationSearch(device: device.store)
        searches[device.id] = search
        return search
    }

    func listStore(for device: Device) -> ConversationStore {
        if let store = listStores[device.id] { return store }
        let deviceID = device.id
        let store = ConversationStore(device: device.store, searchedConversation: { [weak self] id in
            guard let read = self?.searches[deviceID] else { return nil }
            let results = read.searchText.isEmpty ? read.scopedList.results : read.searchRead.results
            return results?.conversations.first { $0.id == id }
        })
        listStores[device.id] = store
        return store
    }

    func device(of conversationID: String) -> Device? {
        visibleDevices.first { $0.store.conversations.contains { $0.id == conversationID } }
            ?? devices.first { $0.store.conversations.contains { $0.id == conversationID } }
    }

    func status(of device: Device) -> ControllerStatus? {
        device.peerID.flatMap { hub?.controller($0) }
    }

    func pendingDevices() -> [Device] {
        visibleDevices.filter { $0.needsConnectionStatus(status(of: $0)) }
    }

    func retry(_ device: Device) {
        guard let peer = device.peerID else { return }
        hub?.retryConnection(peer)
    }
}
