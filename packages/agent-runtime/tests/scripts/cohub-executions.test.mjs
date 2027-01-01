import assert from "node:assert/strict";
import test from "node:test";
import { projectTurnsToHistory, readSessionHistoryPage } from "../../resources/cohub_history.mjs";
import { bridgeFor } from "./cohub-bridge.mjs";

const a = { id: "a", sequence: 1, userText: "same", status: "running" };
const b = { id: "b", sequence: 2, userText: "same", status: "merged", summary: { mergedIntoTurnId: "a" } };
const failure = { ...a, status: "failed", assistantText: "partial", errorMessage: "failed" };

function checkShared({ messages, executions }, outcome) {
  const expected = ["cohub-user:a", "cohub-user:b"];
  if (outcome === "failed") expected.push("cohub-assistant:a", "cohub-error:a");
  assert.deepEqual(messages.map(m => m.id), expected);
  assert.deepEqual(messages.flatMap(m => m.branch_point ?? []), outcome ? ["b"] : []);
  assert.equal(executions.records.length, 1);
  const [record] = executions.records;
  assert.equal(record.id, "cohub-turn:a");
  assert.equal(record.membership, "Native");
  assert.deepEqual(record.message_ids, expected);
  assert.equal(record.outcome, outcome);
}

test("merge confirms participation, even when the target is still running or later fails", async () => {
  const running = await projectTurnsToHistory({ turns: [b, a] });
  checkShared(running, null);
  assert.deepEqual(running.executions.current, { id: "cohub-turn:a", execution_id: "cohub-turn:a", ended: false });
  checkShared(await projectTurnsToHistory({ turns: [b, failure] }), "failed");
});

test("an interrupted turn followed by a steer still has its own result", async () => {
  const turns = [
    { ...a, status: "interrupted", summary: { reason: "steer", continuedByTurnId: "b" } },
    { ...b, status: "completed", intent: "steer", summary: null, assistantText: "new" },
  ];
  const { executions, messages } = await projectTurnsToHistory({ turns });
  assert.deepEqual(executions.records.map(r => r.outcome), ["cancelled", "completed"]);
  assert.deepEqual(messages.flatMap(m => m.branch_point ?? []), ["a", "b"]);
});

test("unresolved and cyclic merges cannot claim success or a fork boundary", async () => {
  for (const turns of [[b], [{ ...b, summary: null }], [{ ...a, status: "merged", summary: { mergedIntoTurnId: "b" } }, b]]) {
    const { executions, messages } = await projectTurnsToHistory({ turns });
    assert.equal(messages.length, turns.length);
    assert.ok(messages.every(m => !m.branch_point));
    assert.ok(executions.records.every(r => r.membership === "Partial" && r.outcome == null));
  }
});

test("terminal updates in either order and compact stream snapshots agree with a cold read", async () => {
  for (const order of [[b, failure], [failure, b]]) {
    const client = { get: async () => ({ session: { id: "session" } }) };
    const bridge = bridgeFor(client);
    bridge.activateTurn(a);
    bridge.ownedTurnIds.add("b");
    for (const turn of order) {
      await bridge.reloadTurn(turn, turn.id, true);
      if (turn === b && bridge.turnRunning) checkShared(bridge.snapshot(), null);
    }
    const snapshot = bridge.snapshot();
    checkShared(snapshot, "failed");
    assert.equal(snapshot.executions.current.execution_id, "cohub-turn:a");
    assert.equal(snapshot.executions.current.ended, true);
    bridge.compactStream = true;
    delete bridge.emitSnapshot;
    bridge.emit = frame => checkShared(frame.snapshot, "failed");
    bridge.emitSnapshot();
  }
});

test("reconnecting with an already merged input keeps it with its still-open target", async () => {
  let target = a;
  const session = {
    get: async () => ({ session: { id: "session", activeTurn: target === a ? a : null } }),
    turns: { listPaginated: async () => ({ turns: [b, target], hasMore: false }) },
  };
  const bridge = bridgeFor(session);
  bridge.resumeBasis = { activeTurnId: "a", settledTurnIds: ["b"] };
  bridge.headSequence = 2;
  bridge.settledTurnIds.add("b");
  bridge.setCurrentTurn({ id: "a", status: "running" });
  await bridge.refreshSeedHead();
  checkShared(bridge.snapshot(), null);
  target = failure;
  await bridge.refreshSeedHead();
  checkShared(bridge.snapshot(), "failed");
});

test("older history closes a merge crossing the next cursor without double counting costs", async () => {
  const turns = Array.from({ length: 10 }, (_, i) => ({
    id: "t" + (i + 1), sequence: i + 1, status: "completed", userText: "same",
    totalUsage: { input: 3, output: 1, costUsd: 0.01 },
  }));
  turns[1] = { ...turns[1], status: "merged", summary: { mergedIntoTurnId: "t3" } };
  turns[2].assistantText = "answer";
  const client = { space: () => ({
    sessions: { list: async () => ({ forks: [] }) },
    session: () => ({
      get: async () => ({ session: { id: "session", spaceId: "space" } }),
      turns: { listPaginated: async ({ cursor = 11, limit }) => {
        const before = turns.filter(t => t.sequence < cursor).reverse();
        const page = before.slice(0, limit);
        return { turns: page, hasMore: page.length < before.length, nextCursor: page.at(-1)?.sequence };
      } },
    }),
  }) };
  const request = { nativeId: "space/session", runtimeId: "runtime" };
  const latest = await readSessionHistoryPage(request, client);
  assert.equal(latest.history.messages.length, 4);
  assert.equal(latest.history.messages.at(-1).turn_usage.sessionCostMicroUsd, 100000);
  const older = await readSessionHistoryPage({ ...request, before: latest.olderCursor }, client);
  assert.equal(older.olderCursor, null);
  assert.equal(older.history.messages.at(-1).turn_usage.sessionCostMicroUsd, 60000);
  assert.deepEqual(older.history.executions.records[1].message_ids,
    ["cohub-user:t2", "cohub-user:t3", "cohub-assistant:t3"]);
  assert.deepEqual(older.history.messages.flatMap(m => m.branch_point ?? []), ["t1", "t3", "t4", "t5", "t6"]);
});

test("context maintenance has no user bubble or fork point in live and persisted history", async () => {
  const compact = { id: "c", sequence: 3, status: "running", intent: "compact" };
  const bridge = bridgeFor({});
  bridge.activateTurn(compact);
  const live = bridge.snapshot();
  assert.equal(bridge.streamUpdate().turnKind, "ContextMaintenance");
  for (const state of [live, await projectTurnsToHistory({ turns: [{ ...compact, status: "completed" }] })]) {
    assert.equal(state.executions.records[0].kind, "ContextMaintenance");
    assert.equal(state.messages[0].role, "system");
    assert.equal(state.messages[0].blocks[0].kind, "contextCompaction");
    assert.ok(!state.messages[0].branch_point);
  }
});

test("a merge cannot move an answer over other work or reorder the execution list", async () => {
  const other = { ...a, id: "other", sequence: 2, status: "completed" };
  const { messages, executions } = await projectTurnsToHistory({ turns: [failure, other, { ...b, sequence: 3 }] });
  assert.deepEqual(messages.map(m => m.id), [
    "cohub-user:a", "cohub-assistant:a", "cohub-error:a", "cohub-user:other", "cohub-user:b",
  ]);
  assert.deepEqual(messages.flatMap(m => m.branch_point ?? []), ["other"]);
  assert.deepEqual(executions.records.map(r => r.id), ["cohub-turn:a", "cohub-turn:other", "cohub-turn:b"]);
  assert.deepEqual(executions.records.map(r => r.membership), ["Partial", "Native", "Partial"]);
});

test("reconnecting a chain of merged inputs accounts for each charge once", async () => {
  const charged = turn => ({ ...turn, totalUsage: { input: 1, output: 1, costUsd: 0.01 } });
  const c = { ...b, id: "c", sequence: 3, summary: { mergedIntoTurnId: "b" } };
  const bridge = bridgeFor({
    get: async () => ({ session: { id: "session" } }),
    turns: { listPaginated: async () => ({ turns: [c, b, failure].map(charged), hasMore: false }) },
  });
  bridge.resumeBasis = { activeTurnId: "a", settledTurnIds: ["b", "c"] };
  bridge.headSequence = 3;
  bridge.settledTurnIds = new Set(["b", "c"]);
  bridge.accountedCosts = new Map([["b", 10000], ["c", 10000]]);
  bridge.costBeforeRecent = 20000;
  for (let i = 0; i < 2; i++) {
    await bridge.refreshSeedHead();
    const { messages, executions } = bridge.snapshot();
    assert.deepEqual(messages.filter(m => m.role === "user").map(m => m.id),
      ["cohub-user:a", "cohub-user:b", "cohub-user:c"]);
    assert.equal(executions.records.length, 1);
    assert.deepEqual(messages.flatMap(m => m.branch_point ?? []), ["c"]);
    assert.deepEqual(messages.flatMap(m => m.turn_usage?.sessionCostMicroUsd ?? []), [10000, 20000, 30000]);
  }
});

test("a late running target joins the previously unresolved input before its next delta", async () => {
  const bridge = bridgeFor({ get: async () => ({ session: { id: "session" } }) });
  const frames = [];
  bridge.compactStream = true;
  delete bridge.emitSnapshot;
  bridge.emit = frame => frames.push(frame);
  await bridge.reloadTurn(b, b.id, true);
  bridge.emitSnapshot();
  assert.equal(frames.at(-1).snapshot.executions.records[0].membership, "Partial");
  bridge.receiveLiveTurn(a);
  assert.equal(frames.at(-1).event, "snapshot", "a text delta alone cannot regroup the retained input");
  checkShared(frames.at(-1).snapshot, null);
  bridge.streamingBlocks = [{ kind: "text", text: "delta" }];
  bridge.emitStreamUpdate();
  assert.equal(frames.at(-1).update.liveAssistantMessage.blocks[0].text, "delta");
});
