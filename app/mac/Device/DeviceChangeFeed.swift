import Combine
import Foundation
import VeluneBindings

/// One long poll per connected device. A reconnect resets the topic baseline for every subscriber.
@MainActor final class DeviceChangeFeed {
    private var observation: Task<Void, Never>?

    deinit { observation?.cancel() }

    private enum Connection {
        case connecting
        case observing([DataTopic: UInt64])
    }
    private let connection = CurrentValueSubject<Connection, Never>(.connecting)

    func changes(_ topics: Set<DataTopic>) -> AsyncStream<Void> {
        return AsyncStream(bufferingPolicy: .bufferingNewest(1)) { continuation in
            var versions: [DataTopic: UInt64] = [:]
            if case .observing(let cursors) = connection.value {
                versions = cursors.filter { topics.contains($0.key) }
            }
            let subscription = connection.sink { value in
                switch value {
                case .connecting:
                    versions = [:]
                case .observing(let cursors):
                    let wanted = cursors.filter { topics.contains($0.key) }
                    if wanted != versions {
                        versions = wanted
                        continuation.yield()
                    }
                }
            }
            continuation.onTermination = { _ in
                Task { @MainActor in
                    subscription.cancel()
                }
            }
        }
    }

    private struct Cursor: Sendable {
        var list: UInt64 = 0
        var composer: UInt64? = 0
        var topics: [DataTopic: UInt64] = [
            .quotaAlerts: 0, .providerQuota: 0, .providerBilling: 0, .providerAccount: 0,
            .backgroundTasks: 0, .backgroundOutput: 0, .scheduledTasks: 0, .runtimeModels: 0, .sessionInfo: 0, .projectLibrary: 0,
            .resourceLibrary: 0,
        ]

        func wait(on transport: Transport) async throws -> ChangeNotice {
            let topics = topics.map { DataCursor(topic: $0.key, cursor: $0.value) }
            return try await withCheckedThrowingContinuation { continuation in
                DispatchQueue.global(qos: .utility).async {
                    continuation.resume(with: Result {
                        try transport.waitForChanges(list: list, composer: composer, topics: topics)
                    })
                }
            }
        }
    }

    func stop() {
        observation?.cancel()
        observation = nil
        connection.send(.connecting)
    }

    func start(_ transport: Transport, for device: DeviceStore) {
        guard observation == nil else { return }
        observation = Task { [weak self, weak device] in
            var cursor = Cursor()
            while !Task.isCancelled, device?.isShuttingDown == false {
                let revision = device?.listRevision
                do {
                    let notice = try await cursor.wait(on: transport)
                    guard let self, let device, !Task.isCancelled, !device.isShuttingDown else { return }
                    device.observeChanges(notice, previousComposer: cursor.composer, previousList: cursor.list)
                    cursor.composer = notice.composer
                    // Resource edits have no dependency on the conversation
                    // directory. A failed or superseded list read must not
                    // delay them or cause them to be delivered twice.
                    publish(notice.topics.filter { $0.topic == .resourceLibrary }, cursor: &cursor)
                    if notice.list != cursor.list {
                        // Install gateway and authentication changes before notifying quota readers.
                        // A concurrent refresh owns the list until it finishes.
                        if device.shouldReadObservedConfiguration {
                            let configurationRevision = device.configurationRevision
                            let (snapshot, includesDirectory) = try await Self.readConfiguration(
                                transport, includeDirectory: !device.directory.showsArchived)
                            guard !Task.isCancelled, !device.isShuttingDown, device.shouldReadObservedConfiguration,
                                  device.listRevision == revision, device.configurationRevision == configurationRevision else { continue }
                            if includesDirectory && !device.directory.showsArchived { device.applyObservedList(snapshot) }
                            else { device.applyQuotaConfiguration(snapshot) }
                        }
                        cursor.list = notice.list
                        device.noteConversationDirectoryChanged()
                    }
                    publish(notice.topics.filter { $0.topic != .resourceLibrary }, cursor: &cursor)
                } catch {
                    guard !Task.isCancelled else { return }
                    device?.refreshAfterMissedChanges()
                    try? await Task.sleep(for: .seconds(3))
                }
            }
        }
    }

    private func publish(_ changes: [DataCursor], cursor: inout Cursor) {
        guard !changes.isEmpty else { return }
        for change in changes { cursor.topics[change.topic] = change.cursor }
        // Zero means we are still waiting for that topic's initial snapshot.
        connection.send(.observing(cursor.topics.filter { $0.value != 0 }))
    }

    private static func readConfiguration(_ transport: Transport, includeDirectory: Bool) async throws -> (ConfigurationSnapshot, Bool) {
        try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .utility).async {
                continuation.resume(with: Result {
                    if includeDirectory, let snapshot = try transport.indexedConversationList().visibleSnapshot {
                        return (snapshot, true)
                    }
                    if transport.isRemote { return (try transport.configurationEditor().configuration, false) }
                    return (try transport.list(), false)
                })
            }
        }
    }
}
