import assert from "node:assert/strict";
import {
  mkdir,
  mkdtemp,
  rm,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { encodeCohubModelKey, readSessionHistoryPage } from "../../resources/cohub_history.mjs";
import { extractSpaceMentions } from "../../resources/cohub_rpc.mjs";
import { bridgeFor } from "./cohub-bridge.mjs";

test("client message IDs become message identity confirmations when the input enters the session", async (t) => {
  const frames = [];
  const bridge = bridgeFor({}, {
    async prompt(payload) {
      return {
        session: { id: "session", activeTurn: null },
        turn: { id: "direct", status: "running", sequence: 1, userText: payload.text },
      };
    },
  });
  t.after(() => bridge.shutdown());
  bridge.compactStream = true;
  bridge.emit = (frame) => frames.push(frame);

  await bridge.submitPrompt({ text: "direct evidence", clientMessageId: "submission:1:nonce" });

  const expected = [{ previousId: "submission:1:nonce", currentId: "cohub-user:direct" }];
  assert.deepEqual(frames.at(-1).update.messageIdentityConfirmations, expected);
  assert.deepEqual(bridge.snapshot().messageIdentityConfirmations, expected);
  assert.equal(bridge.snapshot().messages.at(-1).id, "cohub-user:direct");
});

test("streams a shared Cohub queue, promotes its head and controls it by server turn ID", async (t) => {
  const sent = [];
  const frames = [];
  let events;
  let created;
  const turn = (id, sequence, status = "queued") => ({ id, sequence, status, userText: id });
  const head = turn("web", 1, "running");
  const bridge = bridgeFor({
    subscribeGeneration(handlers) { events = handlers; return () => {}; },
    on(event, handler) { assert.equal(event, "turn.created"); created = handler; return () => {}; },
    async steerTurn(id) { sent.push(["steer", id]); return { turn: turn(id, 3, "merged"), affectedTurns: [] }; },
    async cancelTurn(id) { sent.push(["remove", id]); return { turn: turn(id, 4, "cancelled") }; },
    async abort({ turnId }) { sent.push(["abort", turnId]); return { ok: true }; },
  }, {
    async prompt(payload) {
      sent.push([payload.intent, payload.clientMessageId]);
      return { session: { id: "session", activeTurn: head }, turn: turn("ours", 4) };
    },
  });
  t.after(() => bridge.shutdown());
  bridge.compactStream = true;
  bridge.emit = (frame) => frames.push(frame);
  t.mock.method(bridge, "reconcile", () => {});
  bridge.subscribeSession();
  events.turnUpdated({ turn: head });
  events.turnUpdated({ turn: turn("cli", 3) });
  created({ payload: { turn: turn("mobile", 2) } });
  assert.deepEqual(frames.at(-1).update.queuedMessages.map(({ text }) => text), ["mobile", "cli"]);
  assert.equal(bridge.snapshot().messages.some(({ id }) => id === "cohub-user:mobile"), false);
  assert.deepEqual(bridge.snapshot().queuedMessages, frames.at(-1).update.queuedMessages);

  await bridge.submitPrompt({ text: "ours", clientMessageId: "client-submission" });
  assert.equal(frames.at(-1).update.queuedMessages.at(-1).submissionId, "client-submission");
  await bridge.editQueuedTurn("steer_turn", "cli");
  await bridge.editQueuedTurn("cancel_turn", "ours");
  events.turnUpdated({ turn: turn("ours", 4) });
  assert.deepEqual(frames.at(-1).update.queuedMessages.map(({ text }) => text), ["mobile"]);

  await bridge.cancel();
  assert.equal(frames.at(-1).update.activeTurnStatus, "abort_requested");
  await bridge.cancel();
  events.turnUpdated({ turn: turn("mobile", 2, "running") });
  assert.deepEqual(frames.at(-1).update.queuedMessages, []);
  assert.equal(frames.at(-1).update.userMessage.id, "cohub-user:mobile");
  assert.equal(bridge.snapshot().messages.at(-1).id, "cohub-user:mobile");
  assert.deepEqual(sent, [["followup", "client-submission"], ["steer", "cli"], ["remove", "ours"], ["abort", "web"]]);
});

test("queued steers update immediately from prompts, queue edits and realtime events", async (t) => {
  let events;
  const frames = [];
  const head = { id: "head", status: "running", sequence: 1, userText: "Working" };
  const bridge = bridgeFor({
    subscribeGeneration(handlers) { events = handlers; return () => {}; },
    async steerTurn(id) { return { turn: { id, status: "queued" } }; },
  }, {
    async prompt(payload) {
      assert.equal(payload.intent, "steer");
      assert.equal(payload.clientMessageId, "steer-submission");
      return { session: { id: "session", activeTurn: head }, turn: { id: "steer", status: "queued", sequence: 4 } };
    },
  });
  t.after(() => bridge.shutdown());
  bridge.compactStream = true;
  bridge.emit = (frame) => frames.push(frame);
  t.mock.method(bridge, "reconcile", () => {});
  bridge.subscribeSession();
  events.turnUpdated({ turn: head });
  for (const [id, sequence] of [["web", 2], ["mobile", 3]]) {
    events.turnUpdated({ turn: { id, status: "queued", sequence, userText: id, intent: "followup" } });
  }
  const latest = () => frames.at(-1).update.queuedMessages;
  const statuses = () => latest().map(({ pendingSteer }) => pendingSteer);
  assert.deepEqual(statuses(), [false, false]);

  const { turnId } = await bridge.submitPrompt({ text: "Steer", clientMessageId: "steer-submission" }, "steer");
  assert.equal(turnId, "steer");
  assert.equal(latest()[2].submissionId, "steer-submission");
  assert.deepEqual(statuses(), [false, false, true]);
  assert.deepEqual(bridge.snapshot().messages.map(({ id }) => id), ["cohub-user:head"]);

  await bridge.editQueuedTurn("steer_turn", "web");
  assert.deepEqual(statuses(), [true, false, true]);
  events.turnUpdated({ turn: { id: "mobile", intent: "steer" } });
  events.turnUpdated({ turn: { id: "mobile", status: "queued" } });
  assert.deepEqual(statuses(), [true, true, true]);
  assert.deepEqual(latest().map(({ text }) => text), ["web", "mobile", "Steer"]);
  events.turnUpdated({ turn: { id: "external", status: "queued", sequence: 5, userText: "External",
    meta: { dispatchIntent: "steer" } } });
  events.turnUpdated({ turn: { id: "external", meta: { clientMessageId: "external-submission" } } });
  assert.equal(latest()[3].submissionId, "external-submission");
  assert.equal(latest()[3].pendingSteer, true);
});

test("reconnect reads the full queue behind the active turn through recent pages", async (t) => {
  const head = { id: "active", status: "running", sequence: 1, userText: "Current" };
  const queued = Array.from({ length: 6 }, (_, i) =>
    ({ id: `q${i + 1}`, status: "queued", sequence: i + 2, userText: `Queued ${i + 1}` }));
  const list = t.mock.fn(async ({ cursor }) => cursor == null
    ? { turns: queued.slice(2).toReversed(), hasMore: true, nextCursor: 3 }
    : { turns: [queued[1], queued[0], head], hasMore: false });
  const bridge = bridgeFor({
    async get() { return { session: { id: "session", activeTurn: head } }; },
    turns: { listPaginated: list },
  });
  t.after(() => bridge.shutdown());
  bridge.headSequence = 1;
  bridge.baseMessages = [{ id: "cohub-user:active", role: "user", blocks: [] }];
  bridge.baseExecutions = { records: [{ id: "cohub-turn:active", message_ids: ["cohub-user:active"], outcome: null }] };
  bridge.reconcile();
  await bridge.historyRefresh;
  assert.equal(list.mock.callCount(), 2);
  assert.equal(list.mock.calls[1].arguments[0].cursor, 3);
  assert.deepEqual(bridge.streamUpdate().queuedMessages.map(({ text }) => text), queued.map(({ userText }) => userText));
  assert.deepEqual(bridge.snapshot().messages.map(({ id }) => id), ["cohub-user:active"]);
});

test("live snapshots keep one fork origin at the anchor as child turns arrive", async (t) => {
  const anchor = {
    id: "anchor", sourceSessionId: "root", sourceTurnId: "anchor", sequence: 1,
    status: "completed", userText: "Inherited question", assistantText: "Inherited reply",
    intermediateIndex: { messagesObjectKey: "anchor-archive" },
  };
  const child = { id: "new", sessionId: "session", sequence: 2, status: "running", userText: "New question" };
  let turns = [anchor];
  const archive = t.mock.fn(async () => ({ messages: [] }));
  const session = {
    async get() { return { session: { id: "session", spaceId: "space", activeTurn: turns[1] } }; },
    turns: {
      async listPaginated() { return { turns, hasMore: false }; },
      intermediate: { get: archive },
    },
  };
  const bridge = bridgeFor(session);
  t.after(() => bridge.shutdown());
  const list = t.mock.fn(async () => ({
    forks: [{
      spaceId: "space", childSessionId: "session", parentSessionId: "parent", parentTitle: "Immediate parent",
      depth: 2, anchorTurnId: "anchor", anchorSourceSessionId: "root", anchorSequence: 1,
    }],
  }));
  bridge.client.space = () => ({ session: () => session, sessions: { list } });
  const snapshots = [];
  bridge.emitSnapshot = (error) => snapshots.push(bridge.snapshot(error));
  const prefix = ["cohub-user:anchor", "cohub-assistant:anchor", "cohub-fork-origin:session"];

  bridge.reconcile();
  await bridge.historyRefresh;
  assert.deepEqual(snapshots[0].messages.map(({ id }) => id), prefix);
  assert.equal(snapshots[0].forkParentId, "test-runtime:space/parent");
  turns = [anchor, child];
  bridge.reconcile();
  await bridge.historyRefresh;
  assert.deepEqual(snapshots[1].messages.map(({ id }) => id), [...prefix, "cohub-user:new"]);
  assert.deepEqual(snapshots[1].messages[2], snapshots[0].messages[2]);
  assert.equal(bridge.streamUpdate().forkParentId, snapshots[0].forkParentId);
  assert.ok(snapshots[1].executions.records.every(({ message_ids }) => !message_ids.includes(prefix[2])));
  assert.equal(snapshots[1].messages[0].branch_point, "anchor");
  assert.equal(snapshots[1].messages[3].branch_point, null);
  assert.equal(list.mock.callCount(), 1);
  assert.equal(archive.mock.callCount(), 1);
});

test("full and compact live snapshots include session initiator", async (t) => {
  let attribution = { meta: { requestSource: { turnId: "caller" } } };
  const bridge = bridgeFor({
    async get() { return { session: { id: "session", ...attribution } }; },
    turns: { async listPaginated() { return { turns: [], hasMore: false }; } },
  });
  t.after(() => bridge.shutdown());
  await bridge.reloadHistory();
  assert.equal(bridge.snapshot().initiator, "agent");
  assert.equal(bridge.streamUpdate().initiator, "agent");
  attribution = { initiator: "automation", meta: { fork: true } };
  await bridge.reloadHistory();
  assert.equal(bridge.snapshot().initiator, "automation");
  assert.equal(bridge.streamUpdate().initiator, "automation");
});

test("interactive creation and follow-up carry the human source through Space Prompt", async (t) => {
  const requests = [];
  let session;
  const bridge = bridgeFor({
    async get() { return { session }; },
    turns: { async listPaginated() { return { turns: [], hasMore: false }; } },
    subscribeGeneration() { return () => {}; },
  }, {
    async prompt(body) {
      requests.push(body);
      const source = body.source ?? "public_api";
      if (!body.sessionId) session = { id: "session", spaceId: "space", source, meta: {} };
      return { session, turn: { id: `turn-${requests.length}`, status: "completed", meta: { source } } };
    },
  });
  t.after(() => bridge.shutdown());
  bridge.sessionId = null;
  await bridge.submitPrompt({ text: "first", source: "desktop" });
  assert.equal(requests[0].source, "desktop");
  assert.equal(bridge.snapshot().initiator, "human");
  await bridge.submitPrompt({ text: "next", source: "desktop" });
  assert.equal(requests[1].sessionId, "session");
  assert.equal(requests[1].source, "desktop");
  await bridge.reloadHistory();
  assert.equal(bridge.streamUpdate().initiator, "human");

  bridge.sessionId = null;
  await bridge.submitPrompt({ text: "background" });
  assert.equal(requests[2].source, undefined);
  assert.equal(bridge.snapshot().initiator, "automation");
});

test("prompts keep model and provider separators inside the selected fields", async (t) => {
  const prompt = t.mock.fn(async () => ({ session: { id: "session" }, turn: { id: "turn", status: "completed" } }));
  const bridge = bridgeFor({}, { prompt });
  t.mock.method(bridge, "reconcile", () => {});
  t.after(() => bridge.shutdown());
  await bridge.submitPrompt({ text: "hello", model: encodeCohubModelKey("p::edge", "a::b", "h::local") });
  const [payload] = prompt.mock.calls[0].arguments;
  assert.equal(payload.harness, "h::local");
  assert.equal(payload.provider, "p::edge");
  assert.equal(payload.model, "a::b");
  await assert.rejects(bridge.submitPrompt({ text: "hello", model: "cohub::v3.invalid" }), /模型标识无效/);
  assert.equal(prompt.mock.calls.length, 1);
});

test("a chosen Cohub model names its Harness, and only an unchosen model continues the session's", async (t) => {
  const prompt = t.mock.fn(async () => ({ session: { id: "session" }, turn: { id: "turn", status: "completed" } }));
  const bridge = bridgeFor({}, { prompt });
  t.mock.method(bridge, "reconcile", () => {});
  t.after(() => bridge.shutdown());
  await bridge.submitPrompt({ text: "hello", model: encodeCohubModelKey("cohub", "claude-opus-5-5") });
  await bridge.submitPrompt({ text: "hello" });
  const [cloud, unchosen] = prompt.mock.calls.map((call) => call.arguments[0]);
  assert.equal(cloud.harness, "cohub");
  assert.equal("harness" in unchosen, false);
});

test("following the session's current model leaves the model and Harness to Cohub", async (t) => {
  const prompt = t.mock.fn(async () => ({ session: { id: "session" }, turn: { id: "turn", status: "completed" } }));
  const bridge = bridgeFor({}, { prompt });
  t.mock.method(bridge, "reconcile", () => {});
  t.after(() => bridge.shutdown());
  const user = (model) => ({
    role: "user",
    turn_settings: { modelSelection: { native: { provider_id: "anthropic", model_id: model } } },
  });
  const recorded = encodeCohubModelKey("anthropic", "claude-opus-5-5", "claude");
  const older = encodeCohubModelKey("cohub", "claude-opus-5-5");
  bridge.baseMessages = [user(older), { role: "assistant" }, user(recorded), { role: "assistant" }];
  await bridge.submitPrompt({ text: "hello", model: recorded, effort: "high" });
  await bridge.submitPrompt({ text: "hello", model: older });
  const [current, chosen] = prompt.mock.calls.map((call) => call.arguments[0]);
  assert.deepEqual(["model", "provider", "harness"].filter((key) => key in current), []);
  assert.equal(current.thinkingLevel, "high");
  assert.deepEqual([chosen.harness, chosen.model], ["cohub", "claude-opus-5-5"]);
});

test("rejects target and permission mismatches before the SDK prompt", async (t) => {
  const calls = [];
  const bridge = bridgeFor({});
  bridge.client.space = (id) => ({
    async prompt(payload) {
      calls.push({ id, model: payload.model, approvalMode: payload.approvalMode });
      return { session: { id: "session" }, turn: { id: "turn", status: "completed" } };
    },
    async getRuntime() {
      return { kind: "local", runtimeId: "rt-9", capabilities: {
        models: [{ harness: "claude", provider: "test", id: "space-model" }],
        approvalModes: { claude: ["read_only"] },
      } };
    },
  });
  t.mock.method(bridge, "reconcile", () => {});
  t.after(() => bridge.shutdown());
  const params = { text: "hello", harness: "claude", model: encodeCohubModelKey("test", "other-model", "claude") };
  await assert.rejects(bridge.submitPrompt({ ...params, expectedSpaceId: "other", expectedRuntimeId: "rt-9" }), /Space/);
  await assert.rejects(bridge.submitPrompt({ ...params, expectedSpaceId: "space", expectedRuntimeId: "rt-10" }), /注册/);
  const scoped = { ...params, model: encodeCohubModelKey("test", "space-model", "claude"),
    expectedSpaceId: "space", expectedRuntimeId: "rt-9" };
  await assert.rejects(bridge.submitPrompt({ ...scoped, approvalMode: "full_access" }), /权限/);
  assert.deepEqual(calls, []);
  await bridge.submitPrompt({ ...scoped, approvalMode: "read_only" });
  assert.deepEqual(calls, [{ id: "space", model: "space-model", approvalMode: "read_only" }]);
});

test("a native model refusal identifies the requested model and Space", async (t) => {
  const refusal = Object.assign(new Error("requested model is unavailable"), { status: 400 });
  const prompt = t.mock.fn(async () => { throw refusal; });
  const bridge = bridgeFor({}, { prompt, getRuntime: async () => ({
    runtimeId: "rt-9", capabilities: { models: [] },
  }) });
  t.after(() => bridge.shutdown());
  const params = {
    text: "hello", harness: "claude", model: encodeCohubModelKey("test-provider", "other-model", "claude"),
    expectedSpaceId: "space", expectedRuntimeId: "rt-9",
  };
  await assert.rejects(bridge.submitPrompt(params), {
    code: "prompt_not_sent",
    message: /Space「space」.*claude.*test-provider.*other-model.*requested model is unavailable/,
    cause: refusal,
  });
  assert.equal(prompt.mock.calls.length, 1);
  assert.equal(prompt.mock.calls[0].arguments[0].model, "other-model");
});

test("a 4xx prompt refusal is not sent, while timeouts, conflicts and server errors stay indeterminate", async (t) => {
  for (const [status, code] of [[400, "prompt_not_sent"], [402, "prompt_not_sent"], [408, undefined], [409, undefined], [503, undefined]]) {
    const body = { billing: { status: "blocked" } };
    const failure = Object.assign(new Error("claude-opus-5-5 is not available on Claude Code"), { status, body });
    const bridge = bridgeFor({}, { prompt: async () => { throw failure; } });
    t.after(() => bridge.shutdown());
    const error = await bridge.submitPrompt({ text: "hello" }).then(() => assert.fail("rejected"), (error) => error);
    assert.equal(error.code, code, `HTTP ${status}`);
    assert.equal(error.message, failure.message);
    assert.equal(error.body, body);
  }
});

test("stop cancels the active queued turn, then aborts it if the server already started it", async (t) => {
  const actions = [];
  const bridge = bridgeFor({
    async cancelTurn(id) {
      actions.push(["cancel", id]);
      throw Object.assign(new Error("conflict"), { status: 409 });
    },
    turns: { async get(id) { return { turn: { id, status: "running" } }; } },
    async abort({ turnId }) { actions.push(["abort", turnId]); },
  });
  t.mock.method(bridge, "reconcile", () => {});
  t.after(() => bridge.shutdown());
  bridge.setCurrentTurn({ id: "ours", status: "queued" });
  await bridge.cancel();
  assert.deepEqual(actions, [["cancel", "ours"], ["abort", "ours"]]);
});

test("helper shutdown disconnects without canceling an active turn", async () => {
  const actions = [];
  const bridge = bridgeFor({
    subscribeGeneration() { return () => actions.push("unsubscribe"); },
    async cancelTurn() { actions.push("cancel"); },
    async abort() { actions.push("abort"); },
  });
  bridge.client.disconnect = async () => actions.push("disconnect");
  bridge.subscribeSession();
  bridge.setCurrentTurn({ id: "ours", status: "queued" });

  await bridge.shutdown();

  assert.deepEqual(actions, ["unsubscribe", "disconnect"]);
});

test("image prompts use the durable publicUrl from the upload response", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "velune-cohub-rpc-test-"));
  t.after(() => rm(directory, { recursive: true }));
  const path = join(directory, "image.png");
  await writeFile(path, "test image bytes");
  const publicUrl = "https://cohub.example/attachment.png";
  const upload = t.mock.fn(async () => ({ publicUrl, objectKey: "attachment" }));
  const bridge = bridgeFor({}, { publicAssets: { uploadChatAttachment: upload } });
  const blocks = await bridge.buildContent({ images: [{ path }] });
  assert.deepEqual(blocks, [{ type: "image", source: { type: "url", url: publicUrl } }]);
  const [request] = upload.mock.calls[0].arguments;
  assert.equal(request.mimeType, "image/png");
  assert.equal(request.spaceId, "space");
  assert.equal(request.sessionId, "session");
  assert.equal(await request.file.text(), "test image bytes");
});

test("delivers ordinary files to the Space before prompt and reopens them as attachments", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "velune-cohub-files-"));
  t.after(() => rm(directory, { recursive: true }));
  const names = ["first", "second"];
  const payloads = [Buffer.from([0, 0xff, 0x25, 0x0a]), Buffer.from("second")];
  const paths = [];
  for (const [index, name] of names.entries()) {
    await mkdir(join(directory, name));
    paths.push(join(directory, name, "资料.bin"));
    await writeFile(paths.at(-1), payloads[index]);
  }

  const session = { id: "session", spaceId: "space" };
  const savedTurns = [];
  const sessionClient = {
    async get() { return { session }; },
    turns: { async listPaginated() { return { turns: savedTurns, hasMore: false }; } },
  };
  const uploaded = new Map();
  let entries, sandboxFiles, mode = "ok";
  t.mock.method(globalThis, "fetch", async (url, { method, body, headers }) => {
    assert.equal(method, "PUT");
    assert.equal(headers["content-type"], "application/octet-stream");
    const id = new URL(url).pathname.split("/").at(-1);
    uploaded.set(id, Buffer.from(await body.arrayBuffer()));
    return new Response(null, { status: mode === "putRejected" ? 403 : 200 });
  });
  const bridge = bridgeFor(sessionClient, {
    files: {
      async createUpload(input) {
        assert.deepEqual(input.destination, { kind: "sandbox_tmp", sessionId: "session" });
        entries = input.entries;
        return { uploadId: "upload", entries: entries.map(({ id }) => ({
          id, uploadUrl: `https://blob.invalid/${id}`, headers: { "content-type": "application/octet-stream" },
        })) };
      },
      async completeUpload(id, input) {
        assert.equal(id, "upload");
        assert.deepEqual(input.entries, entries.map(({ id }) => ({ id })));
        assert.deepEqual(entries.map(({ id }) => uploaded.get(id)), payloads);
        sandboxFiles = entries.map(({ relativePath, size }) => ({ path: `/tmp/uploads/upload/${relativePath}`, size }));
        assert.equal(new Set(sandboxFiles.map(({ path }) => path)).size, paths.length);
        return { ok: true, uploaded: mode === "incomplete" ? sandboxFiles.slice(0, 1) : sandboxFiles.toReversed() };
      },
    },
    async prompt({ content }) {
      assert.deepEqual(content.map(({ type }) => type), ["text", "text"]);
      assert.equal(content[0].text, "请读附件");
      assert.equal(content[1].text, ["Files:", ...sandboxFiles.map(({ path }) => `- \`${path}\``)].join("\n"));
      assert.ok(!JSON.stringify(content).includes(directory));
      const turn = { id: "sent", sequence: 1, status: "running", userContent: content };
      savedTurns.push(turn);
      return { session, turn };
    },
  });
  t.after(() => bridge.shutdown());
  const { turnId } = await bridge.submitPrompt({ text: "请读附件", stagedFiles: await bridge.stageFiles(paths) });
  assert.equal(turnId, "sent");
  const expectedBlocks = [
    { kind: "text", text: "请读附件" },
    ...sandboxFiles.map(({ path, size }) => ({ kind: "file", path, bytes: size })),
  ];
  assert.deepEqual(bridge.snapshot().messages.find(({ role }) => role === "user").blocks, expectedBlocks);

  savedTurns[0] = { ...savedTurns[0], status: "completed", totalUsage: { input: 1 } };
  bridge.client.user = { async getSession() { return { session, space: { id: "space" } }; } };
  bridge.client.space = (() => {
    const space = bridge.client.space;
    return (...args) => ({ ...space(...args), sessions: { async list() { return { forks: [] }; } } });
  })();
  const cold = await readSessionHistoryPage({ nativeId: "space/session", runtimeId: "test-runtime" }, bridge.client);
  assert.deepEqual(cold.history.messages.find(({ role }) => role === "user").blocks, expectedBlocks);

  mode = "incomplete";
  await assert.rejects(bridge.stageFiles(paths), /未确认全部附件已落盘/);
  mode = "putRejected";
  await assert.rejects(bridge.stageFiles(paths), /上传失败：HTTP 403/);
});

test("extractSpaceMentions parses, unescapes, and deduplicates Cohub space links", () => {
  assert.deepEqual(extractSpaceMentions("plain text with @user"), []);
  const text =
    "Check @[context](cohub://spaces/f6834c29-624e-4b35-bac2-54e13e45e7c4), " +
    "@[模型 \\[dev\\]](cohub://spaces/bcc91ff9-46c2-4f77-8d08-351e6fdf31ca), and " +
    "@[context](cohub://spaces/f6834c29-624e-4b35-bac2-54e13e45e7c4) again.";
  assert.deepEqual(extractSpaceMentions(text), [
    {
      uri: "cohub://spaces/f6834c29-624e-4b35-bac2-54e13e45e7c4",
      href: "/spaces/f6834c29-624e-4b35-bac2-54e13e45e7c4",
      type: "space",
      label: "context",
      spaceId: "f6834c29-624e-4b35-bac2-54e13e45e7c4",
    },
    {
      uri: "cohub://spaces/bcc91ff9-46c2-4f77-8d08-351e6fdf31ca",
      href: "/spaces/bcc91ff9-46c2-4f77-8d08-351e6fdf31ca",
      type: "space",
      label: "模型 [dev]",
      spaceId: "bcc91ff9-46c2-4f77-8d08-351e6fdf31ca",
    },
  ]);
});

test("buildContent and submitPrompt attach _meta.mentions only when space links exist", async (t) => {
  const prompts = [];
  const session = {
    subscribeGeneration() {
      return () => {};
    },
    turns: { async list() { return { turns: [] }; } },
  };
  const bridge = bridgeFor(session, {
    async prompt(payload) {
      prompts.push(payload);
      return {
        session: { id: "session", title: "Test" },
        turn: { id: "turn-1", status: "queued" },
      };
    },
  });
  t.mock.method(bridge, "reconcile", () => {});
  t.after(() => bridge.shutdown());

  assert.deepEqual(await bridge.buildContent({ text: "hello world" }), [
    { type: "text", text: "hello world" },
  ]);

  const mentionText = "Compare @[Home](cohub://spaces/ff02a41c-c022-4ae4-8931-dda1599afe02)";
  await bridge.submitPrompt({ text: mentionText }, "followup");
  assert.equal(prompts.length, 1);
  assert.deepEqual(prompts[0].content, [
    {
      type: "text",
      text: mentionText,
      _meta: {
        mentions: [
          {
            uri: "cohub://spaces/ff02a41c-c022-4ae4-8931-dda1599afe02",
            href: "/spaces/ff02a41c-c022-4ae4-8931-dda1599afe02",
            type: "space",
            label: "Home",
            spaceId: "ff02a41c-c022-4ae4-8931-dda1599afe02",
          },
        ],
      },
    },
  ]);
});
