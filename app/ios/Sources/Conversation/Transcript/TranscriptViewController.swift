import SwiftUI
import UIKit
import Combine

/// A conversation's transcript: one collection view row per transcript item,
/// in a reading column. The scroll view owns position, so following the end,
/// keeping place while earlier messages arrive above, and jumping to a match
/// are offsets set once, not layout fighting a lazy stack.
func transcriptRowEndVisible(_ frame: CGRect, in viewport: CGRect) -> Bool {
    frame.maxY >= viewport.minY && frame.maxY <= viewport.maxY
}

@MainActor
final class TranscriptViewController: UIViewController {
    private enum Item: Hashable { case older, row(String), sending(OutgoingMessage), workStatus }

    private let model: ConversationModel
    private let controller: WorkspaceController
    private let readOnly: Bool
    private var openingPage = false
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Int, Item>!
    private var subscriptions = Set<AnyCancellable>()
    private var items: [String: TranscriptItem] = [:]
    private var order: [Item] = []
    private var workStatus: TranscriptWorkStatus?
    private var workRows: [String: TranscriptWorkRow] = [:]
    private var parents: [String: String] = [:]
    private var findMatches: Set<String> = []
    private var selectedMatch: String?
    private var forcedOpen: Set<String> = []
    private var presentedFind: [String: Bool] = [:]
    private var positionBeforeFind: ReadingPosition?
    private var restoreFindPosition = false
    private var pendingRow: String?
    private var scheduled = false
    private var restored = false
    private var previousBottomInset: CGFloat = 0
    private var viewportAnchor: ReadingPosition?
    private var preservingViewportPosition = false
    /// Whether the view follows new content at the end.
    private(set) var following = true
    private var applying = false
    private var outlineVisible = false
    private var outlineText: [String: String] = [:]
    private struct ReadingPosition {
        let item: Item?
        var distance: CGFloat
        var height: CGFloat = 0
        let offset: CGFloat
        let following: Bool
    }
    private var positionBeforeOutline: ReadingPosition?
    private var outlineSelection: TranscriptScrollRequest?
    private let placeholder = UILabel()
    private let selectionDismissal = TranscriptSelectionDismissal()
    private let columnWidth: CGFloat = 920
    private let margin: CGFloat = 28

    init(model: ConversationModel, controller: WorkspaceController, readOnly: Bool = false) {
        self.model = model
        self.controller = controller
        self.readOnly = readOnly
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    var didDisplayRead: ((ConversationReference) -> Void)?

    func reportDisplayedRead() {
        guard !readOnly, viewIfLoaded?.window != nil, !model.inlineOutline, !applying, restored,
              let read = model.snapshot?.localReadPresentation,
              let path = readPath(read),
              let cell = collectionView.cellForItem(at: path) else { return }
        let viewport = collectionView.bounds.inset(by: collectionView.adjustedContentInset)
        guard transcriptRowEndVisible(cell.frame, in: viewport) else { return }
        didDisplayRead?(read.reference)
    }

    private func readPath(_ read: TranscriptReadPresentation) -> IndexPath? {
        for id in collectionView.indexPathsForVisibleItems.compactMap(dataSource.itemIdentifier(for:)) {
            guard case .row(let key) = id else { continue }
            switch workRows[key] {
            case .group(let group) where group.calls.contains(where: { $0.messageId == read.messageID }):
                if !model.expandedToolGroups.contains(group.id) { return dataSource.indexPath(for: id) }
            case .step(let range, _) where range.messageId == read.messageID: return dataSource.indexPath(for: id)
            default: continue
            }
        }
        return dataSource.indexPath(for: .row(read.rowID))
    }

    private func openPage(_ url: URL, on peer: String) {
        guard !openingPage, presentedViewController == nil else { return }
        openingPage = true
        Task { [weak self] in
            let result = await Task.detached {
                Result {
                    try RemoteService.shared.resources.endpoint().startPortForward(
                        peerId: peer, direction: .forward, target: url.absoluteString, listenPort: "")
                }
            }.value
            guard let self else { return }
            openingPage = false
            guard viewIfLoaded?.window?.windowScene?.activationState == .foregroundActive,
                  presentedViewController == nil, model.peer == peer else { return }
            switch result {
            case .success(let rule):
                if let link = rule.webUrl { PortForwardViewController.open(link, from: self) }
            case .failure(let error):
                let retry = PortForwardViewController(store: controller.windowStore, peer: peer, page: url,
                                                      failure: mobileError(error))
                present(UINavigationController(rootViewController: retry), animated: true)
            }
        }
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        configureCollection()
        model.objectWillChange.sink { [weak self] _ in self?.scheduleUpdate() }.store(in: &subscriptions)
        model.$scrollRequest.dropFirst().sink { [weak self] request in
            DispatchQueue.main.async { self?.perform(request) }
        }.store(in: &subscriptions)
        if let browser = controller.browser(for: model) {
            // Work headers name the agent, and a restored window shows before the catalog arrives.
            browser.$runtimes.combineLatest(browser.$harnesses) { runtimes, harnesses in
                Dictionary(runtimes.map { ($0.id, $0.name) } + (harnesses ?? []).map { ($0.id, $0.name) }, uniquingKeysWith: { $1 })
            }
            .removeDuplicates().dropFirst().receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.reconfigureRows() }.store(in: &subscriptions)
        }
        update()
    }

    private func reconfigureRows() {
        var snapshot = dataSource.snapshot()
        guard !snapshot.itemIdentifiers.isEmpty else { return }
        snapshot.reconfigureItems(snapshot.itemIdentifiers)
        dataSource.apply(snapshot, animatingDifferences: false)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let inset = collectionView.adjustedContentInset.bottom
        if previousBottomInset != inset {
            previousBottomInset = inset
            keepFollowing()
        }
        if let position = viewportAnchor {
            viewportAnchor = nil
            collectionView.layoutIfNeeded()
            if following { scrollToBottom(animated: false) }
            else { restoreAfterResize(position) }
            model.readingOffset = collectionView.contentOffset.y
            preservingViewportPosition = false
        }
        restoreInitialPosition()
        reportDisplayedRead()
    }

    // MARK: Layout

    private func configureCollection() {
        let layout = UICollectionViewCompositionalLayout { [weak self] _, environment in
            let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(80))
            let section = NSCollectionLayoutSection(group: .vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)]))
            let width = environment.container.effectiveContentSize.width
            let margin = self?.margin ?? 28
            let column = self?.columnWidth ?? 920
            let inset = max(margin, (width - column) / 2)
            section.contentInsets = NSDirectionalEdgeInsets(top: 20, leading: inset, bottom: 20, trailing: inset)
            section.interGroupSpacing = 20
            return section
        }
        let list = TranscriptCollectionView(frame: view.bounds, collectionViewLayout: layout)
        list.contentHeightChanged = { [weak self] in
            self?.keepFollowing()
            self?.fillViewportWithOlder()
        }
        list.viewportSizeWillChange = { [weak self] in self?.captureViewportAnchor() }
        collectionView = list
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.delegate = self
        collectionView.alwaysBounceVertical = true
        collectionView.alwaysBounceHorizontal = false
        collectionView.showsHorizontalScrollIndicator = false
        collectionView.keyboardDismissMode = .interactive
        collectionView.allowsSelection = false
        selectionDismissal.install(on: collectionView)
        collectionView.allowsFocus = false
        collectionView.contentInsetAdjustmentBehavior = .automatic
        view.addSubview(collectionView)

        let registration = UICollectionView.CellRegistration<TranscriptPointerCell, Item> { [weak self] cell, _, item in
            self?.configure(cell, item)
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { view, path, item in
            view.dequeueConfiguredReusableCell(using: registration, for: path, item: item)
        }

        placeholder.font = .preferredFont(forTextStyle: .subheadline)
        placeholder.textColor = .secondaryLabel
        placeholder.textAlignment = .center
        placeholder.numberOfLines = 0
        collectionView.backgroundView = placeholder
    }

    private func configure(_ cell: TranscriptPointerCell, _ item: Item) {
        cell.backgroundConfiguration = .clear()
        switch item {
        case .row(let id):
            guard let transcriptItem = items[id] else { return }
            if let text = outlineText[id] {
                var content = UIListContentConfiguration.cell()
                content.text = text
                content.textProperties.numberOfLines = 3
                content.image = UIImage(systemName: "arrow.turn.down.right")
                content.imageProperties.tintColor = .secondaryLabel
                cell.contentConfiguration = content
                return
            }
            if let active = presentedFind[id] {
                var background = UIBackgroundConfiguration.clear()
                background.backgroundColor = UIColor.systemYellow.withAlphaComponent(active ? 0.32 : 0.15)
                background.cornerRadius = 6
                cell.backgroundConfiguration = background
            }
            let hover = cell.pointerHover
            let workRow = workRows[id]
            let forceOpen = forcedOpen.contains(id)
            cell.contentConfiguration = UIHostingConfiguration {
                TranscriptRow(model: model, item: transcriptItem,
                              openLinked: { [weak controller, model, readOnly] id, window in
                                  if !readOnly { controller?.openLinked(id, newWindow: window, from: model) }
                              },
                              openRemotePage: { [weak self, model] url in
                                  self?.openPage(url, on: model.peer)
                              },
                              runtimeName: { [weak controller, model] in controller?.browser(for: model)?.knownRuntimeName($0) ?? "" },
                              workRow: workRow, forceOpen: forceOpen, inlineWork: false,
                              usesUIKitAttachments: true,
                              readOnly: readOnly,
                              linkedActions: { [weak self] id in
                                  guard let self, !self.readOnly, let origin = controller.linkedOrigin(model) else { return [] }
                                  return controller.linkedActions(id, from: origin, presenter: self)
                              })
                    .environment(\.transcriptPointerHover, hover)
            }
            .margins(.all, 0)
        case .older:
            cell.contentConfiguration = UIHostingConfiguration { OlderHistoryRow(model: model, retry: { [weak self] in self?.loadOlder() }) }
                .margins(.all, 0)
        case .sending(let outgoing):
            cell.contentConfiguration = UIHostingConfiguration {
                VStack(alignment: .trailing, spacing: 4) {
                    MessageView(message: outgoing.message, blocks: outgoing.blocks, model: model,
                                openLinked: { _, _ in }, showsActions: false, usesUIKitAttachments: true,
                                readOnly: true)
                    if !outgoing.acknowledged {
                        Text(outgoing.unconfirmed ? L10n.text("未确认是否送达，原文已保留") : L10n.text("发送中"))
                            .font(.caption).foregroundStyle(outgoing.unconfirmed ? .orange : .secondary)
                    }
                }
            }
            .margins(.all, 0)
        case .workStatus:
            if let workStatus {
                cell.contentConfiguration = UIHostingConfiguration { TranscriptWorkStatusRow(workStatus: workStatus) }
                    .margins(.all, 0)
            }
        }
    }

    // MARK: Data

    private func scheduleUpdate() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.update()
        }
    }

    private func update() {
        if applying { return }
        let outline = model.inlineOutline
        let changedMode = outline != outlineVisible
        if changedMode, outline { positionBeforeOutline = readingPosition() }
        let position = readingPosition()
        let previousParents = parents
        let previousWorkRows = workRows
        let previousForcedOpen = forcedOpen
        let previousFind = presentedFind
        var nextWorkRows: [String: TranscriptWorkRow] = [:]
        parents = [:]
        presentedFind = Dictionary(uniqueKeysWithValues: findMatches.map { ($0, $0 == selectedMatch) })
        forcedOpen = []
        outlineVisible = outline
        collectionView.allowsSelection = outline
        collectionView.allowsFocus = outline
        var next: [Item] = []
        var nextItems: [String: TranscriptItem] = [:]
        let previousText = outlineText
        outlineText = outline ? Dictionary(uniqueKeysWithValues: (model.snapshot?.transcriptOutline ?? []).map { entry in
            (entry.id, model.message(entry.messageId)?.plainText.nonEmpty ?? L10n.text("用户消息"))
        }) : [:]
        if !outline, model.hasOlderHistory { next.append(.older) }
        let turns = Dictionary(uniqueKeysWithValues: (model.snapshot?.transcriptTurns ?? []).map { ($0.id, $0) })
        func add(_ id: String, _ work: TranscriptWorkRow, parent: String, item: TranscriptItem) {
            next.append(.row(id))
            nextItems[id] = item
            nextWorkRows[id] = work
            parents[id] = parent
        }
        for item in model.snapshot?.transcriptItems ?? [] {
            if outline, outlineText[item.rowID] == nil { continue }
            nextItems[item.rowID] = item
            next.append(.row(item.rowID))
            guard !outline, case .work(let turnID, let segmentID) = item, let turn = turns[turnID]?.workPresentation(segmentID) else { continue }
            let selected = selectedMatch.flatMap { $0.hasPrefix("step:") ? $0 : nil }
            let forced = selected.map { match in turn.workRanges.contains { $0.findID == match } } == true
            if forced { forcedOpen.insert(item.rowID) }
            guard forced || model.showsWork(turn) else { continue }
            for step in turn.workSteps {
                switch step {
                case .blocks(let range):
                    add(range.findID, .step(range, isCall: false), parent: item.rowID, item: item)
                case .toolGroup(let group):
                    add(group.id, .group(group), parent: item.rowID, item: item)
                    let forceGroup = forced && group.calls.contains { $0.findID == selected }
                    if forceGroup { forcedOpen.insert(group.id) }
                    if forceGroup || model.expandedToolGroups.contains(group.id) {
                        for call in group.calls {
                            add(call.findID, .step(call, isCall: true), parent: group.id, item: item)
                        }
                    }
                }
            }
        }
        if !outline {
            next.append(contentsOf: model.composer.transcriptOutgoing.map(Item.sending))
        }
        let previousWorkStatus = workStatus
        workStatus = outline ? nil : model.transcriptWorkStatus
        if workStatus != nil { next.append(.workStatus) }
        items = nextItems
        workRows = nextWorkRows
        updatePlaceholder(empty: next.isEmpty)
        let installed = Set(order)
        let retained = next.filter { item in
            guard installed.contains(item) else { return false }
            if changedMode { return true }
            if case .row(let id) = item {
                return outlineText[id] != previousText[id] || previousWorkRows[id] != workRows[id]
                    || previousFind[id] != presentedFind[id] || previousForcedOpen.contains(id) != forcedOpen.contains(id)
            }
            return item == .workStatus && workStatus != previousWorkStatus
        }
        guard changedMode || next != order || !retained.isEmpty else {
            restoreInitialPosition()
            applyPendingScroll()
            reportDisplayedRead()
            fillViewportWithOlder()
            return
        }
        let wasNearBottom = isNearBottom
        order = next
        var snapshot = NSDiffableDataSourceSnapshot<Int, Item>()
        snapshot.appendSections([0])
        snapshot.appendItems(next)
        snapshot.reconfigureItems(retained)
        applying = true
        dataSource.apply(snapshot, animatingDifferences: false) { [weak self] in
            guard let self else { return }
            self.applying = false
            self.collectionView.layoutIfNeeded()
            if changedMode, outline {
                self.scrollToBottom(animated: false)
            } else if changedMode {
                self.restoreAfterOutline()
            } else if outline {
                if wasNearBottom { self.scrollToBottom(animated: false) }
            } else if !self.restored {
                self.restoreInitialPosition()
            } else if !self.following {
                self.restore(position, previousParents: previousParents)
            } else {
                self.keepFollowing()
            }
            self.applyPendingScroll()
            self.update()
        }
    }

    private func restoreAfterOutline() {
        let position = positionBeforeOutline
        positionBeforeOutline = nil
        if let selection = outlineSelection {
            outlineSelection = nil
            perform(selection)
        } else if let position {
            let frame = position.item.flatMap { dataSource.indexPath(for: $0) }
                .flatMap { collectionView.layoutAttributesForItem(at: $0)?.frame }
            let insets = collectionView.adjustedContentInset
            collectionView.contentOffset.y = transcriptAnchoredContentOffset(
                itemY: frame?.minY, distance: position.distance, fallbackOffset: position.offset,
                minimumOffset: -insets.top, maximumOffset: bottomOffset)
            following = position.following && isNearBottom
            model.following = following
        }
    }

    private func readingPosition() -> ReadingPosition {
        let top = collectionView.contentOffset.y + collectionView.adjustedContentInset.top
        let first = collectionView.indexPathsForVisibleItems.sorted().first { path in
            if case .row? = dataSource.itemIdentifier(for: path) { return true }
            return false
        }
        let frame = first.flatMap { collectionView.layoutAttributesForItem(at: $0)?.frame }
        let y = frame?.minY ?? top
        return ReadingPosition(item: first.flatMap(dataSource.itemIdentifier(for:)),
                               distance: transcriptViewportDistance(itemY: y, contentOffsetY: collectionView.contentOffset.y,
                                                                    topInset: collectionView.adjustedContentInset.top),
                               height: frame?.height ?? 0, offset: collectionView.contentOffset.y, following: following)
    }

    private func captureViewportAnchor() {
        guard restored, !outlineVisible else { return }
        if viewportAnchor == nil { viewportAnchor = readingPosition() }
        preservingViewportPosition = true
    }

    private func restore(_ position: ReadingPosition, previousParents: [String: String]) {
        guard !collectionView.isDragging && !collectionView.isDecelerating else { return }
        var item = position.item
        var distance = position.distance
        while let candidate = item, dataSource.indexPath(for: candidate) == nil {
            guard case .row(let id) = candidate else { break }
            item = previousParents[id].map(Item.row)
            distance = 0
        }
        let frame = item.flatMap { dataSource.indexPath(for: $0) }.flatMap { collectionView.layoutAttributesForItem(at: $0)?.frame }
        collectionView.contentOffset.y = transcriptAnchoredContentOffset(
            itemY: frame?.minY, distance: distance, fallbackOffset: position.offset,
            minimumOffset: -collectionView.adjustedContentInset.top, maximumOffset: bottomOffset)
    }

    /// A new width sends every height back to its estimate, and cells are only
    /// measured where the view is. Each move can therefore shift the anchor
    /// again, so repeat until it stays. Inside a long message the same place is
    /// the same share of its height, not the same number of points.
    private func restoreAfterResize(_ position: ReadingPosition) {
        for _ in 0..<8 {
            var scaled = position
            if position.distance < 0, position.height > 0,
               let path = position.item.flatMap(dataSource.indexPath(for:)),
               let height = collectionView.layoutAttributesForItem(at: path)?.frame.height {
                scaled.distance *= height / position.height
            }
            let previous = collectionView.contentOffset.y
            restore(scaled, previousParents: parents)
            collectionView.layoutIfNeeded()
            if abs(collectionView.contentOffset.y - previous) < 0.5 { break }
        }
    }

    private func updatePlaceholder(empty: Bool) {
        if empty, readOnly, let failure = model.failure { placeholder.text = failure }
        else if empty, model.loading, model.target.conversation != nil { placeholder.text = L10n.text("正在读取会话…") }
        else { placeholder.text = nil }
    }

    func updateFindHighlights(_ matches: [String], selected: String?) {
        let matches = Set(matches)
        guard matches != findMatches || selected != selectedMatch else { return }
        if findMatches.isEmpty && !matches.isEmpty && positionBeforeFind == nil { positionBeforeFind = readingPosition() }
        if matches.isEmpty && positionBeforeFind != nil {
            restoreFindPosition = true
            model.findExpandedBlocks = []
        }
        findMatches = matches
        selectedMatch = selected
        scheduleUpdate()
    }

    // MARK: Position

    private var bottomOffset: CGFloat {
        let insets = collectionView.adjustedContentInset
        return max(-insets.top, collectionView.contentSize.height - collectionView.bounds.height + insets.bottom)
    }

    private var isNearBottom: Bool {
        bottomOffset - collectionView.contentOffset.y <= 60
    }

    private func keepFollowing() {
        guard restored, following, !applying, !outlineVisible,
              !collectionView.isTracking, !collectionView.isDragging, !collectionView.isDecelerating else { return }
        let y = bottomOffset
        if collectionView.contentOffset.y != y {
            collectionView.setContentOffset(CGPoint(x: 0, y: y), animated: false)
        }
    }

    private func restoreInitialPosition() {
        guard !restored, !applying, !model.loading, collectionView.window != nil,
              !collectionView.bounds.isEmpty, !items.isEmpty else { return }
        restored = true
        following = model.following
        if following {
            scrollToBottom(animated: false)
        } else {
            collectionView.contentOffset.y = min(bottomOffset, max(-collectionView.adjustedContentInset.top, model.readingOffset))
        }
    }

    func scrollToBottom(animated: Bool) {
        collectionView.layoutIfNeeded()
        collectionView.setContentOffset(CGPoint(x: 0, y: bottomOffset), animated: animated)
    }

    func followEnd() {
        following = true
        model.following = true
        scrollToBottom(animated: true)
    }

    private func perform(_ request: TranscriptScrollRequest?) {
        guard let request else { return }
        if outlineVisible || model.inlineOutline {
            outlineSelection = request
            model.inlineOutline = false
            return
        }
        if let item = request.item {
            following = false
            model.following = false
            pendingRow = item
            applyPendingScroll()
        } else {
            followEnd()
        }
    }

    private func applyPendingScroll() {
        if restoreFindPosition, let position = positionBeforeFind {
            restoreFindPosition = false
            positionBeforeFind = nil
            pendingRow = nil
            following = position.following
            model.following = following
            if following { scrollToBottom(animated: false) }
            else { restore(position, previousParents: [:]) }
        }
        guard !applying, let id = pendingRow, let path = dataSource.indexPath(for: .row(id)) else { return }
        pendingRow = nil
        collectionView.scrollToItem(at: path, at: .top, animated: false)
    }

    /// Scrolling is what normally asks for earlier messages. When the loaded
    /// ones do not fill the viewport nothing scrolls, so ask for them here.
    private func fillViewportWithOlder() {
        guard restored, !applying, !outlineVisible, collectionView.bounds.height > 0,
              collectionView.contentSize.height <= collectionView.bounds.inset(by: collectionView.adjustedContentInset).height,
              model.historyFailure == nil, !model.historyNeedsRefresh else { return }
        loadOlder()
    }

    private func loadOlder() {
        guard model.hasOlderHistory, !model.loadingOlderHistory else { return }
        following = following && !model.awayFromLatest
        Task { await model.loadOlderHistory() }
    }
}

extension ConversationModel {
    func workHeading(_ turn: TranscriptWorkPresentation, collapsed: Bool) -> (title: String, symbol: String?) {
        let label = workLabel(turn, hasWork: !turn.workMessageIds.isEmpty)
        guard collapsed else { return (label, nil) }
        func marked(_ state: String, _ symbol: String) -> (String, String?) {
            (label.isEmpty ? state : L10n.text("{0}：{1}", state, label), symbol)
        }
        let latest = snapshot?.transcriptTurns.last?.segments.last?.id == turn.id
        if latest, runtimeRecovery?.active == true {
            return marked(L10n.text("正在重试"), "arrow.clockwise")
        }
        if turn.outcome == .failed || (latest && snapshot?.runState == .failed) {
            return marked(L10n.text("失败"), "exclamationmark.circle")
        }
        if latest, turn.isRunning, !requests.isEmpty {
            return marked(L10n.text("等待回复"), "hand.raised")
        }
        if !turn.workStatus.isEmpty { return (label, "exclamationmark.circle") }
        return (label, nil)
    }
}

extension TranscriptViewController: UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, willDisplay cell: UICollectionViewCell, forItemAt indexPath: IndexPath) {
        if case .row(let id)? = dataSource.itemIdentifier(for: indexPath),
           id == model.snapshot?.localReadPresentation?.rowID {
            DispatchQueue.main.async { [weak self] in self?.reportDisplayedRead() }
        }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: false)
        self.collectionView(collectionView, performPrimaryActionForItemAt: indexPath)
    }

    func collectionView(_ collectionView: UICollectionView, performPrimaryActionForItemAt indexPath: IndexPath) {
        guard model.inlineOutline, case .row(let id)? = dataSource.itemIdentifier(for: indexPath) else { return }
        outlineSelection = .init(item: id)
        model.inlineOutline = false
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        guard restored, !applying, !outlineVisible else { return }
        let near = isNearBottom
        if model.awayFromLatest == near { model.awayFromLatest = !near }
        if scrollView.isTracking || scrollView.isDragging || scrollView.isDecelerating {
            following = bottomOffset - scrollView.contentOffset.y <= 1
            model.following = following
        }
        if !preservingViewportPosition { model.readingOffset = scrollView.contentOffset.y }
        if scrollView.contentOffset.y < 300 { loadOlder() }
        reportDisplayedRead()

    }
}

/// Hosted work steps can change height without adding a diffable item.
private final class TranscriptCollectionView: UICollectionView {
    var contentHeightChanged: (() -> Void)?
    var viewportSizeWillChange: (() -> Void)?
    private var contentHeight: CGFloat = 0

    override var frame: CGRect {
        willSet {
            if frame.size != newValue.size { viewportSizeWillChange?() }
        }
    }

    override var bounds: CGRect {
        willSet {
            if bounds.size != newValue.size { viewportSizeWillChange?() }
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let height = contentSize.height
        guard height != contentHeight else { return }
        contentHeight = height
        contentHeightChanged?()
    }
}

/// A tap anywhere outside selected text clears it, whatever the tap lands on.
/// It only observes: buttons, links and disclosure rows still act on the tap.
private final class TranscriptSelectionDismissal: NSObject, UIGestureRecognizerDelegate {
    func install(on view: UIView) {
        let tap = UITapGestureRecognizer(target: self, action: #selector(tapped))
        tap.cancelsTouchesInView = false
        tap.delegate = self
        view.addGestureRecognizer(tap)
    }

    @objc private func tapped(_ tap: UITapGestureRecognizer) {
        guard let root = tap.view else { return }
        let hit = root.hitTest(tap.location(in: root), with: nil)
        clear(in: root, except: hit)
    }

    private func clear(in view: UIView, except hit: UIView?) {
        if let text = view as? TranscriptSelectableTextView {
            guard text.selectedRange.length > 0, hit?.isDescendant(of: text) != true else { return }
            text.selectedRange = NSRange(location: 0, length: 0)
            text.resignFirstResponder()
            return
        }
        for subview in view.subviews { clear(in: subview, except: hit) }
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer,
                           shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool { true }
}

/// The row above the first message while earlier ones remain: a spinner that
/// is read as it appears, or a retry when reading failed.
private struct OlderHistoryRow: View {
    @ObservedObject var model: ConversationModel
    let retry: () -> Void
    var body: some View {
        VStack(spacing: 6) {
            if let failure = model.historyFailure { Text(failure).font(.caption).foregroundStyle(.secondary) }
            if model.historyNeedsRefresh || model.historyFailure != nil {
                Button(action: retry) { Label(model.historyNeedsRefresh ? L10n.text("重新读取历史") : L10n.text("重试"), systemImage: "arrow.clockwise") }
                    .buttonStyle(.borderless).disabled(model.loadingOlderHistory)
                    .accessibilityIdentifier("loadOlderHistory")
            } else {
                ProgressView().controlSize(.small).accessibilityLabel(L10n.text("正在读取更早消息")).accessibilityIdentifier("loadOlderHistory")
            }
        }
        .frame(maxWidth: .infinity, minHeight: 32)
    }
}

#if DEBUG
extension TranscriptViewController {
    var acceptanceGeometry: String {
        guard let scroll = collectionView else { return "" }
        return "offset=\(scroll.contentOffset) content=\(scroll.contentSize) container=\(scroll.bounds.size) insets=\(scroll.adjustedContentInset)"
    }

    var acceptanceReport: [String: Any] {
        func row(_ item: Item) -> [String: Any] {
            switch item {
            case .older: return ["kind": "older"]
            case .row(let id):
                switch workRows[id] {
                case .group(let group): return ["kind": "toolGroup", "id": id, "expanded": model.expandedToolGroups.contains(group.id)]
                case .step(let range, _): return ["kind": "step", "id": id, "messageID": range.messageId]
                default: break
                }
                return switch items[id] {
                case .message(_, let messageID): ["kind": "message", "id": id, "messageID": messageID]
                case .work(let turnID, let segmentID):
                    ["kind": "work", "id": id, "turnID": turnID,
                     "expanded": model.snapshot?.transcriptTurns.first { $0.id == turnID }?.workPresentation(segmentID).map(model.showsWork) == true]
                case nil: ["kind": "row", "id": id]
                }
            case .sending(let outgoing): return ["kind": "sending", "text": outgoing.content.text, "attachments": outgoing.content.attachments.count]
            case .workStatus: return ["kind": "workStatus", "text": workStatus?.text ?? "", "isLive": workStatus?.isLive == true]
            }
        }
        return ["items": dataSource.snapshot().itemIdentifiers.map(row),
                "visibleItems": collectionView.indexPathsForVisibleItems.sorted().compactMap(dataSource.itemIdentifier(for:)).map(row),
                "geometry": acceptanceGeometry]
    }
}
#endif
