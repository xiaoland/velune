#if VELUNE_DEV_CHECKS
import Foundation
import VeluneBindings

@MainActor func conversationRequestChecks() -> Never {
    let home = MacExecutionContext.admitted.stateDirectory
    let peer = home.appendingPathComponent("synthetic-codex")
    let script = #"""
#!/usr/bin/python3
import json, os, pathlib, sys, threading, time
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('codex-cli 0.166.0'); sys.exit(0)
lock = threading.Lock()
turn_count = 0
start_count = 0
current_turn = None
thread_id = 'synthetic-thread-' + str(os.getpid())
def emit(value):
    with lock:
        print(json.dumps(value), flush=True)
def notify(method, params): emit({'method':method,'params':params})
def ack(request, result): emit({'id':request['id'],'result':result})
def mark(name, text='1'):
    with (root / name).open('a') as f: f.write(text + '\n')
def release_send(request, turn, marker="release-send"):
    deadline = time.monotonic() + 30
    while not (root / marker).exists():
        if time.monotonic() >= deadline:
            emit({'id':request['id'],'error':{'code':-32600,'message':'synthetic gate release timed out'}})
            return
        time.sleep(.01)
    ack(request, {'turn':{'id':turn}})
def report_background(thread, turn):
    item = {'id':'fixture-background','type':'commandExecution','source':'unifiedExecStartup',
            'processId':'fixture-process','command':'synthetic background work'}
    for marker, method, status in [
        ('begin-owner-background','item/started','inProgress'),
        ('end-owner-background','item/completed','completed'),
    ]:
        deadline = time.monotonic() + 15
        while not (root / marker).exists():
            if time.monotonic() >= deadline: return
            time.sleep(.01)
        notify(method, {'threadId':thread,'turnId':turn,'item':dict(item, status=status)})
def finish_held_turn(thread, turn):
    deadline = time.monotonic() + 12
    while not (root / 'release-owner-queue').exists():
        if time.monotonic() >= deadline: return
        time.sleep(.01)
    notify('turn/completed', {'threadId':thread,'turn':{'id':turn,'status':'completed'}})
def release_user_echo(thread, turn, items):
    deadline = time.monotonic() + 12
    while not (root / 'release-user-echo').exists():
        if time.monotonic() >= deadline: return
        time.sleep(.01)
    notify('item/completed', {'threadId':thread,'turnId':turn,'item':{'id':'late-user','type':'userMessage','content':items}})
for line in sys.stdin:
    request = json.loads(line)
    with (root / 'wire.jsonl').open('a') as f: f.write(json.dumps(request) + '\n')
    method = request.get('method')
    if method == 'initialize': ack(request, {})
    elif method == 'config/read': ack(request, {'config':{'model_provider':'openai','model':'synthetic-native'}})
    elif method == 'thread/start':
        start_count += 1
        thread_id = 'synthetic-thread-' + str(os.getpid()) + '-' + str(start_count)
        ack(request, {'thread':{'id':thread_id,'name':'Synthetic','cwd':str(root)},'model':'synthetic-native'})
    elif method == 'thread/resume':
        thread_id = request['params']['threadId']
        ack(request, {'thread':{'id':thread_id,'modelProvider':'openai'}})
    elif method == 'thread/read':
        target = request['params']['threadId']
        thread = {'id':target,'modelProvider':'openai','historyMode':'legacy','turns':[]}
        if target == 'cold-child':
            thread.update(name='Synthetic child', parentThreadId='parent-thread')
        ack(request, {'thread':thread})
    elif method in ('thread/list', 'thread/backgroundTerminals/list'): ack(request, {'data':[]})
    elif method == 'model/list':
        ack(request, {'data':[{'id':'synthetic-native','model':'synthetic-native','displayName':'Synthetic','isDefault':True,
            'supportedReasoningEfforts':[{'reasoningEffort':level,'description':level} for level in ['low','medium','high']],
            'defaultReasoningEffort':'medium'}]})
    elif method == 'turn/start':
        turn_count += 1
        current_turn = 'turn-' + str(turn_count)
        mark('prompt-wire', str(os.getpid()))
        text = request['params']['input'][0].get('text') if request['params']['input'] else None
        if text == 'hold for owner queue':
            notify('turn/started', {'threadId':thread_id,'turn':{'id':current_turn}})
            ack(request, {'turn':{'id':current_turn}})
            notify('item/started', {'threadId':thread_id,'turnId':current_turn,'item':{'id':'streamed','type':'agentMessage','text':'synthetic stream'}})
            notify('item/agentMessage/delta', {'threadId':thread_id,'turnId':current_turn,'itemId':'streamed','delta':' delta'})
            mark('owner-event-stream', str(time.time_ns() // 1000000))
            threading.Thread(target=report_background, args=(thread_id, current_turn), daemon=True).start()
            threading.Thread(target=finish_held_turn, args=(thread_id, current_turn), daemon=True).start()
            continue
        if text in ('continue owner queue', 'synthetic scheduled dispatch'):
            mark('owner-event-' + text.split()[1], str(time.time_ns() // 1000000))
            ack(request, {'turn':{'id':current_turn}})
            notify('turn/started', {'threadId':thread_id,'turn':{'id':current_turn}})
            notify('item/completed', {'threadId':thread_id,'turnId':current_turn,'item':{'id':'event-user-' + str(turn_count),'type':'userMessage','content':request['params']['input']}})
            notify('turn/completed', {'threadId':thread_id,'turn':{'id':current_turn,'status':'completed'}})
            continue
        if any(item.get('text') == 'one created submission' for item in request['params']['input']):
            mark('created-send-entered')
            threading.Thread(target=release_send, args=(request, current_turn, 'release-created-send'), daemon=True).start()
            continue
        if any('created-failure' in item.get('text', '') for item in request['params']['input']):
            mark('rejected-send-wire')
            emit({'id':request['id'],'error':{'code':-32600,'message':'synthetic created Send rejected'}})
            continue
        if any(item.get('text') == 'hold for queue withdrawal' for item in request['params']['input']):
            notify('turn/started', {'threadId':thread_id,'turn':{'id':current_turn}})
            ack(request, {'turn':{'id':current_turn}})
            continue
        if any(item.get('text') == 'synthetic late user echo' for item in request['params']['input']):
            notify('turn/started', {'threadId':thread_id,'turn':{'id':current_turn}})
            ack(request, {'turn':{'id':current_turn}})
            threading.Thread(target=release_user_echo, args=(thread_id, current_turn, request['params']['input']), daemon=True).start()
            continue
        if turn_count == 1: ack(request, {'turn':{'id':current_turn}})
        notify('turn/started', {'threadId':thread_id,'turn':{'id':current_turn}})
        if request['params']['input']:
            notify('item/completed', {'threadId':thread_id,'turnId':current_turn,'item':{'id':'user-' + str(turn_count),'type':'userMessage','content':request['params']['input']}})
        notify('item/started', {'threadId':thread_id,'turnId':current_turn,'item':{'id':'assistant-' + str(turn_count),'type':'agentMessage','text':'output before send ACK'}})
        if turn_count == 1:
            notify('turn/completed', {'threadId':thread_id,'turn':{'id':current_turn,'status':'completed'}})
        else:
            for index in range(40):
                notify('item/completed', {'threadId':thread_id,'turnId':current_turn,'item':{'id':'reasoning-' + str(turn_count) + '-' + str(index),'type':'reasoning','summary':['Synthetic reasoning summary\n\n' + 'deferred synthetic reasoning ' * 300]}})
            emit({'id':'independent-question','method':'item/commandExecution/requestApproval','params':{'threadId':thread_id,'turnId':current_turn,'command':'true','availableDecisions':['accept','decline']}})
            mark('send-entered')
            threading.Thread(target=release_send, args=(request, current_turn), daemon=True).start()
    elif method == 'turn/interrupt':
        mark('cancel-wire')
        ack(request, {})
        notify('turn/completed', {'threadId':thread_id,'turn':{'id':current_turn,'status':'interrupted'}})
    elif method is None:
        if request.get('id') == 'independent-question': mark('reply-wire', json.dumps(request.get('result')))
    elif 'id' in request: ack(request, {})
"""#
    do {
        try Data(script.utf8).write(to: peer)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: peer.path)
        let transport = Transport(stateDirectory: home.appendingPathComponent("core"), resourcesDirectory: Bundle.main.resourceURL!)
        let defaults = try transport.list()
        _ = try transport.upsertRuntime(RuntimeInstance(enabled: true, id: "synthetic-codex", name: "Synthetic Codex", typeId: .codex166,
            gatewayId: defaults.gateways.first?.id ?? "default", settings: ["binary": peer.path, "nodeBinary": "/synthetic/not-executed-node", "agentDir": home.appendingPathComponent("native").path]),
            execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
        if let argument = CommandLine.arguments.first(where: { $0.hasPrefix("--check-first-turn=") }) {
            try checkFirstTurnInterruption(transport: transport, home: home, phase: String(argument.dropFirst("--check-first-turn=".count)))
            try transport.close(mode: .stoppingWork)
            exit(0)
        }
        if CommandLine.arguments.contains("--check-child-open") {
            let configuration = try transport.list()
            let wire = home.appendingPathComponent("wire.jsonl")
            func count() -> Int { ((try? String(contentsOf: wire, encoding: .utf8)) ?? "").split(separator: "\n").count }
            let before = count()
            let device = DeviceStore(transport: transport)
            device.applyList(configuration)
            let store = ConversationStore(device: device)
            let id = "synthetic-codex:cold-child"
            let started = ProcessInfo.processInfo.systemUptime
            store.openLinkedConversation(id: id)
            guard store.pendingConversationID == id, store.reachingConversationID == nil else {
                throw TransportError.rejected("linked open must go straight to pending history")
            }
            while store.isLoading && ProcessInfo.processInfo.systemUptime - started < 10 {
                RunLoop.main.run(until: Date().addingTimeInterval(0.01))
            }
            let elapsed = Int((ProcessInfo.processInfo.systemUptime - started) * 1000)
            let records = try String(contentsOf: wire, encoding: .utf8).split(separator: "\n").dropFirst(before)
            let requests = try records.map { try JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any] ?? [:] }
            let methods = requests.compactMap { $0["method"] as? String }
            let reads = requests.filter { $0["method"] as? String == "thread/read" }
            let params = reads.compactMap { $0["params"] as? [String: Any] }
            guard store.loadedConversationID == id,
                  store.loadedParentConversationID == "synthetic-codex:parent-thread",
                  store.inputAccess == .readOnly,
                  methods.filter({ $0 == "initialize" }).count == 1,
                  reads.count == 2, params.allSatisfy({ $0["threadId"] as? String == "cold-child" }),
                  params.compactMap({ $0["includeTurns"] as? Bool }) == [false, true],
                  store.olderHistory == nil, !methods.contains("thread/list") else {
                throw TransportError.rejected("expected one exact legacy history reader, no index and the child snapshot "
                    + "(loaded=\(store.loadedConversationID ?? "none"), parent=\(store.loadedParentConversationID ?? "none"), "
                    + "readOnly=\(store.inputAccess == .readOnly), methods=\(methods))")
            }
            store.close()
            try transport.close(mode: .stoppingWork)
            print("PASS Mac exact linked child open: \(elapsed)ms, one app-server, no index, loaded read-only child")
            exit(0)
        }
        if CommandLine.arguments.contains("--check-runtime-choice-commit") {
            try DeviceStore.checkRuntimeChoiceCommit(transport: transport)
        }
        let seed = try transport.createAndSend(TurnSubmission(runtimeID: "synthetic-codex", selection: .native(providerId: "openai", modelId: "synthetic-native"),
            turn: ComposedTurn(text: "synthetic seed", effort: nil, permissionMode: nil, attachments: []), cancellation: VeluneSendCancellation()), in: .directory(home.path), onCreated: { _, _ in })
        if CommandLine.arguments.contains("--check-owner-events") {
            try checkOwnerEvents(transport: transport, seed: seed, home: home)
        } else if CommandLine.arguments.contains("--check-queue-withdrawal") {
            try ConversationStore.checkQueueWithdrawal(transport: transport, seed: seed, home: home)
        } else if CommandLine.arguments.contains("--check-mac-busy-gate") {
            try ConversationStore.checkBusyGate(transport: transport, seed: seed, home: home)
        } else if CommandLine.arguments.contains("--check-late-send-echo") {
            try ConversationStore.checkLateSendEcho(transport: transport, seed: seed, home: home)
        } else {
            try ConversationStore.checkIndependentRequests(transport: transport, seed: seed, home: home)
            FileHandle.standardError.write(Data("PASS ConversationStore independent request checks (headless, no App/scene/window)\n".utf8))
        }
        try transport.close(mode: .stoppingWork)
        exit(0)
    } catch {
        FileHandle.standardError.write(Data("FAIL independent requests: \(error)\n".utf8))
        exit(1)
    }
}

@MainActor private func checkFirstTurnInterruption(transport: Transport, home: URL, phase: String) throws {
    struct Draft: Codable {
        let id: UUID
        let context: String
    }
    let runtime = "synthetic-codex"
    let message = "synthetic first-turn interruption"
    let attachment = home.appendingPathComponent("first-turn-attachment.txt")
    let attachmentBytes = Data("synthetic first-turn attachment".utf8)
    let draftFile = home.appendingPathComponent("first-turn-draft.json")
    let receiptFile = home.appendingPathComponent("first-turn-created.txt")
    let pendingFile = home.appendingPathComponent("first-turn-pending.json")
    let model = ModelSelection.native(providerId: "openai", modelId: "synthetic-native")
    let device = DeviceStore(transport: transport)
    device.applyList(try transport.list())
    let client = device.composerInputs
    func wait(_ detail: String, _ condition: () -> Bool) throws {
        let deadline = Date().addingTimeInterval(8)
        while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        guard condition() else { throw TransportError.rejected(detail) }
    }
    client.poll(force: true)
    try wait("B14 fixture could not load composer state") { client.state != nil && client.ownerID != nil }
    let owner = client.ownerID!
    let choices = ComposerTargetChoices(runtimeId: runtime, runtimeOwnerId: owner,
        choices: [.init(ownerId: owner, runtimeId: runtime, choice: .init(model: model, effort: "medium", permissionMode: nil))], choiceEdited: true)

    if phase == "reopen" {
        let draft = try JSONDecoder().decode(Draft.self, from: Data(contentsOf: draftFile))
        let created = try String(contentsOf: receiptFile, encoding: .utf8)
        let wire = try String(contentsOf: home.appendingPathComponent("wire.jsonl"), encoding: .utf8)
        let records = try wire.split(separator: "\n").map { try JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any] ?? [:] }
        let sends = records.filter { $0["method"] as? String == "turn/start" }
        guard sends.count == 1, records.filter({ $0["method"] as? String == "thread/start" }).count == 1,
              let params = sends.first?["params"] as? [String: Any], let native = params["threadId"] as? String,
              created.hasSuffix(":" + native),
              let items = params["input"] as? [[String: Any]],
              items.contains(where: { ($0["text"] as? String)?.contains(message) == true }) else {
            throw TransportError.rejected("B14 fixture did not observe one native creation and one matching send")
        }
        guard let recovered = client.draft(draft.id), recovered.text == message,
              let recoveredAttachment = recovered.attachments.first, recovered.attachments.count == 1,
              try Data(contentsOf: recoveredAttachment) == attachmentBytes else {
            throw TransportError.rejected("B14 could not cold-read the original input and attachment")
        }
        if FileManager.default.fileExists(atPath: pendingFile.path) {
            let saved = try JSONDecoder().decode(SavedComposerWorkspace.self, from: Data(contentsOf: pendingFile))
            guard saved.pendingPromotions?[created]?.inputID == draft.id else {
                throw TransportError.rejected("B14 fixture did not persist the original pending promotion")
            }
            let drafts = ComposerDrafts(device: device)
            drafts.restore(saved)
            try wait("B14 cold start did not finish the saved pending promotion") { client.pendingPromotions.isEmpty }
        }
        let associations = client.state?.creations.filter { $0.conversationId == created && $0.ownerId == owner } ?? []
        guard associations.count == 1, UUID(uuidString: associations[0].inputId) == draft.id,
              client.inputID(for: created) == draft.id, client.targetChoices(for: created) == choices else {
            throw TransportError.rejected("B14 accepted first turn has no matching cold-start association and target")
        }
        print("PASS B14 cold start: one native dispatch, one creation, input identity, target and attachment recovered")
        return
    }

    try attachmentBytes.write(to: attachment, options: .atomic)
    let store = ConversationStore(device: device)
    guard store.createConversation(runtimeID: runtime, cwd: home.path) else {
        throw TransportError.rejected("B14 fixture could not create a draft")
    }
    let input = ComposerModel()
    input.restoreSavedDraft(.init(text: message, attachments: [attachment]))
    let draft = Draft(id: input.id, context: store.unsentContextID)
    client.bind(draft.context, input: input)
    try wait("B14 fixture could not commit draft input") {
        client.inputID(for: draft.context) == input.id && client.pendingBinding(draft.context) == nil && !client.isDirty(input.id)
    }
    client.captureTarget(input.id, choices: choices)
    try JSONEncoder().encode(draft).write(to: draftFile, options: .atomic)
    transport.firstTurnReplyForCheck = { reply in
        guard case .sent = reply.turn, let id = reply.created.snapshot?.conversation.id,
              (try? Data(id.utf8).write(to: receiptFile, options: .atomic)) != nil else { _exit(2) }
        if phase == "before-publication" { _exit(0) }
    }
    if phase == "before-promotion" || phase == "saved-promotion" {
        store.beforeCreatedIdentityForCheck = { identity in
            if phase == "saved-promotion" {
                client.restorePromotion(identity.id, value: .init(inputID: draft.id, runtimeID: runtime, choices: choices))
                let drafts = ComposerDrafts(device: device)
                guard (try? JSONEncoder().encode(drafts.saved).write(to: pendingFile, options: .atomic)) != nil else { _exit(2) }
            }
            _exit(0)
        }
    }
    let catalog = [RuntimeModel(selection: model, name: "Synthetic", reasoningEfforts: [])]
    let next = resolveNextTurn(input: NextTurnInput(runtimeId: runtime,
        runtimeType: device.runtimeTypes.first { $0.id == .codex166 }, providers: [], catalog: RuntimeModelCatalog.preview(catalog).observation, turnSettings: [],
        conversationRuntimeId: runtime, modelRecordKey: nil, kept: .init(model: model), runtimeChoices: nil,
        newConversation: .chosen(choice: .init(model: model))))
    store.checkAccess.started = true
    var accepted: String?
    guard store.submit(.init(text: message, attachments: [attachment.path], next: next), via: .send(input: input), completion: {
        if case .accepted(let id, _) = $0 { accepted = id }
    }) == .started else {
        throw TransportError.rejected("B14 fixture could not start the first turn")
    }
    try wait("B14 fixture did not observe acceptance") { accepted != nil }
    guard phase == "normal", let accepted else { throw TransportError.rejected("B14 fixture missed the interruption gate") }
    try wait("B14 normal control could not commit the association") { client.state?.creations.contains(where: { $0.conversationId == accepted }) == true }
}
#endif
