import assert from "node:assert/strict";
import { test } from "node:test";
import { readSessionHistoryPage } from "../../resources/cohub_history.mjs";
import { LiveBridge } from "../../resources/cohub_rpc.mjs";
import { bridgeFor } from "./cohub-bridge.mjs";

test("generation subscription recovers a snapshot and keeps intermediate output across message boundaries", async (t) => {
  const session = { subscribeGeneration() { return () => {}; } };
  let onConnection;
  const bridge = bridgeFor(session, { onConnection(handler) {
    onConnection = handler;
    return () => { onConnection = null; };
  } });
  const subscribe = t.mock.method(session, "subscribeGeneration");
  const reconcile = t.mock.method(bridge, "reconcile", () => {});
  bridge.subscribeSession();
  t.after(() => bridge.shutdown());
  const [handlers, options] = subscribe.mock.calls[0].arguments;
  assert.deepEqual(options, { recover: true });
  handlers.state({
    state: { turnId: "external", status: "streaming", contentBlocks: [{ type: "text", text: "reply" }] },
    intermediateMessages: [{ content: [{ type: "text", text: "working" }] }],
  });
  assert.deepEqual(bridge.streamingBlocks.map((block) => block.text), ["working", "reply"]);
  assert.equal(bridge.turnRunning, true);
  onConnection({ state: "open" });
  onConnection({ state: "closed" });
  onConnection({ state: "open" });
  handlers.finalized({ turn: { id: "external", status: "completed" } });
  assert.deepEqual(reconcile.mock.calls.map((call) => call.arguments), [[], [{ id: "external", status: "completed" }, "external", null, true]]);
});

for (const source of ["finalized", "turnUpdated", "error", "late partial turnUpdated"]) {
  test(`keeps billing detail from a live ${source} event when the turn read has no reason`, async (t) => {
    const running = { id: "turn", status: "running", userText: "Cloud prompt" };
    const interrupted = { ...running, status: "interrupted", stopReason: "aborted", errorMessage: null, summary: null };
    const billing = {
      status: "blocked", netUsd: -0.25,
      conversion: { level: "hard", reason: "balance_not_positive", message: "A positive balance is required to continue." },
    };
    let activeTurn = running;
    let persisted = running;
    let handlers;
    const session = {
      async get() { return { session: { id: "session", activeTurn } }; },
      subscribeGeneration(value) {
        handlers = value;
        return () => {};
      },
      turns: {
        async listPaginated() { return { turns: [persisted], hasMore: false }; },
        async get() { return { turn: persisted }; },
      },
    };
    const bridge = bridgeFor(session);
    const snapshots = [];
    bridge.emitSnapshot = (error) => snapshots.push(bridge.snapshot(error));
    t.after(() => bridge.shutdown());
    await bridge.reloadHistory();
    bridge.subscribeSession();

    const errorEvent = {
      message: "Generation failed",
      rawEvent: { type: "session.turn.error", payload: { turnId: "turn", billing } },
    };
    const billingTurn = { ...interrupted, summary: { reason: "billing", billing } };
    if (source === "error") {
      handlers.error(errorEvent);
      await bridge.historyRefresh;
      assert.equal(bridge.snapshot().turnRunning, true);
      assert.match(bridge.snapshot().messages.at(-1).blocks[0].detail, /余额不足/);
      assert.equal(bridge.snapshot().executions.records[0].outcome, null);
    }

    activeTurn = null;
    persisted = source === "finalized" ? running : interrupted;
    if (source === "late partial turnUpdated") {
      await bridge.reloadHistory();
      assert.equal(bridge.snapshot().executions.records[0].outcome, "cancelled");
      handlers.turnUpdated({ turn: { id: billingTurn.id, summary: billingTurn.summary } });
    } else {
      handlers[source === "turnUpdated" ? "turnUpdated" : "finalized"]({
        turn: source === "error" ? interrupted : billingTurn,
      });
    }
    await bridge.historyRefresh;
    persisted = interrupted;
    handlers.turnUpdated({ turn: billingTurn });
    handlers.error(errorEvent);
    await bridge.historyRefresh;
    handlers.error({ ...errorEvent, rawEvent: { ...errorEvent.rawEvent, payload: { billing } } });
    await bridge.historyRefresh;
    await bridge.reloadHistory();

    const final = bridge.snapshot();
    assert.equal(final.turnRunning, false);
    assert.equal(final.executions.records[0].outcome, "failed");
    assert.deepEqual(final.messages.map((message) => message.id), ["cohub-user:turn", "cohub-error:turn"]);
    for (const snapshot of [...snapshots, final]) {
      const failures = snapshot.messages.flatMap((message) => message.blocks.filter((block) => block.kind === "runtimeFailure"));
      assert.equal(failures.length, 1);
      assert.match(failures[0].detail, /余额不足\nA positive balance is required to continue\.\n账户余额 -0\.25 USD/);
    }
  });
}

for (const initiallyActive of [true, false]) {
  test(initiallyActive
    ? "attaches to an active external turn and reconciles the completed transcript"
    : "projects a new external turn while connected and reconciles the completed transcript", async (t) => {
    const text = (value) => [{ type: "text", text: value }];
    const running = {
      id: "external", sequence: 1, status: "running", userContent: text("Cloud prompt"),
      createdAt: "2026-12-01T12:00:00Z",
      meta: { origin: { spaceId: "origin-space", sessionId: "origin-session", title: "Origin" } },
    };
    const completed = { ...running, status: "completed", assistantContent: text("Final reply"), totalUsage: { output: 4 } };
    let activeTurn = initiallyActive ? running : null;
    let persisted = initiallyActive ? [running] : [];
    let handlers;
    const getTurn = t.mock.fn(async () => ({ turn: activeTurn ?? completed }));
    const session = {
      async get() { return { session: { id: "session", activeTurn } }; },
      subscribeGeneration(value, options) {
        assert.equal(options.recover, true);
        handlers = value;
        return () => {};
      },
      turns: {
        async listPaginated() { return { turns: persisted, hasMore: false }; },
        get: getTurn,
      },
    };
    const bridge = bridgeFor(session);
    bridge.client.references = { async query() {
      return { references: activeTurn ? [] : [{
        kind: "turn_trigger", sourceType: "turn", sourceId: "external",
        meta: { targetSpaceId: "child-space", targetSessionId: "child-session" },
      }] };
    } };
    t.after(() => bridge.shutdown());
    await bridge.reloadHistory();
    bridge.subscribeSession();

    if (!initiallyActive) {
      assert.equal(bridge.snapshot().turnRunning, false);
      activeTurn = running;
      handlers.turnUpdated({ turn: running });
    }
    const userId = "cohub-user:external";
    let snapshot = bridge.snapshot();
    assert.equal(snapshot.turnRunning, true);
    assert.deepEqual(snapshot.messages.map((message) => message.id), [userId]);
    assert.match(snapshot.messages[0].blocks[0].text, /Cloud prompt/);
    assert.match(snapshot.messages[0].blocks.map((block) => block.text).join("\n"), /origin-space\/origin-session/);

    const streaming = (reply) => ({
      state: { turnId: "external", status: "streaming", contentBlocks: text(reply) },
      intermediateMessages: [{ content: text("Working") }],
    });
    handlers.state(streaming("First"));
    snapshot = bridge.snapshot();
    assert.equal(snapshot.messages[1].completed, false);
    assert.deepEqual(snapshot.messages[1].blocks.map((block) => block.text), ["Working", "First"]);
    handlers.state(streaming("More"));
    assert.deepEqual(bridge.snapshot().messages[1].blocks.map((block) => block.text), ["Working", "More"]);

    activeTurn = null;
    persisted = [running];
    const polls = getTurn.mock.callCount();
    const terminal = { id: completed.id, status: completed.status };
    handlers.finalized({ turn: terminal });
    handlers.turnUpdated({ turn: terminal });
    await bridge.historyRefresh;
    handlers.state(streaming("Late event"));
    snapshot = bridge.snapshot();
    assert.equal(snapshot.turnRunning, false);
    assert.equal(snapshot.turnRunning, false);
    assert.deepEqual(snapshot.messages.map((message) => message.id), [userId, "cohub-assistant:external"]);
    assert.equal(snapshot.messages[1].completed, true);
    assert.match(snapshot.messages[1].blocks[0].text, /^Final reply/);
    assert.match(snapshot.messages[1].blocks[0].text, /child-space\/sessions\/child-session/);
    assert.equal(getTurn.mock.callCount(), polls + 1);
  });
}

test("Cohub delivers completion before usage and reconciles the same total", async (t) => {
  const running = { id: "measured", sequence: 1, status: "running", userText: "Prompt" };
  const listed = { ...running, status: "completed", assistantText: "Reply",
    finalUsage: { output: 7, contextTokens: 46 }, finalUsageIsTotal: false };
  const detail = { ...listed, totalUsage: { input: 90, output: 18, costUsd: 0.0123 } };
  const older = { id: "older", sequence: 0, status: "completed", userText: "Previous prompt",
    totalUsage: { input: 10, output: 1, costUsd: 0.004 } };
  let session = { id: "session", spaceId: "space", activeTurn: running };
  let turns = [older, running];
  let handlers;
  let connection;
  const gate = Promise.withResolvers();
  const requested = Promise.withResolvers();
  const get = t.mock.fn(async (id) => {
    assert.equal(id, "measured");
    requested.resolve();
    await gate.promise;
    return { turn: detail };
  });
  const listPaginated = t.mock.fn(async () => ({ turns, hasMore: false }));
  const sessionClient = {
    async get() { return { session }; },
    turns: { listPaginated, get },
    subscribeGeneration(value) { handlers = value; return () => {}; },
  };
  const bridge = bridgeFor(sessionClient, {
    onConnection(handler) { connection = handler; return () => {}; },
  });
  t.after(() => bridge.shutdown());
  await bridge.reloadHistory();
  bridge.subscribeSession();
  assert.equal(bridge.snapshot().turnRunning, true);

  session = { ...session, activeTurn: null };
  turns = [older, listed];
  handlers.finalized({ turn: listed });
  await bridge.historyRefresh;
  const turnUsage = (subject) => subject.snapshot().messages.find((row) => row.id === "cohub-user:measured").turn_usage;
  assert.equal(bridge.snapshot().turnRunning, false);
  assert.equal(bridge.snapshot().messages.at(-1).blocks[0].text, "Reply");
  assert.equal(turnUsage(bridge).outputTokens, null);
  assert.equal(listPaginated.mock.callCount(), 1, "terminal projection must not read the history again");

  await requested.promise;
  const pending = bridge.usageReads.get("measured");
  gate.resolve();
  await pending;
  const usage = turnUsage(bridge);
  assert.equal(usage.inputTokens, 90);
  assert.equal(usage.outputTokens, 18);
  assert.equal(usage.contextTokens, 46);
  assert.equal(usage.sessionCostMicroUsd, 16_300);

  assert.deepEqual(get.mock.calls.map(({ arguments: [id] }) => id), ["measured"]);
  connection({ state: "open" });
  await bridge.historyRefresh;
  connection({ state: "closed" });
  connection({ state: "open" });
  await bridge.historyRefresh;
  assert.deepEqual(turnUsage(bridge), usage);
  assert.deepEqual(listPaginated.mock.calls[1].arguments, [{ limit: 4, direction: "older" }]);

  const reconnected = bridgeFor(sessionClient);
  t.after(() => reconnected.shutdown());
  await reconnected.reloadHistory();
  await reconnected.usageReads.get("measured");
  assert.deepEqual(turnUsage(reconnected), usage);
  bridge.client.user = { async getSession() { return { session, space: { id: "space" } }; } };
  bridge.client.space = () => ({ session: () => sessionClient, sessions: { async list() { return { forks: [] }; } } });
  const cold = await readSessionHistoryPage({ nativeId: "space/session", runtimeId: "test-runtime" }, bridge.client);
  assert.deepEqual(cold.history.messages.find((row) => row.id === "cohub-user:measured").turn_usage, usage);
  assert.deepEqual(get.mock.calls.map(({ arguments: [id] }) => id), Array(3).fill("measured"));
});

test("a reconnect backfills earlier usage from the head page without another detail read", async (t) => {
  const earlier = { id: "earlier", sequence: 1, status: "completed", userText: "Earlier" };
  const latest = { id: "latest", sequence: 2, status: "completed", userText: "Latest",
    totalUsage: { input: 4, output: 2, costUsd: 0.002 } };
  let turns = [earlier, latest];
  const listPaginated = t.mock.fn(async () => ({ turns, hasMore: false }));
  const get = t.mock.fn(async () => ({ turn: earlier }));
  const sessionClient = {
    async get() { return { session: { id: "session", spaceId: "space" } }; },
    turns: { listPaginated, get },
  };
  const bridge = bridgeFor(sessionClient);
  t.after(() => bridge.shutdown());
  await bridge.reloadHistory();
  await bridge.usageReads.get("earlier");
  assert.equal(bridge.snapshot().messages[0].turn_usage, null);
  assert.equal(get.mock.callCount(), 1);

  turns = [{ ...earlier, totalUsage: { input: 6, output: 3, costUsd: 0.004 } }, latest];
  bridge.reconcile();
  await bridge.historyRefresh;
  const [first, second] = bridge.snapshot().messages;
  assert.equal(first.turn_usage.outputTokens, 3);
  assert.equal(first.turn_usage.sessionCostMicroUsd, 4_000);
  assert.equal(second.turn_usage.sessionCostMicroUsd, 6_000);
  assert.equal(get.mock.callCount(), 1);
  assert.deepEqual(listPaginated.mock.calls[1].arguments, [{ limit: 4, direction: "older" }]);
});

test("Cohub retains native terminal usage if detail is temporarily unavailable", async (t) => {
  const listed = { id: "measured", status: "completed", userText: "Prompt", assistantText: "Reply" };
  const sessionClient = {
    async get() { return { session: { id: "session" } }; },
    turns: {
      async listPaginated() { return { turns: [listed], hasMore: false }; },
      async get() { throw new Error("Synthetic detail unavailable"); },
    },
  };
  const bridge = bridgeFor(sessionClient);
  t.after(() => bridge.shutdown());
  bridge.receiveTerminalTurn({ ...listed, totalUsage: { output: 18 } });
  await bridge.historyRefresh;
  assert.equal(bridge.snapshot().messages[0].turn_usage.outputTokens, 18);
  await bridge.reloadHistory();
  assert.equal(bridge.snapshot().messages[0].turn_usage.outputTokens, 18);
});

test("a history read started before a generation event preserves the newer stream", async (t) => {
  let handlers;
  const session = {
    async get() { return { session: { id: "session", activeTurn: null } }; },
    turns: { async listPaginated() { return { turns: [], hasMore: false }; } },
    subscribeGeneration(value) {
      handlers = value;
      return () => {};
    },
  };
  const bridge = bridgeFor(session);
  t.after(() => bridge.shutdown());
  bridge.subscribeSession();
  const refresh = bridge.reloadHistory();
  handlers.state({
    state: { turnId: "external", status: "streaming", contentBlocks: [{ type: "text", text: "live" }] },
    intermediateMessages: [],
  });
  await refresh;
  assert.equal(bridge.snapshot().turnRunning, true);
  assert.equal(bridge.snapshot().messages[0].blocks[0].text, "live");
});

test("seeded init subscribes immediately and settled history stays off the stream and archive paths", async (t) => {
  const settled = {
    id: "settled", sequence: 1, status: "completed", userText: "Earlier prompt",
    assistantText: "Earlier reply", intermediateIndex: { messagesObjectKey: "old-archive" },
  };
  const running = { id: "live", sequence: 2, status: "running", userText: "New prompt" };
  const completed = { ...running, status: "completed", assistantText: "Final",
    intermediateIndex: { messagesObjectKey: "new-archive" } };
  const archive = t.mock.fn(async () => ({
    messages: [{ id: "work", role: "assistant", content: [{ type: "text", text: "Work" }] }],
  }));
  const get = t.mock.fn(async () => ({ turn: completed }));
  const recent = t.mock.fn(async () => ({ turns: [settled], hasMore: false }));
  const refs = t.mock.fn(async () => ({ references: [] }));
  let generation;
  let connection;
  const session = {
    async get() { return { session: { id: "session", spaceId: "space" } }; },
    turns: { get, listPaginated: recent, intermediate: { get: archive } },
    subscribeGeneration(handlers) { generation = handlers; return () => {}; },
  };
  const client = {
    space: () => ({ session: () => session }),
    references: { query: refs },
    onConnection(handler) { connection = handler; return () => {}; },
  };
  const frames = [];
  const bridge = new LiveBridge({ runtimeId: "test" }, async () => ({ client }), (frame) => frames.push(frame));
  t.after(() => bridge.shutdown());
  await bridge.init({
    nativeId: "space/session", streamUpdates: true,
    seed: { title: "Seed", headSequence: 1, settledTurnIds: ["settled"] },
  });
  assert.equal(typeof generation.state, "function");
  assert.equal(recent.mock.callCount(), 0);
  assert.equal(archive.mock.callCount(), 0);
  assert.deepEqual(frames.at(-1).snapshot.messages, []);

  connection({ state: "open" });
  await bridge.historyRefresh;
  assert.deepEqual(recent.mock.calls[0].arguments, [{ limit: 4, direction: "older" }]);
  assert.equal(archive.mock.callCount(), 0);

  frames.length = 0;
  generation.turnUpdated({ turn: running });
  const state = (text) => generation.state({
    state: { turnId: "live", status: "streaming", contentBlocks: [{ type: "text", text }] },
  });
  state("first");
  assert.equal(frames.at(-1).update.liveAssistantMessage.blocks[0].text, "first");
  state("second");
  state("third");
  assert.equal(frames.length, 2);
  await new Promise((resolve) => setTimeout(resolve, 70));
  assert.equal(frames.length, 3);
  assert.equal(frames.at(-1).update.liveAssistantMessage.blocks[0].text, "third");
  state("last delta");
  generation.finalized({ turn: completed });
  assert.equal(frames.at(-1).update.liveAssistantMessage.blocks[0].text, "last delta");
  assert.ok(frames.every((frame) => frame.event === "stream_update" &&
    !("messages" in frame.update) && !("executions" in frame.update)));
  await bridge.historyRefresh;
  assert.deepEqual(archive.mock.calls.map(({ arguments: args }) => args.slice(0, 2)), [["live", "new-archive"]]);
  assert.equal(recent.mock.callCount(), 1);
  assert.equal(refs.mock.callCount(), 1);
  assert.equal(refs.mock.calls[0].arguments[0].source, "turn:live");
  assert.deepEqual(frames.at(-1).snapshot.messages.map(({ id }) => id), [
    "cohub-user:live", "cohub-msg:live:work", "cohub-assistant:live",
  ]);
  assert.equal(frames.at(-1).snapshot.turnRunning, false);
  state("late");
  assert.equal(frames.at(-1).event, "snapshot");
});

test("an active scan ahead of the seed keeps observation running until the head is known", async (t) => {
  const detail = Promise.withResolvers();
  const old = { id: "old", sequence: 1, status: "completed", intermediateIndex: { messagesObjectKey: "old" } };
  const active = { id: "external", sequence: 2, status: "running", userText: "External prompt" };
  const archive = t.mock.fn(async () => assert.fail("the settled archive is already displayed"));
  const session = {
    get: () => detail.promise,
    turns: {
      async listPaginated() { return { turns: [active, old], hasMore: true }; },
      async get() { return { turn: active }; },
      intermediate: { get: archive },
    },
    subscribeGeneration() { return () => {}; },
  };
  const client = { space: () => ({ session: () => session }), onConnection: () => () => {} };
  const frames = [];
  const bridge = new LiveBridge({ runtimeId: "rt" }, async () => ({ client }), (frame) => frames.push(frame));
  t.after(() => bridge.shutdown());
  await bridge.init({ nativeId: "space/session", streamUpdates: true, seed: {
    activeTurnStatus: "running", headSequence: 1, settledTurnIds: ["old"],
  } });
  assert.equal(frames[0].snapshot.turnRunning, true);
  assert.equal(frames[0].snapshot.turnId, null);
  detail.resolve({ session: { id: "session", spaceId: "space", activeTurn: active } });
  await bridge.historyRefresh;
  assert.equal(frames.at(-1).snapshot.turnId, "external");
  assert.deepEqual(frames.at(-1).snapshot.messages, []);
  assert.equal(frames.at(-1).snapshot.userMessage?.id, "cohub-user:external");
  assert.equal(archive.mock.callCount(), 0);
});

test("reconnect fills a gap larger than the newest page without replay or double cost", async (t) => {
  const turn = (sequence, costUsd) => ({
    id: `t${sequence}`, sequence, status: "completed", userText: `Question ${sequence}`,
    assistantText: `Answer ${sequence}`, totalUsage: { input: 5, output: 2, costUsd },
  });
  const session = {
    async get() { return { session: { id: "session", spaceId: "space" } }; },
    turns: {
      listPaginated: t.mock.fn(async ({ cursor }) => cursor
        ? { turns: [turn(3, 0.001), turn(2, 0.001), turn(1, 0.002)], hasMore: false }
        : { turns: [7, 6, 5, 4].map(id => turn(id, 0.001)), hasMore: true, nextCursor: 3 }),
    },
    subscribeGeneration() { return () => {}; },
  };
  const client = { space: () => ({ session: () => session }), onConnection: () => () => {} };
  const frames = [];
  const bridge = new LiveBridge({ runtimeId: "rt" }, async () => ({ client }), frame => frames.push(frame));
  t.after(() => bridge.shutdown());
  await bridge.init({ nativeId: "space/session", streamUpdates: true, seed: {
    headSequence: 1, settledTurnIds: ["t1"], sessionCostMicroUsd: 1000, accountedCosts: { t1: 1000 },
  } });
  await bridge.refreshSeedHead();
  bridge.emitSnapshot();
  const recent = frames.at(-1).snapshot;
  assert.deepEqual(recent.messages.filter(message => message.role === "user").map(message => message.id),
    ["cohub-user:t2", "cohub-user:t3", "cohub-user:t4", "cohub-user:t5", "cohub-user:t6", "cohub-user:t7"]);
  assert.equal(recent.retainedUsage.t1.inputTokens, 5);
  assert.equal(recent.sessionCostMicroUsd, 8000);
  await bridge.refreshSeedHead();
  bridge.emitSnapshot();
  assert.equal(frames.at(-1).snapshot.sessionCostMicroUsd, 8000);
});

test("a live Cohub turn that finishes after earlier turns reports the session activity the directory lists", async (t) => {
  // Otherwise the transcript keeps the activity it opened with while the directory lists the
  // finished reply, so the conversation is never marked read and stays unread after every Tab switch.
  const earlier = { id: "earlier", sequence: 1, status: "completed", userText: "Earlier", assistantText: "Done" };
  const running = { id: "latest", sequence: 2, status: "running", userText: "Latest" };
  const finished = { ...running, status: "completed", assistantText: "Reply" };
  let session = { id: "session", spaceId: "space", activeTurn: running, createdAt: "2026-12-20T08:09:10.000Z", lastMessageAt: "2026-12-23T12:28:50.000Z" };
  let turns = [earlier, running];
  let handlers;
  const sessionClient = {
    async get() { return { session }; },
    turns: { async listPaginated() { return { turns, hasMore: false }; }, async get() { return { turn: finished }; } },
    subscribeGeneration(value) { handlers = value; return () => {}; },
  };
  const bridge = bridgeFor(sessionClient);
  t.after(() => bridge.shutdown());
  await bridge.reloadHistory();
  bridge.subscribeSession();
  const opened = Date.parse(session.lastMessageAt);
  assert.equal(bridge.snapshot().updatedAtUnixMs, opened);
  assert.equal(bridge.snapshot().createdAtUnixMs, Date.parse(session.createdAt));

  handlers.state({ state: { turnId: "latest", status: "streaming", contentBlocks: [{ type: "text", text: "Rep" }] } });
  assert.equal(bridge.snapshot().updatedAtUnixMs, opened, "a reply still streaming is not settled activity");

  session = { ...session, activeTurn: null, lastMessageAt: "2026-12-23T12:34:18.000Z" };
  turns = [earlier, finished];
  handlers.finalized({ turn: finished });
  await bridge.historyRefresh;
  assert.equal(bridge.snapshot().turnRunning, false);
  assert.equal(bridge.snapshot().updatedAtUnixMs, Date.parse(session.lastMessageAt));
});
