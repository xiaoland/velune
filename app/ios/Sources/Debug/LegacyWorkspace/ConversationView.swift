#if DEBUG
import SwiftUI

struct TranscriptPane: View {
    @ObservedObject var model: ConversationModel
    @ObservedObject var controller: WorkspaceController
    let focused: Bool
    @Environment(\.scenePhase) private var phase
    @State private var following: Bool
    @State private var restored = false
    @State private var position = ScrollPosition(idType: String.self, edge: .bottom)
    @State private var scrollPhase = ScrollPhase.idle
    @State private var olderRequest: UUID?
    @State private var displayedRead: ConversationReference?

    init(model: ConversationModel, controller: WorkspaceController, focused: Bool) {
        self.model = model; self.controller = controller; self.focused = focused
        _following = State(initialValue: model.following)
    }

    private var usesLegacyReads: Bool { controller.usesLegacyReads(model.peer) }

    private var listedConversation: ListedConversation? {
        controller.browser(for: model)?.allRows.first { $0.conversation.id == model.snapshot?.conversation.id }
    }

    private struct PollingTarget: Equatable {
        let phase: ScenePhase
        let legacy: Bool
    }

    private struct SeenTarget: Equatable {
        let phase: ScenePhase
        let id: String?
        let cursor: TranscriptCursor?
        let unread: Bool
        let displayedRead: ConversationReference?
        let listRevision: Int
    }

    private var seenTarget: SeenTarget {
        let readReceiptListRevision = controller.browser(for: model).map { $0.listRowsRevision &+ $0.searchRowsRevision } ?? 0
        return SeenTarget(phase: phase, id: model.snapshot?.conversation.id, cursor: model.snapshot?.cursor,
                          unread: listedConversation?.unread == true, displayedRead: displayedRead,
                          listRevision: readReceiptListRevision)
    }

    var body: some View {
        ScrollView {
            TranscriptView(model: model, openLinked: { controller.openLinked($0, newWindow: $1) },
                           runtimeName: { controller.browser(for: model)?.runtimeName($0) ?? $0 },
                           loadOlder: loadOlder, didDisplayRead: { reference in
                if model.snapshot?.localReadPresentation?.reference == reference { displayedRead = reference }
            })
            .padding(.vertical, 20)
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .onScrollGeometryChange(for: String.self) { geometry in
            Acceptance.enabled ? "offset=\(geometry.contentOffset) content=\(geometry.contentSize) container=\(geometry.containerSize) insets=\(geometry.contentInsets)" : ""
        } action: { _, value in if focused { Acceptance.transcriptGeometry = value } }
        .scrollPosition($position, anchor: .top)
        .sheet(item: $model.editing) { edit in
            HistoryEditSheet(model: model, edit: edit, opened: openBranch)
        }
        .alert(L10n.text("从此轮分叉新会话？"), isPresented: Binding(get: { model.forkRequest != nil }, set: { if !$0 { model.forkRequest = nil } })) {
            Button(L10n.text("创建分叉")) { model.confirmFork(opened: openBranch) }
            Button(L10n.text("取消"), role: .cancel) { model.forkRequest = nil }
        } message: {
            Text(L10n.text("新会话将包含截至本轮结束的全部内容，原会话保持不变。"))
        }
        // The find bar takes its own room, so a match scrolled to the top stays visible.
        .findBar { TranscriptFindHost(model: model, find: model.find) }
        .overlay(alignment: .top) {
            if model.forking {
                Label { Text(L10n.text("正在创建分叉会话…")) } icon: { ProgressView().controlSize(.small) }
                    .font(.callout).padding(.horizontal, 14).padding(.vertical, 8)
                    .floatingSurface(Capsule()).padding(.top, 12)
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.top, for: .alignment)
        .onScrollGeometryChange(for: TranscriptPosition.self) { TranscriptPosition($0) } action: { old, new in
            if model.awayFromLatest == new.isNearBottom { model.awayFromLatest = !new.isNearBottom }
            if !restored && !model.loading && new.contentHeight > 0 {
                restored = true
                if !following { position.scrollTo(y: model.readingOffset); return }
            }
            if restored { model.readingOffset = new.offset }
            if following && scrollPhase == .idle && (old.contentHeight != new.contentHeight || old.visibleHeight != new.visibleHeight) {
                position.scrollTo(edge: .bottom)
            }
        }
        .onScrollPhaseChange { old, new, context in
            scrollPhase = new
            if new == .interacting { following = false }
            if new == .idle {
                if old == .interacting || old == .decelerating {
                    let visible = TranscriptPosition(context.geometry)
                    following = visible.isNearBottom
                }
                if following { position.scrollTo(edge: .bottom) }
            }
        }
        .overlay {
            if model.isNew && !model.loading && model.composer.draft.isEmpty && model.composer.sending == nil {
                ContentUnavailableView {
                    Label(L10n.text("新会话"), systemImage: "square.and.pencil")
                } description: {
                    Text(L10n.text("在下方输入第一条消息"))
                }.allowsHitTesting(false)
            } else if !model.isNew && model.snapshot == nil && !model.loading {
                ContentUnavailableView {
                    Label(L10n.text("未能读取会话"), systemImage: "wifi.exclamationmark")
                } description: {
                    if let failure = model.failure { Text(failure) }
                } actions: {
                    Button(L10n.text("重新读取")) { Task { await model.open() } }.buttonStyle(.bordered)
                    ProblemsButton()
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if model.snapshot?.followUp.guestConnectionLost == true {
                Label(L10n.text("与客机的连接已断开。客机可能仍在执行。"), systemImage: "wifi.exclamationmark")
                    .font(.callout).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16).padding(.vertical, 8)
                    .background(.bar)
            } else if let recovery = model.runtimeRecovery {
                RuntimeRecoveryView(state: .init(model: model, connection: nil), stop: { model.stop() }, reload: { Task { await model.reload() } }) {
                    Task { await model.dismissFailure(recovery.id) }
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if !model.requests.isEmpty {
                ScrollView {
                    VStack(spacing: 8) {
                        ForEach(model.requests) { request in
                            Text(request.title).font(.headline)
                            if request.parentOnly, let parent = model.snapshot?.conversation.parentConversationId {
                                Button(L10n.text("在父会话回答")) { controller.openLinked(parent, newWindow: false, from: model) }
                            } else {
                                InteractionView(request: request, busy: model.busy) { model.reply(request, $0) }
                            }
                        }
                    }.padding(10)
                }
                .frame(maxHeight: 280).fixedSize(horizontal: false, vertical: true)
                .floatingSurface(RoundedRectangle(cornerRadius: 22, style: .continuous))
                .padding(.horizontal, 16).padding(.bottom, 6)
                .frame(maxWidth: 880).frame(maxWidth: .infinity)
            }
        }
        .onChange(of: model.composer.sending) { _, value in
            if value != nil { following = true; position.scrollTo(edge: .bottom) }
        }
        .onChange(of: model.scrollRequest) { _, request in
            guard let request else { return }
            if let item = request.item { following = false; withAnimation { position.scrollTo(id: item, anchor: .top) } }
            else { following = true; withAnimation { position.scrollTo(edge: .bottom) } }
        }
        .onChange(of: following) { _, value in model.following = value }
        .task(id: phase) {
            guard phase == .active else { return }
            model.resumeReading()
            if model.loading { await model.open() }
        }
        .task(id: PollingTarget(phase: phase, legacy: usesLegacyReads)) {
            guard phase == .active, usesLegacyReads else { return }
            while !Task.isCancelled {
                do { try await Task.sleep(for: .milliseconds(model.snapshot?.runState == .running ? 800 : 3_000)) }
                catch { return }
                await model.poll()
            }
        }
        .task(id: seenTarget) {
            guard phase == .active, let browser = controller.browser(for: model),
                  let page = await model.markSeen(listed: listedConversation, displayed: displayedRead,
                                                  listRevision: seenTarget.listRevision) else { return }
            browser.apply(page)
        }
        .task(id: olderRequest) {
            if olderRequest != nil { await model.loadOlderHistory() }
        }
        .task(id: model.loading && !model.isNew ? nil : model.runtimeID) {
            if !model.loading || model.isNew { await model.composer.loadModels() }
        }
        .onDisappear { model.onComposerChange?(model) }
    }

    /// A branch opens in a new tab beside its source, the Mac's default.
    private func openBranch(_ target: ConversationTarget) {
        controller.windowStore.open(target, .newTab)
    }

    private func loadOlder() {
        guard model.hasOlderHistory, !model.loadingOlderHistory else { return }
        // A stable transcript-row ID keeps the current reading position while
        // SwiftUI inserts the earlier rows above it. A short page still at the
        // end keeps following new replies.
        following = following && !model.awayFromLatest
        olderRequest = UUID()
    }
}

private struct TranscriptPosition: Equatable {
    let contentHeight: CGFloat
    let visibleHeight: CGFloat
    let visibleBottom: CGFloat
    let offset: CGFloat
    var isNearBottom: Bool { contentHeight - visibleBottom <= 60 }
    init(_ geometry: ScrollGeometry) {
        contentHeight = geometry.contentSize.height
        visibleHeight = geometry.visibleRect.height
        visibleBottom = geometry.visibleRect.maxY
        offset = geometry.contentOffset.y + geometry.contentInsets.top
    }
}
#endif
