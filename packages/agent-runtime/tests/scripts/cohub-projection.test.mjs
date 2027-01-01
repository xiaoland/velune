import assert from "node:assert/strict";
import test from "node:test";
import { once } from "node:events";
import { spawn } from "node:child_process";
import {
  decodeCohubModelKey,
  encodeCohubModelKey,
  projectTurnsToHistory,
  SettledTurnCache,
} from "../../resources/cohub_history.mjs";

test("model keys round-trip without colliding with saved legacy keys", () => {
  const tuples = [
    ["cohub", "p", "a::b"],
    ["p", "a", "b"],
    ["cohub", "p:", "a"],
    ["cohub", "p", ":a"],
    ["cohub", "p", "unicode::模型"],
    ["p::local", "vendor::p", "model::fast"],
  ];
  const keys = new Set();
  for (const [harness, provider, modelId] of tuples) {
    const key = encodeCohubModelKey(provider, modelId, harness);
    assert.deepEqual(decodeCohubModelKey(key), { harness, provider, modelId });
    keys.add(key);
  }
  assert.equal(keys.size, tuples.length);
  assert.equal(encodeCohubModelKey("p", "model"), "cohub::p::model");
  assert.equal(encodeCohubModelKey("a", "b", "p"), "cohub::p::a::b");
  assert.equal(encodeCohubModelKey("p", "model:fast"), "cohub::p::model:fast");
  assert.equal(encodeCohubModelKey("p", "a::b", "h"), "cohub::h::p::a::b");
  assert.deepEqual(decodeCohubModelKey("cohub::h::p::a::b"), { harness: "h", provider: "p", modelId: "a::b" });
  assert.deepEqual(decodeCohubModelKey("cohub::v3.provider::m"), { harness: "cohub", provider: "v3.provider", modelId: "m" });
  assert.deepEqual(decodeCohubModelKey("bare"), { harness: "cohub", provider: null, modelId: "bare" });
  assert.equal(decodeCohubModelKey("cohub::v3.invalid"), null);
});

test("history projects the complete Cohub model identity", async () => {
  const turn = { id: "turn", status: "completed", userText: "question", provider: "vendor::p", model: "a::b", meta: { harness: "h::local" } };
  const { messages } = await projectTurnsToHistory({ turns: [turn], runtimeId: "runtime" });
  const { provider_id, model_id } = messages[0].turn_settings.modelSelection.native;
  assert.equal(provider_id, turn.provider);
  assert.deepEqual(decodeCohubModelKey(model_id), {
    harness: turn.meta.harness, provider: turn.provider, modelId: turn.model,
  });
});

test("hydrates intermediate steps and the distinct final answer of a turn", async () => {
  const turn = {
    id: "turn-1",
    sequence: 1,
    status: "completed",
    userText: "question",
    assistantText: "final answer",
    intermediateIndex: { messagesObjectKey: "archive" },
    totalUsage: { input: 100, cacheRead: 480, cacheWrite: 90, output: 50 },
    finalUsage: { input: 28, output: 3, contextTokens: 35, contextWindow: 1000 },
  };
  const sessionClient = {
    turns: {
      intermediate: {
        get: async (id, key) => {
          assert.equal(id, "turn-1");
          assert.equal(key, "archive");
          return { messages: [
            { id: "m2", sequence: 2, role: "assistant", content: [{ type: "tool_use", id: "call", name: "read" }] },
            { id: "m1", sequence: 1, role: "system", text: "notice" },
          ] };
        },
        listToolCalls: async () => new Map([["m2", { toolCalls: [
          { id: "call", name: "read", result: { content: "result", isError: false } },
        ] }]]),
      },
    },
  };

  const { messages, executions } = await projectTurnsToHistory({ sessionClient, turns: [turn], runtimeId: "runtime" });
  assert.deepEqual(messages.map((message) => message.role), ["user", "system", "assistant", "assistant"]);
  assert.equal(messages[1].blocks[0].text, "notice");
  assert.equal(messages[2].blocks[0].output, "result");
  assert.equal(messages[3].blocks[0].text, "final answer");
  assert.equal(messages[0].turn_usage.inputTokens, 100);
  assert.equal(messages[0].turn_usage.cacheReadTokens, 480);
  assert.equal(messages[0].turn_usage.cacheWriteTokens, 90);
  assert.equal(messages[0].turn_usage.splitInput, true);
  assert.equal(messages[0].turn_usage.contextTokens, 35);
  assert.equal(messages[0].turn_usage.contextWindow, 1000);
  assert.deepEqual(executions.records[0].message_ids, messages.map((message) => message.id));
});

test("projects a billing interruption as a failed execution with its balance and conversion detail", async () => {
  const turn = {
    id: "billed", status: "interrupted", stopReason: "aborted", errorMessage: null,
    summary: {
      reason: "billing", finishReason: "interrupted", text: null,
      billing: {
        status: "blocked", netUsd: -0.24565966,
        conversion: {
          level: "hard", reason: "balance_not_positive",
          title: "Add credits to continue", message: "A positive balance is required to continue.",
        },
      },
    },
  };
  const { messages, executions } = await projectTurnsToHistory({ turns: [turn] });
  assert.deepEqual(messages.at(-1).blocks, [{
    kind: "runtimeFailure", failure: "other", retry: null,
    detail: "Cohub 余额不足\nAdd credits to continue\nA positive balance is required to continue.\n账户余额 -0.25 USD",
  }]);
  assert.deepEqual(executions.records[0], {
    id: "cohub-turn:billed", kind: "UserTurn", membership: "Native", message_ids: ["cohub-user:billed", "cohub-error:billed"], outcome: "failed",
  });
});

test("preserves diagnostic text and classifies error-driven interruptions", async (t) => {
  const cases = [
    { name: "explicit rate limit", status: "cancelled", errorMessage: "  Provider rate limit reached  ",
      summary: { reason: "abort" }, detail: "Provider rate limit reached", failure: "rateLimited" },
    { name: "summary text", status: "interrupted", summary: { text: "The provider closed the connection." },
      detail: "The provider closed the connection." },
    { name: "summary reason", status: "interrupted", summary: { reason: "provider_unavailable" },
      detail: "Cohub 终止原因：provider_unavailable" },
    { name: "blocked billing without a conversion", status: "interrupted", summary: { billing: { status: "blocked" } },
      detail: "Cohub 计费限制" },
    { name: "hard entitlement conversion", status: "cancelled",
      summary: { billing: { conversion: { level: "hard", reason: "feature_not_entitled", message: "Upgrade your plan." } } },
      detail: "Cohub 功能权限不足\nUpgrade your plan." },
    { name: "failed with billing reason", status: "failed", summary: { reason: "billing" },
      detail: "Cohub 计费限制" },
    { name: "failed with summary text", status: "failed", errorMessage: " ", summary: { text: "Unable to open a workspace." },
      detail: "Unable to open a workspace." },
    { name: "failed with summary reason", status: "failed", summary: { reason: "provider_disconnected" },
      detail: "Cohub 终止原因：provider_disconnected" },
    { name: "failed with no diagnostic", status: "failed", detail: "Cohub 执行失败" },
  ];
  for (const { name, detail, failure = "other", ...input } of cases) {
    await t.test(name, async () => {
      const { messages, executions } = await projectTurnsToHistory({
        turns: [{ id: "turn", errorMessage: null, ...input }],
      });
      assert.deepEqual(messages.at(-1).blocks, [{ kind: "runtimeFailure", failure, detail, retry: null }]);
      assert.equal(executions.records[0].outcome, "failed");
    });
  }
});

test("uses archived generation errors without attributing recovered messages or tool errors to the turn", async (t) => {
  const modelError = { id: "error", sequence: 2, role: "assistant", stopReason: "error", errorMessage: "Provider timed out." };
  const laterMessage = { id: "later", sequence: 3, role: "assistant", stopReason: "toolUse", content: [
    { type: "tool_use", id: "call", name: "read" },
    { type: "tool_result", tool_use_id: "call", is_error: true, content: "File missing." },
  ] };
  const cases = [
    { name: "failed turn uses the last generation error", status: "failed", details: [modelError],
      kind: "runtimeFailure", detail: "Provider timed out.", outcome: "failed" },
    { name: "failed generation result has user-facing text", status: "failed", details: [{
      id: "result", role: "assistant", text: "Image generation refused.", meta: { messageKind: "generation_result", generationStatus: "failed" },
    }], kind: "runtimeFailure", detail: "Image generation refused.", outcome: "failed" },
    { name: "later tool failure is not the terminal reason", status: "interrupted", details: [laterMessage, modelError],
      kind: "notice", detail: "已停止此轮执行", outcome: "cancelled" },
  ];
  for (const { name, status, details, kind, detail, outcome } of cases) {
    await t.test(name, async () => {
      const sessionClient = { turns: { intermediate: {
        get: async () => ({ messages: details, summary: { hasError: true } }),
        listToolCalls: async () => new Map(),
      } } };
      const { messages, executions } = await projectTurnsToHistory({
        sessionClient, turns: [{ id: "turn", status, intermediateIndex: { messagesObjectKey: "archive" } }],
      });
      const block = messages.at(-1).blocks[0];
      assert.equal(block.kind, kind);
      assert.equal(block.detail ?? block.text, detail);
      assert.equal(executions.records[0].outcome, outcome);
    });
  }
});

test("shows manual cancellation and steering as notices, including intentional interruption text", async () => {
  const { messages, executions } = await projectTurnsToHistory({ turns: [
    { id: "cancel", status: "cancelled", stopReason: "aborted" },
    { id: "steer", status: "interrupted", stopReason: "interrupted", summary: { reason: "steer", continuedByTurnId: "next" } },
    { id: "abort", status: "interrupted", summary: { reason: "abort", text: "执行已按请求停止。",
      billing: { status: "allowed_with_debt", conversion: { level: "soft", message: "Low balance" } } } },
  ] });
  assert.deepEqual(messages.filter((message) => message.role === "system").flatMap((message) => message.blocks), [
    { kind: "notice", text: "已停止此轮执行" },
    { kind: "notice", text: "已停止此轮执行，转入后续轮次" },
    { kind: "notice", text: "执行已按请求停止。" },
  ]);
  assert.deepEqual(executions.records.map((record) => record.outcome), ["cancelled", "cancelled", "cancelled"]);
});

test("shows a terminal generation result from its archive only once", async () => {
  const terminal = { id: "result", role: "assistant", text: "generated", meta: {
    messageKind: "generation_result",
    generationStatus: "completed",
  } };
  const sessionClient = { turns: { intermediate: {
    get: async () => ({ messages: [terminal] }),
    listToolCalls: async () => new Map(),
  } } };
  const { messages } = await projectTurnsToHistory({ sessionClient, runtimeId: "runtime", turns: [{
    id: "turn-1",
    status: "completed",
    userText: "generate",
    assistantText: "generated",
    intermediateIndex: { messagesObjectKey: "archive" },
    finalUsageIsTotal: true,
    finalUsage: { input: 100, output: 50 },
  }] });
  assert.deepEqual(messages.map((message) => message.blocks[0].text), ["generate", "generated"]);
  assert.equal(messages[0].turn_usage.contextTokens, null);
});

test("keeps last-request tokens out of a Cohub turn total without native total evidence", async () => {
  const turn = { id: "missing-total", status: "completed", userText: "Prompt",
    finalUsage: { input: 8, output: 5, contextTokens: 13 }, finalUsageIsTotal: false };
  const { messages } = await projectTurnsToHistory({ runtimeId: "runtime", turns: [turn] });
  const usage = messages[0].turn_usage;
  assert.equal(usage.inputTokens, null);
  assert.equal(usage.outputTokens, null);
  assert.equal(usage.contextTokens, 13);
});

test("accumulates known turn costs in sequence and prefers total usage", async () => {
  const { messages } = await projectTurnsToHistory({ runtimeId: "runtime", turns: [
    { id: "turn-2", sequence: 2, status: "completed", userText: "second",
      totalUsage: { input: 20 }, finalUsage: { cost: { total: 0.03 } } },
    { id: "turn-1", sequence: 1, status: "completed", userText: "first",
      totalUsage: { cost: { total: 0.01 } }, finalUsage: { cost: { total: 0.002 } } },
  ] });
  assert.deepEqual(messages.map((message) => message.turn_usage.sessionCostMicroUsd), [10_000, 40_000]);
});

test("hydrates long histories concurrently within a limit and projects in turn order", async () => {
  let active = 0;
  let peak = 0;
  const sessionClient = { turns: { intermediate: {
    get: async (id) => {
      peak = Math.max(peak, ++active);
      await new Promise((resolve) => setTimeout(resolve, id === "turn-1" ? 10 : 1));
      active--;
      if (id === "turn-2") throw new Error("archive unavailable");
      return { messages: [{ id: "step", role: "assistant", text: `step for ${id}` }] };
    },
    listToolCalls: async () => new Map(),
  } } };
  const turns = Array.from({ length: 15 }, (_, i) => ({
    id: `turn-${i + 1}`, sequence: i + 1, status: "completed", userText: "question",
    assistantText: "reply", intermediateIndex: { messagesObjectKey: "archive" },
  }));
  const { messages, executions } = await projectTurnsToHistory({
    sessionClient, runtimeId: "runtime", turns: [...turns].reverse(),
  });
  assert.ok(peak > 1 && peak <= 6);
  assert.deepEqual(executions.records.map((record) => record.id), turns.map((turn) => `cohub-turn:${turn.id}`));
  assert.ok(messages.some((message) => message.id === "cohub-msg:turn-1:step"));
  assert.ok(messages.some((message) => message.id === "cohub-assistant:turn-2"));
  assert.equal(messages.length, 44);
});

test("a short archive budget details the newest turns and leaves the rest to a long-lived cache", async () => {
  const read = [];
  const sessionClient = { turns: { intermediate: {
    get: async (id) => {
      read.push(id);
      await new Promise((resolve) => setTimeout(resolve, 15));
      return { messages: [{ id: "step", role: "assistant", text: `step for ${id}` }] };
    },
    listToolCalls: async () => new Map(),
  } } };
  const turns = Array.from({ length: 15 }, (_, i) => ({
    id: `turn-${i + 1}`, sequence: i + 1, status: "completed", userText: "question",
    assistantText: "reply", intermediateIndex: { messagesObjectKey: "archive" },
  }));
  const steps = (history) => history.messages.filter((m) => m.id.startsWith("cohub-msg:")).map((m) => m.id);
  const project = (settledTurnCache) => projectTurnsToHistory({
    sessionClient, runtimeId: "runtime", turns, settledTurnCache, archiveBudgetMs: 10, readUsageDetails: false,
  });

  const once = await project(new SettledTurnCache());
  assert.equal(once.archivesPending, true);
  assert.deepEqual(steps(once), turns.slice(9).map((turn) => `cohub-msg:${turn.id}:step`));
  assert.equal(once.executions.records.length, 15);
  assert.ok(once.messages.some((message) => message.id === "cohub-assistant:turn-1"));
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.equal(read.length, 6);

  read.length = 0;
  const cache = new SettledTurnCache({ background: true });
  assert.equal((await project(cache)).archivesPending, true);
  for (let waited = 0; read.length < 15 && waited < 2_000; waited += 10) {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  assert.deepEqual(read.slice(6, 12).toSorted(), turns.slice(3, 9).map((turn) => turn.id).toSorted());
  await new Promise((resolve) => setTimeout(resolve, 40));
  const whole = await project(cache);
  assert.equal(whole.archivesPending, false);
  assert.equal(steps(whole).length, 15);
  assert.equal(read.length, 15);
});

test("restores official uploaded images while retaining links when media is unavailable or untrusted", async (t) => {
  const asset = "https://cca.neta.art/chat-attachments/synthetic/photo.png";
  const unavailable = "https://cca.neta.art/chat-attachments/synthetic/missing.png";
  const foreign = "https://example.invalid/chat-attachments/synthetic/photo.png";
  const unrelated = "https://cca.neta.art/unrelated/synthetic/photo.png";
  const oversize = "https://cca.neta.art/chat-attachments/synthetic/large.png";
  const fetchMedia = t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(options.redirect, "error");
    assert.ok(options.signal instanceof AbortSignal);
    if (url.href === unavailable) return new Response(null, { status: 404 });
    return new Response(new Uint8Array([1, 2, 3]), { headers: {
      "content-type": "image/png",
      ...(url.href === oversize ? { "content-length": "30000000" } : {}),
    } });
  });
  const urls = [asset, unavailable, foreign, unrelated, oversize];
  const { messages } = await projectTurnsToHistory({ runtimeId: "runtime", turns: [{
    id: "turn", status: "completed",
    userContent: urls.map((url) => ({ type: "image", source: { type: "url", url } })),
  }] });
  const blocks = messages[0].blocks;
  assert.deepEqual(blocks[0], { kind: "image", media_type: "image/png", source: { kind: "data", data: "AQID" } });
  assert.deepEqual(blocks.slice(1), urls.slice(1).map((url) => ({ kind: "notice", text: `图片：${url}` })));
  assert.deepEqual(fetchMedia.mock.calls.map((call) => call.arguments[0].href), [asset, unavailable, oversize]);
});

test("degrades gracefully when intermediate tool calls fail and projects bidirectional turn_trigger and origin links", async () => {
  const parentId = "parent-sess";
  const parentSpace = "sp-parent";
  const childId = "child-sess";
  const childSpace = "sp-child";
  const mockClient = {
    references: {
      query: async ({ source }) => {
        if (source === `session:${parentId}`) {
          return {
            references: [{
              kind: "turn_trigger",
              sourceType: "turn",
              sourceId: "t-parent",
              sourceSessionId: parentId,
              meta: { targetSpaceId: childSpace, targetSessionId: childId, toolCallId: "call-spawn" },
            }],
          };
        }
        return { references: [] };
      },
    },
  };
  const sessionClient = {
    turns: {
      intermediate: {
        get: async (_id, _key, options) => {
          assert.ok(options?.signal instanceof AbortSignal);
          return {
            messages: [{ id: "m1", sequence: 1, role: "assistant", content: [{ type: "tool_use", id: "call-spawn", name: "bash" }] }],
          };
        },
        listToolCalls: async (_id, _msgs, options) => {
          assert.ok(options?.signal instanceof AbortSignal);
          throw new Error("S3 tool call archive timeout");
        },
      },
    },
  };
  const { messages } = await projectTurnsToHistory({
    client: mockClient,
    sessionClient,
    session: {
      id: parentId,
      meta: { origin: { spaceId: "sp-root", sessionId: "root-sess" } },
    },
    turns: [
      {
        id: "t-parent",
        sequence: 1,
        status: "completed",
        userText: "Start task",
        assistantText: "Dispatched task.",
        intermediateIndex: { messagesObjectKey: "k1" },
      },
      {
        id: "t-reply",
        sequence: 2,
        status: "completed",
        userText: `Reply from @[Home](cohub://spaces/${childSpace}/sessions/${childId}): · Done`,
        assistantText: "Noted",
        meta: { origin: { spaceId: childSpace, sessionId: childId } },
      },
    ],
    runtimeId: "cohub-1",
  });

  assert.match(messages[0].blocks[0].text, /\[Velune 协作消息\] 以上内容来自 Cohub 会话「来源会话」（conversation_id: cohub-1:sp-root\/root-sess）/);
  const toolMsg = messages.find((m) => m.id === "cohub-msg:t-parent:m1");
  assert.equal(toolMsg.blocks[0].kind, "tool");
  assert.equal(toolMsg.blocks[0].conversation_id, `cohub-1:${childSpace}/${childId}`);
  const assistantMsg = messages.find((m) => m.id === "cohub-assistant:t-parent");
  assert.match(assistantMsg.blocks[0].text, new RegExp(`\\[打开已创建的会话\\]\\(cohub://spaces/${childSpace}/sessions/${childId}\\)`));
  const replyUser = messages.find((m) => m.id === "cohub-user:t-reply");
  assert.ok(replyUser.blocks[0].text.startsWith("Done\n\n[Velune 协作消息] 以上内容来自 Cohub 会话「Home」（conversation_id: cohub-1:sp-child/child-sess）"));
});
