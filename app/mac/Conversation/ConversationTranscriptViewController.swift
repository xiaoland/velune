import AppKit
import Combine
import VeluneBindings
import VeluneTranscriptModel

@MainActor final class ConversationTranscriptViewController: NSViewController {
    private let tab: ConversationTab
    private weak var windowModel: ConversationWindowModel?
    private let findBar = TranscriptFindBar()
    private let bottomButton = NSButton()
    private var changes = Set<AnyCancellable>()
    private var transcriptView: NSScrollView?
    private var viewportObservation: AnyCancellable?
    private var placeholder: NSView?
    private var bottomTrailing: NSLayoutConstraint?
    private var showsTranscript = false
    private var findAvailable = false
    private var workStatusHidden = false
    private var suspended = false
    private var openingPage = false
    private var refreshScheduled = false
    private var lastApplied: Presentation?
    private var lastContentItems: [TranscriptModel.Item] = []

    private var lastFocusRequest: Int?

    private struct Presentation: Equatable {
        let conversationID: String?
        let revision: UInt64
        let workStatus: TranscriptWorkStatus?
        let outlineCollapsed: Bool
        let outlineAnchorID: String?
        let bottomRequest: UInt64
        let jump: TranscriptJump?
        let olderHistory: TranscriptOlderHistory?
        let latestHistoryRefresh: UInt64
        let displayedRead: ConversationReference?
        let displayedReadLocation: TranscriptReadLocation?
    }

    init(tab: ConversationTab, window: ConversationWindowModel) {
        self.tab = tab
        windowModel = window
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override func loadView() {
        let root = TranscriptSurfaceView()
        root.clipsToBounds = true
        root.windowChanged = { [weak self] attached in
            guard let self else { return }
            suspended = !attached
            syncTranscriptVisibility()
            if attached { refreshFind() }
        }
        view = root

        bottomButton.image = NSImage(systemSymbolName: "arrow.down", accessibilityDescription: L10n.text("回到底部"))
        bottomButton.bezelStyle = .rounded
        bottomButton.controlSize = .large
        bottomButton.toolTip = L10n.text("回到底部")
        bottomButton.setAccessibilityLabel(L10n.text("回到底部"))
        bottomButton.target = self
        bottomButton.action = #selector(goToBottom)
        bottomButton.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(bottomButton)
        let trailing = bottomButton.trailingAnchor.constraint(equalTo: root.trailingAnchor)
        bottomTrailing = trailing

        findBar.isHidden = true
        findBar.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(findBar)
        NSLayoutConstraint.activate([
            trailing,
            bottomButton.bottomAnchor.constraint(equalTo: root.bottomAnchor, constant: -16),
            findBar.topAnchor.constraint(equalTo: root.topAnchor, constant: 8),
            findBar.centerXAnchor.constraint(equalTo: root.centerXAnchor),
            findBar.widthAnchor.constraint(lessThanOrEqualTo: root.widthAnchor, constant: -16),
        ])

        findBar.queryChanged = { [weak tab] query in
            if let find = tab?.find, find.query != query { find.query = query }
        }
        findBar.navigate = { [weak self] direction in self?.stepFind(direction) }
        findBar.close = { [weak self] in
            guard let self else { return }
            tab.find.isShown = false
            refreshFind()
        }

        let store = tab.store
        for publisher in [store.objectWillChange.eraseToAnyPublisher(),
                          store.transcript.objectWillChange.eraseToAnyPublisher(),
                          tab.find.objectWillChange.eraseToAnyPublisher()] {
            publisher.sink { [weak self] in self?.scheduleRefresh() }.store(in: &changes)
        }
        tab.$outlineCollapsed.dropFirst().sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &changes)
        tab.$outlineNavigation.dropFirst().sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &changes)
        tab.$scrollRequest.dropFirst().sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &changes)
        tab.reading.$following.removeDuplicates().sink { [weak self] in self?.showFollowing($0) }.store(in: &changes)
        AppearancePreferences.shared.$values.sink { [weak self] in self?.findBar.apply(appearance: $0) }.store(in: &changes)
        NotificationCenter.default.publisher(for: NSScroller.preferredScrollerStyleDidChangeNotification)
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.updateScrollerInset() }.store(in: &changes)

        updateScrollerInset()
        if let placeholder { mountUnderlays(placeholder) }
        syncTranscriptVisibility()
        refreshFind()
    }

    func setShowingTranscript(_ shown: Bool) {
        guard showsTranscript != shown else { return }
        showsTranscript = shown
        if isViewLoaded { syncTranscriptVisibility() }
    }

    func setFindAvailable(_ available: Bool) {
        guard findAvailable != available else { return }
        findAvailable = available
        if isViewLoaded { scheduleRefresh() }
    }

    func setPlaceholder(_ content: NSView?) {
        guard placeholder !== content else { return }
        placeholder?.removeFromSuperview()
        placeholder = content
        if isViewLoaded, let content { mountUnderlays(content) }
    }

    func setWorkStatusHidden(_ hidden: Bool) {
        guard workStatusHidden != hidden else { return }
        workStatusHidden = hidden
        if isViewLoaded { scheduleRefresh() }
    }

    private func syncTranscriptVisibility() {
        if showsTranscript && !suspended {
            if transcriptView == nil {
                let scroll = tab.reading.table.view()
                mountUnderlays(scroll)
                transcriptView = scroll
                viewportObservation = NotificationCenter.default.publisher(for: NSView.frameDidChangeNotification, object: scroll.contentView)
                    .compactMap { ($0.object as? NSClipView)?.frame.width }
                    .removeDuplicates()
                    .sink { [weak self] _ in self?.parent?.view.needsLayout = true }
                refreshTranscript()
            }
        } else if let scroll = transcriptView {
            tab.reading.table.viewRemoved()
            if scroll.superview === view { scroll.removeFromSuperview() }
            viewportObservation = nil
            transcriptView = nil
            lastApplied = nil
            lastContentItems = []
        }
        showFollowing(tab.reading.following)
    }

    private func mountUnderlays(_ content: NSView) {
        content.frame = view.bounds
        content.autoresizingMask = [.width, .height]
        view.addSubview(content, positioned: .below, relativeTo: bottomButton)
    }

    private func scheduleRefresh() {
        guard !refreshScheduled else { return }
        refreshScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            refreshScheduled = false
            refreshFind()
            refreshTranscript()
        }
    }

    private func refreshTranscript() {
        guard transcriptView?.superview === view else { return }
        let store = tab.store
        let model = store.transcript
        let reading = tab.reading
        let conversationID = store.loadedConversationID

        if reading.table.conversationID != conversationID || tab.outlineCollapsed {
            reading.outlineAnchorID = nil
        }
        if reading.handledScrollRequest != tab.scrollRequest {
            reading.handledScrollRequest = tab.scrollRequest
            if tab.outlineCollapsed { tab.outlineCollapsed = false }
            reading.bottomRequest &+= 1
        }

        let candidate = store.readCandidate
        let location = candidate?.messageID.map { messageID in
            let target = model.location(of: messageID)
            return TranscriptReadLocation(rowID: target.rowID, workID: target.workID)
        }
        let next = Presentation(conversationID: conversationID, revision: model.contentRevision,
                                workStatus: workStatusHidden ? nil : store.workStatus,
                                outlineCollapsed: tab.outlineCollapsed, outlineAnchorID: reading.outlineAnchorID,
                                bottomRequest: reading.bottomRequest, jump: tab.outlineNavigation,
                                olderHistory: store.olderHistory, latestHistoryRefresh: store.latestHistoryRefresh,
                                displayedRead: candidate?.reference, displayedReadLocation: location)
        guard next != lastApplied else { return }
        if lastApplied?.conversationID != next.conversationID ||
            lastApplied?.revision != next.revision || lastApplied?.outlineCollapsed != next.outlineCollapsed {
            lastContentItems = model.items(for: next.outlineCollapsed ? .outline : .conversation)
        }
        lastApplied = next

        reading.table.update(TranscriptTableInput(
            conversationID: next.conversationID, items: lastContentItems, revision: next.revision,
            previews: next.outlineCollapsed ? [] : model.previews, workStatus: next.workStatus,
            outlineCollapsed: next.outlineCollapsed, outlineAnchorID: next.outlineAnchorID,
            bottomRequest: next.bottomRequest, jump: next.jump,
            olderHistory: next.olderHistory, latestHistoryRefresh: next.latestHistoryRefresh,
            loadOlderHistory: { [weak store] in store?.loadOlderHistory() },
            displayedReadLocation: next.displayedReadLocation,
            displayedRead: { [weak store] in
                if let reference = next.displayedRead { store?.noteDisplayedRead(reference) }
            },
            followingChanged: { [weak reading] following in
                if let reading, reading.following != following { reading.following = following }
            },
            outlineToggle: { [weak tab] id in
                guard let tab else { return }
                tab.reading.outlineAnchorID = id
                tab.outlineCollapsed = false
            },
            loadPayloads: { [weak store] ids in store?.loadPayloads(messageIDs: ids) },
            openConversation: { [weak windowModel, weak tab] id in
                if let tab { windowModel?.openLinked(id, from: tab) }
            },
            openAgentURI: { [weak windowModel] in windowModel?.openAgentURI($0) },
            openRemotePage: { [weak self, weak store] url in
                guard let self, let peerID = store?.device.peerID, let hub = DeviceHub.shared,
                      PortForwardController.isLocalPage(url) else { return false }
                self.openPage(url.absoluteString, on: peerID, hub: hub)
                return true
            },
            openFile: { [weak self, weak store] message, source in
                store?.openTranscriptFile(message, source, in: self?.view.window)
            },
            resolveAttachment: { [weak store] message, index, reply in
                store?.readTranscriptFile(message, .attachment(blockIndex: index)) { reply(try? $0.get()) }
            },
            openArtifact: { [weak windowModel] in windowModel?.openArtifact($0) },
            editMessage: { [weak tab] id in
                guard let tab, tab.store.editability(of: id) != nil else { return nil }
                return { [weak tab] in tab?.edit(messageID: id) }
            },
            deleteMessage: { [weak store] id in
                guard let store, store.canDeleteMessage(id) else { return nil }
                return { [weak store] in store?.confirmDeleteMessage(id) }
            },
            forkConversation: { [weak tab] id in
                if let tab, tab.store.canFork { tab.forkMessageID = id }
            },
            describeSettings: { [weak store] in store?.describe($0) }
        ))
        reading.table.observeDisplayedRead()
        if reading.following != reading.table.isFollowing { reading.following = reading.table.isFollowing }
    }

    private func openPage(_ page: String, on peerID: String, hub: DeviceHub) {
        guard !openingPage else { return }
        openingPage = true
        Task { [weak self] in
            let result = await Task.detached {
                Result { try hub.remoteEndpoint().startPortForward(peerId: peerID, direction: .forward, target: page, listenPort: "") }
            }.value
            guard let self else { return }
            openingPage = false
            guard isViewLoaded, view.window?.isKeyWindow == true, tab.store.device.peerID == peerID else { return }
            switch result {
            case .success(let rule):
                if !PortForwardController.browse(rule.webUrl) {
                    PortForwardController.present(from: self, hub: hub, peerID: peerID,
                        failure: L10n.text("无法打开浏览器，请复制地址后打开。"))
                }
            case .failure(let error):
                PortForwardController.present(from: self, hub: hub, peerID: peerID, page: page,
                                              failure: ClientTelemetry.message(error))
            }
        }
    }

    private func showFollowing(_ following: Bool) {
        bottomButton.isHidden = transcriptView == nil || following
    }

    private func updateScrollerInset() {
        let width = NSScroller.scrollerWidth(for: .regular, scrollerStyle: NSScroller.preferredScrollerStyle)
        bottomTrailing?.constant = -16 - width
    }

    @objc private func goToBottom() {
        tab.reading.bottomRequest &+= 1
        refreshTranscript()
    }

    private func refreshFind() {
        let find = tab.find
        guard findAvailable, find.isShown, !suspended else {
            findBar.relinquishFocus()
            findBar.isHidden = true
            if !find.isShown { lastFocusRequest = nil }
            return
        }

        if let target = find.refresh(in: tab.store.transcript, conversationID: tab.store.loadedConversationID) {
            tab.navigate(to: target)
        }

        findBar.apply(query: find.query, count: find.count, index: find.index, hasEarlierMessages: tab.store.olderHistory != nil)
        findBar.isHidden = false
        if lastFocusRequest != find.focusRequest, findBar.window != nil,
           windowModel?.visibleConversation !== tab || findBar.focusSearch() {
            lastFocusRequest = find.focusRequest
        }
    }

    private func stepFind(_ direction: Int) {
        refreshFind()
        guard let target = tab.find.step(direction) else { return }
        tab.navigate(to: target)
        refreshFind()
        refreshTranscript()
    }
}

@MainActor private final class TranscriptSurfaceView: NSView {
    var windowChanged: ((Bool) -> Void)?
    private var wasAttached = false

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        let attached = window != nil
        guard attached != wasAttached else { return }
        wasAttached = attached
        windowChanged?(attached)
    }
}
