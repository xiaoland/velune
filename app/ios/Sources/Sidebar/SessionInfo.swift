import SwiftUI
import UIKit

/// How one projected row is drawn. Copy is offered only for a row that has a
/// value, whatever the projection carries in `copyText`.
struct SessionInfoRowDisplay: Equatable {
    let id: String
    let label: String
    let value: String
    let copy: String?

    init(_ row: SessionInfoRow) {
        id = row.id
        label = L10n.text(row.label)
        switch row.value {
        case .text(let text): value = text
        case .localized(let text): value = L10n.text(text)
        case .promptCache(let cache): value = cache.countdown()
        }
        copy = row.copyText
    }
}

/// The host's own projection of one conversation. Nothing is assembled on this device,
/// so a paired host's record path and usage are the host's, not a local guess.
@MainActor
final class SessionInfoModel: ObservableObject {
    @Published private(set) var info: SessionInfo?
    private let target: ConversationTarget?
    private let fetch: () async throws -> SessionInfo
    /// Waits for the host's next `sessionInfo` announcement after the given cursor; nil when the host is out of reach.
    private let announced: (UInt64) async -> UInt64?

    init(target: ConversationTarget? = nil, fetch: @escaping () async throws -> SessionInfo, announced: @escaping (UInt64) async -> UInt64? = { _ in nil }) {
        self.target = target
        self.fetch = fetch
        self.announced = announced
    }

    /// Reads when the panel opens, then again each time the host announces that a session's state, usage, model or record moved.
    func load() async {
        await read()
        var cursor: UInt64 = 0
        while !Task.isCancelled {
            guard let next = await announced(cursor) else { return }
            guard next != cursor else { continue }
            cursor = next
            await read()
        }
    }

    private func read() async {
        let work = target == nil ? nil : await ProblemStore.shared.begin()
        do {
            let next = try await fetch()
            guard !Task.isCancelled else { return }
            if let target { ProblemStore.shared.recover(key: "session-info", origin: .conversation(target), work: work) }
            info = next
        } catch {
            guard !Task.isCancelled else { return }
            if let target { ProblemStore.shared.record(error, source: "会话信息", origin: .conversation(target), work: work, key: "session-info") }
        }
    }

    static func make(for row: DeviceRow) -> SessionInfoModel {
        let conversation = row.listed.conversation
        let client = row.browser.client, peer = row.peer
        return SessionInfoModel(target: ConversationTarget(conversation, peer: peer), fetch: {
            try await client.application(peer, operation: .read) {
                try $0.sessionInfo(runtimeId: conversation.runtimeId, conversationId: conversation.id)
            }
        }, announced: { cursor in
            let notice = try? await client.application(peer, operation: .read) {
                try $0.awaitChangesWithData(list: nil, composer: nil, conversations: [],
                                            topics: [DataCursor(topic: .sessionInfo, cursor: cursor)], waitMs: 2_500)
            }
            guard let notice else { return nil }
            return notice.topics.first(where: { $0.topic == .sessionInfo })?.cursor ?? cursor
        })
    }
}

struct SessionInfoView: View {
    @ObservedObject var model: SessionInfoModel
    @State private var copied: String?

    var body: some View {
        List {
            if let info = model.info {
                ForEach(info.sections, id: \.id) { section in
                    Section(L10n.text(section.title)) {
                        ForEach(section.rows, id: \.id) { row in
                            if case .promptCache = row.value {
                                TimelineView(.periodic(from: .now, by: 1)) { _ in line(SessionInfoRowDisplay(row)) }
                            } else {
                                line(SessionInfoRowDisplay(row))
                            }
                        }
                    }
                }
            }
        }
        .task { await model.load() }
    }

    @ViewBuilder private func line(_ row: SessionInfoRowDisplay) -> some View {
        let content = HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(row.label).foregroundStyle(.primary)
            Spacer(minLength: 8)
            if copied == row.id {
                Label(L10n.text("已复制"), systemImage: "checkmark").foregroundStyle(.secondary)
            } else {
                Text(row.value).foregroundStyle(.secondary).multilineTextAlignment(.trailing).textSelection(.disabled)
            }
        }
        if let copy = row.copy {
            Button {
                UIPasteboard.general.string = copy
                copied = row.id
                Task {
                    try? await Task.sleep(for: .seconds(1.5))
                    if copied == row.id { copied = nil }
                }
            } label: { content }
            .buttonStyle(.plain)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier(row.id)
        } else {
            content.accessibilityElement(children: .combine).accessibilityIdentifier(row.id)
        }
    }
}

/// A popover on a wide window, a sheet when it narrows.
@MainActor
final class SessionInfoNavigation: UINavigationController, UIPopoverPresentationControllerDelegate {
    static func present(_ model: SessionInfoModel, title: String, from host: UIViewController) {
        guard host.presentedViewController == nil else { return }
        let page = UIHostingController(rootView: SessionInfoView(model: model))
        page.title = title
        let navigation = SessionInfoNavigation(rootViewController: page)
        page.navigationItem.rightBarButtonItem = UIBarButtonItem.done(UIAction { [weak navigation] _ in
            navigation?.dismiss(animated: true)
        })
        navigation.preferredContentSize = CGSize(width: 480, height: 640)
        navigation.modalPresentationStyle = .popover
        if let popover = navigation.popoverPresentationController {
            popover.sourceView = host.view
            popover.sourceRect = CGRect(x: host.view.bounds.midX, y: host.view.bounds.midY, width: 0, height: 0)
            popover.permittedArrowDirections = []
            popover.delegate = navigation
        }
        host.present(navigation, animated: true)
    }

    func adaptivePresentationStyle(for controller: UIPresentationController,
                                   traitCollection: UITraitCollection) -> UIModalPresentationStyle { .pageSheet }
}
