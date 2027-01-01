import assert from "node:assert/strict";
import test from "node:test";
import { once } from "node:events";
import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createInterface } from "node:readline";
import { PassThrough } from "node:stream";
import {
  cohubTurnRuntimeId,
  decodeCohubModelKey,
  spaceRuntimeFacts,
  forkSession,
  hasLiveActiveTurn,
  listActiveSessions,
  listSessionTurns,
  listSpacesAndSessions,
  projectTurnsToHistory,
  readSessionHistory,
  readSessionHistoryPage,
  serve,
  SettledTurnCache,
} from "../../resources/cohub_history.mjs";

const anchorTurn = {
  id: "anchor", sessionId: "child", sourceSessionId: "root", sourceTurnId: "anchor",
  sequence: 4, status: "completed", userText: "Anchor question", assistantText: "Anchor answer",
};
const firstChildTurn = {
  id: "new", sessionId: "child", sequence: 5, status: "completed", userText: "First new question",
};
const childSession = { id: "child", spaceId: "space", title: "Parent (2)" };
const forkEdge = {
  id: "edge", spaceId: "space", childSessionId: "child", parentSessionId: "parent", rootSessionId: "root",
  depth: 2, anchorTurnId: "anchor", anchorSourceSessionId: "root", anchorSequence: 4,
};
const originId = "cohub-fork-origin:child";

test("history worker identifies the failed fetch stage and elapsed time", async () => {
  const input = new PassThrough();
  const output = new PassThrough();
  const lines = createInterface({ input: output });
  const replies = [];
  lines.on("line", (line) => replies.push(JSON.parse(line)));
  const worker = serve(input, output, async () => ({
    client: { space: () => ({ session: () => ({
      async get() { return { session: { id: "session", spaceId: "space" } }; },
      turns: { async listPaginated() { throw new TypeError("fetch failed"); } },
    }) }) },
  }));
  input.end(JSON.stringify({
    id: 1,
    request: { operation: "read", nativeId: "space/session", runtimeId: "rt" },
  }) + "\n");
  await worker;
  lines.close();
  assert.equal(replies[1].id, 1);
  assert.equal(replies[1].ok, false);
  assert.equal(replies[1].code, "transport");
  assert.match(replies[1].error, /读取会话轮次网络请求失败（\d+ ms）/);
});

test("history preserves content without attributing a local turn when its Space runtime read fails", async () => {
  const turns = [{ id: "turn", sequence: 1, status: "completed", userText: "Synthetic question", meta: { harness: "claude" } }];
  const sessionClient = {
    async get() { return { session: { id: "session", spaceId: "space" } }; },
    turns: { async listPaginated() { return { turns, hasMore: false }; } },
  };
  let runtime = new Error("SYNTHETIC_READ_FAILURE");
  const client = { space: () => ({
    session: () => sessionClient,
    async getRuntime() {
      if (runtime instanceof Error) throw runtime;
      return runtime;
    },
  }) };
  const read = async () => (await readSessionHistory({ nativeId: "space/session", runtimeId: "rt" }, client))
    .history.messages.find(({ id }) => id === "cohub-user:turn");
  const unknown = await read();
  assert.ok(unknown, "history content is still readable");
  assert.equal(unknown.turn_settings.runtimeId, null);
  const unknownPage = await readSessionHistoryPage({ nativeId: "space/session", runtimeId: "rt" }, client);
  assert.deepEqual(unknownPage.turnSettingsHead, { latestRuntimeId: null, runtimes: Object.create(null) });
  runtime = { kind: "local", online: true, runtimeId: "registration" };
  assert.equal((await read()).turn_settings.runtimeId, "rt#claude@registration");
});

test("Cohub history keeps the active head in the transcript and trailing turns in server order", async () => {
  const head = { id: "head", sequence: 1, userText: "First" };
  const queued = { id: "queued", sequence: 2, status: "queued", intent: "followup", meta: { clientMessageId: "submission" },
    userContent: [{ type: "text", text: "Queue from another client" }] };
  const steer = { id: "steer", sequence: 3, status: "queued", userText: "Steer", intent: "steer" };
  const last = { id: "last", sequence: 4, status: "queued", userText: "Last",
    intent: "followup", meta: { dispatchIntent: "steer" } };
  let turns;
  const sessionClient = {
    async get() { return { session: { id: "session", spaceId: "space" } }; },
    turns: { async listPaginated() { return { turns, hasMore: false }; } },
  };
  const client = { space: () => ({ session: () => sessionClient }) };
  const read = () => readSessionHistory({ nativeId: "space/session", runtimeId: "rt" }, client);
  for (const status of ["running", "abort_requested", "queued"]) {
    turns = [last, steer, queued, { ...head, status }];
    const { history } = await read();
    assert.equal(history.activeTurnStatus, status);
    assert.deepEqual(history.messages.map(({ id }) => id), ["cohub-user:head"]);
    assert.deepEqual(history.queuedMessages.map(({ id, pendingSteer }) => [id, pendingSteer]), [
      ["cohub-queued:queued", false], ["cohub-queued:steer", true], ["cohub-queued:last", true],
    ]);
    assert.deepEqual(history.queuedMessages[0], {
      id: "cohub-queued:queued", submissionId: "submission", text: "Queue from another client",
      editContext: null, attachments: [], steerAvailability: status === "running" ? "available" : "noActiveTurn",
      pendingSteer: false,
    });
  }
  turns = [{ ...head, status: "queued" }];
  const { history } = await read();
  assert.equal(history.activeTurnStatus, "queued");
  assert.equal(history.messages[0].id, "cohub-user:head");
  assert.deepEqual(history.queuedMessages, []);
});

test("history worker passes queue control and abort to the addressed Cohub session", async () => {
  const calls = [];
  const sessionClient = {
    steerTurn(turnId) { calls.push(["steer_turn", turnId]); return { ok: true }; },
    cancelTurn(turnId) { calls.push(["cancel_turn", turnId]); return { ok: true }; },
    abort(options) { calls.push(["abort", options.turnId]); return { ok: true }; },
  };
  const client = { space(space) {
    assert.equal(space, "space");
    return { session(session) { assert.equal(session, "session"); return sessionClient; } };
  } };
  const input = new PassThrough();
  const output = new PassThrough();
  const replies = [];
  const lines = createInterface({ input: output });
  lines.on("line", (line) => replies.push(JSON.parse(line)));
  const worker = serve(input, output, async () => ({ client }));
  const operations = ["steer_turn", "cancel_turn", "abort"];
  input.end(operations.map((operation) =>
    JSON.stringify({ id: operation, request: { operation, nativeId: "space/session", turnId: "turn-1" } }),
  ).join("\n") + "\n");
  await worker;
  lines.close();
  assert.deepEqual(calls, operations.map((operation) => [operation, "turn-1"]));
  assert.equal(replies[0].type, "ready");
  assert.equal(replies.slice(1).length, 3);
  assert.ok(replies.slice(1).every(({ ok }) => ok));
});

function forkListingClient(listSessions, space) {
  return {
    spaces: {
      list: async () => ({ items: [] }),
      getDefault: async () => null,
    },
    user: { listSessions },
    space,
  };
}

test("identifies the signed-in Cohub account and confirms only Spaces from its directory", async () => {
  const client = forkListingClient(async () => ({
    sessions: [{ id: "session", spaceId: "linked-only" }],
    forks: [],
  }));
  client.spaces.list = async () => ({ items: [{ id: "listed", name: "Project" }] });
  client.user.getMe = async () => ({ uuid: "signed-in-user" });
  const request = { runtimeId: "cohub-1", apiBaseUrl: "https://cohub.example.test" };
  const listed = await listSpacesAndSessions(request, client);
  assert.deepEqual(JSON.parse(listed.cohubAccount.id), [request.apiBaseUrl, "signed-in-user"]);
  assert.deepEqual(listed.cohubAccount.spaceIds, ["listed"]);
  assert.equal(listed.assignments["cohub-1:linked-only/session"], "linked-only");

  client.user.getMe = async () => { throw new Error("unavailable"); };
  const withoutIdentity = await listSpacesAndSessions(request, client);
  assert.equal(withoutIdentity.cohubAccount, null);
  assert.equal(withoutIdentity.conversations.length, 1);
});

test("lists the initiator with explicit and legacy Cohub attribution", async () => {
  const sessions = [
    [{ initiator: "agent", meta: { fork: true } }, "agent"],
    [{ meta: { initiator: "automation", fork: true } }, "automation"],
    [{ meta: { fork: { parentId: "parent" }, createdBy: "cronjob" } }, "human"],
    [{ meta: { createdBy: "cronjob" } }, "automation"],
    [{ meta: { context: { kind: "webhook" } } }, "automation"],
    [{ meta: { context: { kind: "background_bash_task" } } }, "automation"],
    [{ meta: { origin: { kind: "scheduled_prompt" } } }, "automation"],
    [{ meta: { origin: "schedule" } }, "automation"],
    [{ meta: { origin: { kind: "turn_trigger" } } }, "agent"],
    [{ meta: { requestSource: { toolCallId: "tool" } } }, "agent"],
    [{ meta: { requestSource: { turnId: "turn" } } }, "agent"],
    [{ meta: {}, source: " Scheduled-Task " }, "automation"],
    [{ meta: {}, source: "public_api" }, "automation"],
    [{ meta: null, source: "desktop" }, "human"],
    [{ meta: {}, source: "web-widget" }, null],
    [{ meta: {} }, null],
    [{ source: "desktop" }, null],
  ];
  const client = forkListingClient(async () => ({
    sessions: sessions.map(([session], index) => ({ id: `session-${index}`, spaceId: "space", ...session })),
    forks: [],
  }));
  const listed = await listSpacesAndSessions({ runtimeId: "cohub-1" }, client);
  assert.deepEqual(listed.conversations.map(({ initiator }) => initiator), sessions.map(([, initiator]) => initiator));
});

test("uses fork edges returned by each user session page without Space lookups", async () => {
  const requests = [];
  const client = forkListingClient(async (options) => {
    requests.push(options);
    if (options.cursor) {
      return {
        sessions: [{ id: "parent", spaceId: "space" }],
        forks: [{ ...forkEdge, childSessionId: "parent", parentSessionId: "parent" }],
      };
    }
    return {
      sessions: [childSession, { id: "empty", spaceId: "space" }],
      forks: [forkEdge, { ...forkEdge, childSessionId: "empty", parentSessionId: "" }],
      pageInfo: { hasMore: true, nextCursor: "parents" },
    };
  }, (spaceId) => new Proxy({}, {
    get: (_, key) => key === "getRuntime" ? async () => null : requests.push(spaceId),
  }));
  const listed = await listSpacesAndSessions({ runtimeId: "cohub-1" }, client);
  assert.deepEqual(requests.map((request) => [request.includeForks, request.cursor]), [
    [true, undefined], [true, "parents"],
  ]);
  assert.deepEqual(listed.conversations.map((row) => row.forkParentId), [
    "cohub-1:space/parent", null, null,
  ]);
  assert(listed.conversations.every((row) => row.parentConversationId === null));
});

test("falls back to targeted Space batches and keeps listing when one Space lookup fails", async () => {
  const requests = [];
  const ids = Array.from({ length: 100 }, (_, i) => `listed-${i}`);
  const client = forkListingClient(async () => ({
    sessions: [childSession, ...ids.map((id) => ({ id, spaceId: "space" })),
      { id: "child", spaceId: "unavailable" }],
  }), (spaceId) => ({
    sessions: { async list(options) {
      requests.push([spaceId, options]);
      if (spaceId === "unavailable") throw new Error("unavailable");
      return { forks: options.ids.includes("child") ? [forkEdge] : [] };
    } },
  }));
  const listed = await listSpacesAndSessions({ runtimeId: "cohub-1", archived: true }, client);
  assert.deepEqual(requests, [
    ["space", { ids: ["child", ...ids.slice(0, 99)], includeForks: true, archived: "only" }],
    ["space", { ids: ids.slice(99), includeForks: true, archived: "only" }],
    ["unavailable", { ids: ["child"], includeForks: true, archived: "only" }],
  ]);
  assert.equal(listed.conversations.length, 102);
  assert.equal(listed.conversations[0].forkParentId, "cohub-1:space/parent");
  assert.equal(listed.conversations.at(-1).id, "cohub-1:unavailable/child");
  assert.equal(listed.conversations.at(-1).forkParentId, null);
});

test("history serves one body window and keeps the latest known model from older turn metadata", async () => {
  const requests = [];
  const turn = (sequence) => ({
    id: `t${sequence}`, sequence, status: "completed", userText: `Question ${sequence}`,
    assistantText: `Answer ${sequence}`, totalUsage: { input: sequence, output: 1, costUsd: sequence / 1_000 },
    ...(sequence === 1 ? { provider: "historical", model: "previous-model" } : {}),
  });
  const session = { id: "session", spaceId: "space", title: "Paged history", updatedAt: "2026-01-01T00:00:00Z" };
  let latestSequence = 5;
  let forks = [];
  const client = {
    user: { async getSession(id) {
      assert.fail(`unexpected user.getSession(${id})`);
    } },
    space(spaceId) {
      assert.equal(spaceId, "space");
      return {
        sessions: { async list() { return { forks }; } },
        session(id) {
          assert.equal(id, session.id);
          return { async get() { return { session }; }, turns: { async listPaginated(options) {
            requests.push(options);
            return options.cursor === 0
              ? { turns: [turn(1)], hasMore: false }
              : { turns: Array.from({ length: 4 }, (_, offset) => turn(latestSequence - offset)), hasMore: true, nextCursor: 0 };
          } } };
        },
      };
    },
  };
  const request = { nativeId: "space/session", runtimeId: "runtime" };
  const newest = await readSessionHistoryPage(request, client);
  assert.equal(newest.olderCursor, "0");
  assert.equal(newest.turnSettingsHead.latestRuntimeId, "runtime");
  assert.equal(newest.turnSettingsHead.runtimes.runtime.latest.model, null);
  assert.equal(newest.turnSettingsHead.runtimes.runtime.latestModel.model, "previous-model (historical)");
  assert.deepEqual(newest.history.messages.map(({ id }) => id), [2, 3, 4, 5].flatMap(
    (n) => [`cohub-user:t${n}`, `cohub-assistant:t${n}`],
  ));
  assert.equal(newest.history.messages[0].turn_usage.inputTokens, 2);
  assert.equal(newest.costComplete, true);
  assert.equal(newest.history.messages.at(-2).turn_usage.sessionCostMicroUsd, 15_000);
  const oldest = await readSessionHistoryPage({ ...request, before: newest.olderCursor }, client);
  assert.equal(oldest.olderCursor, null);
  assert.deepEqual(oldest.history.messages.map(({ id }) => id), ["cohub-user:t1", "cohub-assistant:t1"]);
  assert.deepEqual(requests, [
    { cursor: undefined, limit: 4, direction: "older" },
    { cursor: 0, limit: 100, direction: "older" },
    { cursor: 0, limit: 4, direction: "older" },
  ]);
  forks = [{ ...forkEdge, childSessionId: session.id, parentTitle: "Parent", anchorTurnId: "t1", anchorSequence: 1 }];
  const newer = await readSessionHistoryPage(request, client);
  const older = await readSessionHistoryPage({ ...request, before: newer.olderCursor }, client);
  assert.equal(newer.history.messages.some(({ id }) => id.startsWith("cohub-fork-origin:")), false);
  assert.deepEqual(older.history.messages.map(({ id }) => id),
    ["cohub-user:t1", "cohub-assistant:t1", "cohub-fork-origin:session"]);
  assert.equal(typeof newer.sourceRevision, "string");
  const observed = { ...request, knownRevision: newer.sourceRevision };
  const beforeReuse = requests.length;
  assert.deepEqual(await readSessionHistoryPage(observed, client), { unchanged: true });
  assert.deepEqual(requests.slice(beforeReuse), [{ cursor: undefined, limit: 4, direction: "older" }]);
  latestSequence = 6;
  const updated = await readSessionHistoryPage(observed, client);
  assert.notEqual(updated.sourceRevision, newer.sourceRevision);
  assert.equal(updated.history.messages.at(-1).id, "cohub-assistant:t6");
  session.spaceId = "wrong-space";
  await assert.rejects(readSessionHistoryPage(request, client), /不在指定的 Space/);
});

test("history retries unavailable usage without rereading the settled archive", async (t) => {
  const turn = { ...anchorTurn, intermediateIndex: { messagesObjectKey: "archive" } };
  const detail = t.mock.fn(async () => {
    if (detail.mock.callCount() === 0) throw new Error("Usage detail not ready");
    return { turn: { ...turn, totalUsage: { input: 90, output: 18 } } };
  });
  const archive = t.mock.fn(async () => ({ messages: [] }));
  const inputs = {
    session: childSession, turns: [turn], runtimeId: "runtime", fork: null,
    triggersByTurn: new Map(), settledTurnCache: new SettledTurnCache(),
    sessionClient: { turns: { get: detail, intermediate: { get: archive } } },
  };

  const first = await projectTurnsToHistory(inputs);
  assert.equal(first.messages[0].turn_usage, null);
  const second = await projectTurnsToHistory(inputs);
  assert.equal(second.messages[0].turn_usage.outputTokens, 18);
  assert.deepEqual(await projectTurnsToHistory(inputs), second);
  assert.equal(archive.mock.callCount(), 1);
  assert.equal(detail.mock.callCount(), 2);
});

test("native fork posts the title and projects the returned child without re-reading its fork edge", async () => {
  const calls = [];
  const client = {
    space(spaceId) {
      assert.equal(spaceId, "space");
      return {
        session(id) {
          if (id === "parent") return { turn(turnId) {
            return { async fork(payload) {
              calls.push([id, turnId, payload]);
              return { session: { ...childSession, source: "public_api", meta: { fork: { createdBy: "fork-user" } } }, fork: forkEdge };
            } };
          } };
          assert.equal(id, "child");
          return { turns: { async listPaginated() { return { turns: [anchorTurn], hasMore: false }; } } };
        },
      };
    },
    user: { async getSession(id, fetch) {
      assert.equal(id, "parent");
      assert.equal(typeof fetch, "function");
      return { session: { title: "Immediate parent" } };
    } },
  };
  const result = await forkSession({
    runtimeId: "runtime", nativeId: "space/parent", turnId: "anchor", title: "Parent (2)",
  }, client);
  assert.deepEqual(calls, [["parent", "anchor", { title: "Parent (2)" }]]);
  assert.equal(result.spaceId, "space");
  assert.equal(result.history.nativeId, "space/child");
  assert.equal(result.summary.id, "runtime:space/child");
  assert.equal(result.summary.initiator, "human");
  assert.equal(result.summary.title.text, "Parent (2)");
  assert.deepEqual(result.history.messages.map(({ id }) => id), [
    "cohub-user:anchor", "cohub-assistant:anchor", originId,
  ]);
  assert.equal(result.history.messages.at(-1).blocks[0].text,
    "分叉自 [Immediate parent](cohub://spaces/space/sessions/parent)");
  assert.ok(result.history.executions.records.every((record) => !record.message_ids.includes(originId)));
});

test("fork provenance is inserted before the first child turn and uses the immediate parent", async () => {
  const { messages, executions } = await projectTurnsToHistory({
    client: { space(id) {
      assert.equal(id, "space");
      return { sessions: { async list(options) {
        assert.deepEqual(options, { ids: ["child"], includeForks: true, archived: "include" });
        return { forks: [{ ...forkEdge, parentTitle: "Immediate [parent]" }] };
      } } };
    } },
    session: childSession,
    turns: [firstChildTurn, { ...anchorTurn, id: "projected-anchor" }],
    runtimeId: "runtime",
  });
  assert.deepEqual(messages.map(({ id }) => id), [
    "cohub-user:projected-anchor", "cohub-assistant:projected-anchor", originId, "cohub-user:new",
  ]);
  assert.equal(messages[2].role, "system");
  assert.deepEqual(messages[2].blocks, [{
    kind: "notice", text: "分叉自 [Immediate \\[parent\\]](cohub://spaces/space/sessions/parent)",
  }]);
  assert.ok(executions.records.every((record) => !record.message_ids.includes(originId)));
});

test("uses the inherited anchor sequence and keeps the link when the parent title is unavailable", async () => {
  const { messages } = await projectTurnsToHistory({
    client: { user: { async getSession() { throw new Error("not accessible"); } } },
    session: childSession,
    turns: [{ ...anchorTurn, id: "projected-anchor", sourceTurnId: undefined }, firstChildTurn],
    fork: forkEdge,
    runtimeId: "runtime",
  });
  assert.equal(messages[2].id, originId);
  assert.equal(messages[2].blocks[0].text, "分叉自 [来源会话](cohub://spaces/space/sessions/parent)");
});

test("only Cohub-forkable turns publish a native branch point", async () => {
  const eligible = ["completed", "failed", "interrupted", "cancelled"];
  const agent = [...eligible, "merged", "queued", "running", "abort_requested"].map((status) => ({
    id: status, status, executionKind: "agent", userText: status,
  }));
  const { messages } = await projectTurnsToHistory({
    turns: [
      ...agent,
      { id: "direct-merged", status: "merged", executionKind: "direct_generation" },
      { id: "direct-completed", status: "completed", executionKind: "direct_generation" },
      { id: "note", status: "completed", executionKind: "note", userText: "Note" },
    ],
    runtimeId: "runtime",
  });
  assert.deepEqual(messages.flatMap(({ branch_point }) => branch_point ? [branch_point] : []),
    [...eligible, "direct-completed"]);
});

test("continues paging past ten pages and passes numeric cursor zero", async () => {
  const calls = [];
  const sessionClient = { turns: { listPaginated: async ({ cursor, limit, direction }) => {
    calls.push(cursor);
    assert.equal(limit, 100);
    assert.equal(direction, "older");
    const page = calls.length - 1;
    return { turns: [{ id: `turn-${page}` }], hasMore: page < 11, nextCursor: page };
  } } };
  const turns = await listSessionTurns(sessionClient);
  assert.equal(turns.length, 12);
  assert.equal(turns.at(-1).id, "turn-11");
  assert.deepEqual(calls.slice(0, 3), [undefined, 0, 1]);
});

test("rejects a repeated cursor instead of returning a partial history", async () => {
  const cursors = [1, 2, 1];
  const sessionClient = { turns: { listPaginated: async () => ({
    turns: [], hasMore: true, nextCursor: cursors.shift(),
  }) } };
  await assert.rejects(listSessionTurns(sessionClient), /分页游标未推进/);
});

test("detects live active turns and filters active conversation IDs in list and list_active", async () => {
  assert.equal(hasLiveActiveTurn(null), false);
  assert.equal(hasLiveActiveTurn({ activeTurn: null }), false);
  assert.equal(hasLiveActiveTurn({ activeTurn: { id: "t1", status: "running" } }), true);
  assert.equal(hasLiveActiveTurn({ activeTurn: { id: "t2", status: "queued" } }), true);
  assert.equal(hasLiveActiveTurn({ activeTurn: { id: "t3", status: "abort_requested" } }), true);
  assert.equal(hasLiveActiveTurn({ activeTurn: { id: "t4", status: "completed" } }), false);

  const sessions = [
    { id: "s-run", spaceId: "sp-1", title: "Running", activeTurn: { id: "t1", status: "running" } },
    { id: "s-idle", spaceId: "sp-1", title: "Idle", activeTurn: null },
    { id: "s-done", spaceId: "sp-2", title: "Done", activeTurn: { id: "t2", status: "completed" } },
    { id: "s-queue", spaceId: "sp-2", title: "Queued", activeTurn: { id: "t3", status: "queued" } },
    { id: "s-archived", spaceId: "sp-2", title: "Archived", archivedAt: 1,
      activeTurn: { id: "t5", status: "running" } },
  ];
  const mockClient = {
    spaces: {
      list: async () => ({ items: [{ id: "sp-1", name: "Home", slug: "home" }], pageInfo: { hasMore: false } }),
      getDefault: async () => ({ space: { id: "sp-1", name: "Home", slug: "home" } }),
    },
    user: {
      listSessions: async ({ archived }) => ({
        sessions: sessions.filter((session) => archived === "include" ||
          (archived === "only") === (session.archivedAt != null)),
        pageInfo: { hasMore: false },
      }),
    },
  };

  const listed = await listSpacesAndSessions({ runtimeId: "cohub-1", archived: false }, mockClient);
  assert.deepEqual(listed.activeConversationIds, ["cohub-1:sp-1/s-run", "cohub-1:sp-2/s-queue"]);

  const archived = await listSpacesAndSessions({ runtimeId: "cohub-1", archived: true }, mockClient);
  assert.deepEqual(archived.activeConversationIds, []);

  const active = await listActiveSessions({ runtimeId: "cohub-1" }, mockClient);
  assert.deepEqual(active.activeConversationIds,
    ["cohub-1:sp-1/s-run", "cohub-1:sp-2/s-queue", "cohub-1:sp-2/s-archived"]);
});

test("fork provenance is emitted only on the page ending at the inherited anchor", async () => {
  const pages = [
    [firstChildTurn],
    [anchorTurn],
    [{ ...anchorTurn, id: "earlier", sourceTurnId: "earlier", sequence: 3 }],
  ];
  const client = {
    user: { getSession() { assert.fail("canonical ID must use the Space-scoped detail"); } },
    space: () => ({
      session: () => ({
        async get() { return { session: childSession }; },
        turns: { async listPaginated({ cursor = 0 }) {
          return { turns: pages[cursor], hasMore: cursor < 2, nextCursor: cursor + 1 };
        } },
      }),
      sessions: { async list() { return { forks: [{ ...forkEdge, parentTitle: "Immediate parent" }] }; } },
    }),
  };
  const request = { nativeId: "space/child", runtimeId: "rt" };
  let olderCursor;
  const messages = [];
  do {
    const page = await readSessionHistoryPage({ ...request, before: olderCursor }, client);
    olderCursor = page.olderCursor;
    messages.unshift(...page.history.messages.map(({ id }) => id));
  } while (olderCursor);
  assert.deepEqual(messages, [
    "cohub-user:earlier", "cohub-assistant:earlier",
    "cohub-user:anchor", "cohub-assistant:anchor", originId, "cohub-user:new",
  ]);
});

test("Space-qualified reads start all four requests before the session detail completes", async () => {
  for (const [operation, reader] of [["read", readSessionHistory], ["read_page", readSessionHistoryPage]]) {
    const get = Promise.withResolvers();
    const started = [];
    const client = {
      user: { getSession() { assert.fail("unexpected unscoped session lookup"); } },
      references: { async query() { started.push("references"); return { references: [] }; } },
      space: () => ({
        session: () => ({
          get() { started.push("detail"); return get.promise; },
          turns: { async listPaginated() { started.push("turns"); return { turns: [], hasMore: false }; } },
        }),
        sessions: { async list() { started.push("fork"); return { forks: [] }; } },
      }),
    };
    const pending = reader({ operation, nativeId: "space/session", runtimeId: "rt" }, client);
    assert.deepEqual(started, ["detail", "turns", "fork", "references"]);
    get.resolve({ session: { id: "session", spaceId: "wrong" } });
    await assert.rejects(pending, /不在指定的 Space/);
  }
});

test("JSONL requests share the client, in-flight archives and Home, with auth and config invalidation", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "cohub-history-worker-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const auth = join(dir, "auth.json");
  await writeFile(auth, "{}");
  const input = new PassThrough();
  const output = new PassThrough();
  const lines = createInterface({ input: output })[Symbol.asyncIterator]();
  const next = async () => JSON.parse((await lines.next()).value);
  let clients = 0;
  let archiveKey = "archive";
  let archiveFailures = 0;
  let toolCalls = 0;
  let homeCalls = 0;
  const archiveCalls = [];
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const done = serve(input, output, async () => {
    clients++;
    return { sdk: {}, client: {
      models: { async list({ spaceId }) { assert.equal(spaceId, "home-space"); return {}; } },
      spaces: { async getOwnedBySlug() { homeCalls++; return { id: "home-space" }; } },
      space: () => ({
        session: () => ({
          async get() { return { session: childSession }; },
          turns: {
            async listPaginated() {
              return { turns: [{ ...anchorTurn, intermediateIndex: { messagesObjectKey: archiveKey } }], hasMore: false };
            },
            intermediate: {
              async get(id, key) {
                archiveCalls.push([id, key]);
                if (archiveCalls.length === 1) {
                  entered.resolve();
                  await release.promise;
                }
                if (key === "retry" && archiveFailures++ === 0) throw new Error("temporary");
                return { messages: key === "no-tools"
                  ? [{ id: "step", role: "assistant", content: [{ type: "text", text: "text only" }] }]
                  : [{ id: "step", role: "assistant", toolCallsObjectKey: "tools", content: [] }] };
              },
              async listToolCalls() { toolCalls++; return new Map(); },
            },
          },
        }),
      }),
    } };
  });
  t.after(() => { input.destroy(); output.destroy(); });
  assert.deepEqual(await next(), { type: "ready", protocol: 1 });
  const send = (id, operation, extra = {}) => input.write(JSON.stringify({
    id, request: { operation, configDir: dir, binary: "/cli", nativeId: "space/child", runtimeId: "rt", ...extra },
  }) + "\n");
  send(1, "read");
  await entered.promise;
  send(2, "read_page");
  send(3, "models");
  send(4, "models");
  assert.deepEqual([(await next()).id, (await next()).id].sort(), [3, 4]);
  release.resolve();
  const reads = [await next(), await next()];
  assert.ok(reads.every(({ ok }) => ok));
  assert.deepEqual(reads.map(({ id }) => id).sort(), [1, 2]);
  assert.deepEqual([clients, archiveCalls.length, toolCalls, homeCalls], [1, 1, 1, 1]);

  archiveKey = "no-tools";
  send(5, "read");
  assert.equal((await next()).ok, true);
  assert.deepEqual([archiveCalls.length, toolCalls], [2, 1]);
  archiveKey = "retry";
  send(6, "read");
  assert.equal((await next()).ok, true);
  send(7, "read");
  assert.equal((await next()).ok, true);
  assert.deepEqual([archiveCalls.length, toolCalls], [4, 2]);
  await writeFile(auth, '{"new":true}');
  send(8, "read");
  assert.equal((await next()).ok, true);
  assert.deepEqual([clients, archiveCalls.length], [2, 5]);
  send(9, "models", { authClientId: "different" });
  assert.equal((await next()).ok, true);
  assert.deepEqual([clients, homeCalls], [3, 2]);

  input.end();
  await done;
  output.end();
});

test("the history helper advertises --serve and exits on stdin EOF, or on idle", async () => {
  const child = spawn(process.execPath, [
    fileURLToPath(new URL("../../resources/cohub_history.mjs", import.meta.url)), "--serve",
  ], { stdio: ["pipe", "pipe", "inherit"] });
  const exit = once(child, "exit");
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  assert.deepEqual(JSON.parse((await lines.next()).value), { type: "ready", protocol: 1 });
  child.stdin.end();
  assert.deepEqual(await exit, [0, null]);

  const input = new PassThrough();
  const output = new PassThrough();
  await serve(input, output, () => assert.fail("no authenticated request"), 5);
  input.destroy();
  output.destroy();
});

test("a workspace list warms models for the owned Home even when the landing Space differs", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "cohub-home-hint-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const input = new PassThrough();
  const output = new PassThrough();
  t.after(() => { input.destroy(); output.destroy(); });
  const lines = createInterface({ input: output })[Symbol.asyncIterator]();
  const next = async () => JSON.parse((await lines.next()).value);
  const done = serve(input, output, async () => ({ sdk: {}, client: {
    spaces: {
      async list() {
        return { items: [
          { id: "shared", slug: "home", relation: "member" },
          { id: "owned", slug: "home", relation: "owner" },
        ], pageInfo: { hasMore: false } };
      },
      async getDefault() { return { space: { id: "landing", slug: "landing" } }; },
      async getOwnedBySlug() { assert.fail("the list should have supplied the owned Home"); },
    },
    user: { async listSessions() { return { sessions: [], pageInfo: { hasMore: false } }; } },
    models: { async list({ spaceId }) {
      assert.equal(spaceId, "owned");
      return {};
    } },
  } }));
  const send = (id, operation) => input.write(JSON.stringify({
    id, request: { binary: "/cli", configDir: dir, runtimeId: "rt", operation },
  }) + "\n");
  assert.deepEqual(await next(), { type: "ready", protocol: 1 });
  send(1, "list");
  const listed = await next();
  assert.equal(listed.data.defaultProjectId, "landing");
  send(2, "models");
  assert.deepEqual(await next(), { id: 2, ok: true, data: { contractVersion: 1, models: [] } });
  input.end();
  await done;
});

test("models list the cloud catalog, and a local Harness's own catalog when named", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "cohub-runtime-models-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const input = new PassThrough();
  const output = new PassThrough();
  t.after(() => { input.destroy(); output.destroy(); });
  const lines = createInterface({ input: output })[Symbol.asyncIterator]();
  const next = async () => JSON.parse((await lines.next()).value);
  let runtime = {
    kind: "local",
    online: true,
    runtimeId: "rt-1",
    capabilities: { models: [
      { harness: "claude", provider: "anthropic", id: "opus", name: "Opus", reasoning: true, isDefault: true },
      { harness: "codex", provider: "openai", id: "gpt", name: "GPT" },
      { harness: "cohub", provider: "cohub", id: "ignored" },
    ] },
  };
  const done = serve(input, output, async () => ({
    sdk: {},
    client: {
      models: { async list() { return { cohub: [{ id: "claude-opus-5-5", model: { name: "Claude Opus 5.5" } }] }; } },
      space: (spaceId) => ({
        async getRuntime() {
          assert.equal(spaceId, "space");
          if (runtime instanceof Error) throw runtime;
          return runtime;
        },
      }),
    },
  }));
  const readModels = (id, harness, runtimeId) => {
    input.write(JSON.stringify({
      id, request: { binary: "/cli", configDir: dir, runtimeId, operation: "models", spaceId: "space", harness },
    }) + "\n");
    return next();
  };
  const models = async (id, harness, runtimeId) => {
    const reply = await readModels(id, harness, runtimeId);
    assert.equal(reply.ok, true, reply.error);
    return reply.data.models.map(({ id, name, isDefault }) => [decodeCohubModelKey(id), name, isDefault ?? false]);
  };
  assert.deepEqual(await next(), { type: "ready", protocol: 1 });
  assert.deepEqual(await models(1), [
    [{ harness: "cohub", provider: "cohub", modelId: "claude-opus-5-5" }, "Claude Opus 5.5（cohub）", false],
  ]);
  assert.deepEqual(await models(2, "claude", "rt-1"), [
    [{ harness: "claude", provider: "anthropic", modelId: "opus" }, "Opus", true],
  ]);
  assert.equal((await readModels(5, "claude", "another-registration")).ok, false);
  runtime = { ...runtime, online: false };
  assert.equal((await models(3, "claude")).length, 1, "an offline runtime still names its catalog");
  runtime = Object.assign(new Error("SYNTHETIC_PRIVATE_DETAIL"), { status: 403 });
  const unreadable = await readModels(4, "claude");
  assert.deepEqual(unreadable, { id: 4, ok: true, data: { contractVersion: 1, spaceRuntimeFailure: "accessDenied" } });
  runtime = null;
  assert.deepEqual(await models(6, "claude"), []);
  input.end();
  await done;
});

test("Space runtime facts name a local runtime and its Harness approval modes", () => {
  assert.deepEqual(spaceRuntimeFacts({
    kind: "local", online: true, runtimeId: "rt-1",
    capabilities: { harnesses: ["claude", "codex", "pi", "cohub"], approvalModes: {
      claude: ["inherit", "auto"], codex: [3], pi: [],
    } },
  }), {
    kind: "local", connected: true, runtimeId: "rt-1", harnesses: ["claude", "codex", "pi"],
    approvalModes: { claude: ["inherit", "auto"], pi: [] },
  });
  const binding = { kind: "local", runtimeId: "rt-1" };
  assert.equal("harnesses" in spaceRuntimeFacts(binding), false);
  assert.deepEqual(spaceRuntimeFacts({ ...binding, capabilities: { harnesses: [] } }).harnesses, []);
  for (const runtime of [null, { kind: "cloud", runtimeId: "x" }]) {
    assert.deepEqual(spaceRuntimeFacts(runtime), { kind: "cloud" });
  }
  for (const runtime of [undefined, { kind: "local" }, { kind: "local", runtimeId: "rt@1" }]) {
    assert.deepEqual(spaceRuntimeFacts(runtime), { kind: "unavailable", reason: "invalidResponse" });
  }
});

test("turns on a local Harness name the derived agent", () => {
  assert.equal(cohubTurnRuntimeId("cohub-1", "claude", "rt-1"), "cohub-1#claude@rt-1");
  assert.equal(cohubTurnRuntimeId("cohub-1", "cohub", "rt-1"), "cohub-1");
  assert.equal(cohubTurnRuntimeId("cohub-1", "claude", null), null);
  assert.equal(cohubTurnRuntimeId("cohub-1", "claude", "rt@1"), null);
});
