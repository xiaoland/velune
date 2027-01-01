import http from "node:http";

const writes = [];
const pages = [];
let paginated = false;
let sessionTitle = "Initial Title";
let sessionActivity = "2026-11-27T00:00:02Z";
let sessionSource;
let archived = false;
let forkedSession = null;
const promptGates = [];
const promptReleases = [];
const forkEdge = {
  id: "edge", spaceId: "space-home", parentSessionId: "sess-1", childSessionId: "fork-1",
  rootSessionId: "sess-1", depth: 1, anchorSourceSessionId: "sess-1",
  anchorTurnId: "turn-1", anchorSequence: 1, ancestorSessionIds: ["sess-1"],
  sessionPath: ["sess-1", "fork-1"], createdBy: "user-1", createdAt: "2026-11-27T00:03:00Z"
};
let turns = [
  {
    id: "turn-1",
    sessionId: "sess-1",
    sequence: 1,
    status: "completed",
    executionKind: "agent",
    userText: "Hello Cohub",
    userContent: [{ type: "text", text: "Hello Cohub" }],
    assistantText: "Hi from cloud",
    assistantContent: [{ type: "text", text: "Hi from cloud" }],
    provider: "anthropic",
    model: "claude-sonnet-4",
    thinkingLevel: "medium",
    meta: { harness: "codex" },
    intermediateIndex: { version: 1, messagesObjectKey: "inter-1" },
    finalUsage: { inputTokens: 10, outputTokens: 20, costUsd: 0.01 },
    createdAt: "2026-11-27T00:00:00Z",
    completedAt: "2026-11-27T00:00:02Z"
  }
];
let devicePolls = 0;
let baseUrl = "";

function sessionAttribution() {
  return sessionSource === undefined ? { initiator: "human" } : { source: sessionSource, meta: {} };
}

const server = http.createServer(async (req, res) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const rawBody = Buffer.concat(chunks).toString("utf8");
  const url = new URL(req.url, baseUrl);
  const json = (status, body) => {
    res.writeHead(status, { "Content-Type": "application/json" });
    res.end(JSON.stringify(body));
  };

  if (url.pathname === "/oidc/device/auth") {
    return json(200, {
      device_code: "dev-code-123",
      user_code: "ABCD-EFGH",
      verification_uri: `${baseUrl}/verify`,
      verification_uri_complete: `${baseUrl}/verify?code=ABCD-EFGH`,
      expires_in: 600,
      interval: 1
    });
  }
  if (url.pathname === "/oidc/token") {
    const params = new URLSearchParams(rawBody);
    if (params.get("grant_type") === "refresh_token") {
      if (params.get("scope") !== "openid offline_access") {
        return json(400, { error: "invalid_scope" });
      }
      return json(200, {
        access_token: "refreshed-token",
        refresh_token: "refresh-2",
        token_type: "Bearer",
        expires_in: 3600
      });
    }
    devicePolls += 1;
    if (devicePolls < 2) {
      return json(400, { error: "authorization_pending" });
    }
    return json(200, {
      access_token: "access-token-1",
      refresh_token: "refresh-token-1",
      token_type: "Bearer",
      expires_in: 3600
    });
  }
  if (url.pathname === "/oidc/token/revocation") {
    return json(200, { ok: true });
  }
  if (url.pathname === "/s3/inter-1") {
    return json(200, {
      version: 1,
      messages: [{
        id: "m-1",
        sessionId: "sess-1",
        role: "assistant",
        content: [
          { type: "thinking", thinking: "checking files" },
          { type: "tool_use", id: "call-1", name: "read_file", input: { path: "README.md" } },
          { type: "text", text: "Looking up the file" }
        ],
        toolCallsObjectKey: "tc-1",
        createdAt: "2026-11-27T00:00:01Z"
      }]
    });
  }
  if (url.pathname === "/s3/tc-1") {
    return json(200, {
      version: 1,
      toolCalls: [{ id: "call-1", name: "read_file", input: { path: "README.md" }, result: { content: "hello readme", isError: false } }]
    });
  }
  if (req.headers.authorization !== "Bearer access-token-1" && req.headers.authorization !== "Bearer refreshed-token") {
    return json(401, { message: "unauthorized" });
  }
  if (url.pathname === "/api/me") {
    return json(200, {
      uuid: "user-1",
      email: "tester@cohub.live",
      profile: { userUuid: "user-1", username: "tester", displayName: "Tester", avatarUrl: null }
    });
  }
  if (url.pathname === "/api/spaces") {
    return json(200, {
      items: [{ id: "space-home", name: "Home", slug: "home", title: "Home", userUuid: "user-1", status: "active", meta: null, createdAt: "2026-11-27T00:00:00Z", updatedAt: "2026-11-27T00:00:00Z" }],
      pageInfo: { hasMore: false, nextCursor: null }
    });
  }
  if (url.pathname === "/api/spaces/default") {
    return json(200, { space: { id: "space-landing", name: "Landing", slug: "landing", title: "Landing" } });
  }
  if (url.pathname === "/api/me/spaces/by-slug/home") {
    return json(200, { id: "space-home", name: "Home", slug: "home", title: "Home" });
  }
  if (url.pathname === "/api/me/spaces/home" && req.method === "POST") {
    return json(200, { id: "space-home", name: "Home", slug: "home", title: "Home" });
  }
  if (url.pathname === "/api/me/sessions") {
    const filter = url.searchParams.get("archived") ?? "exclude";
    const match = filter === "only" ? archived : !archived;
    return json(200, {
      sessions: match ? [{
        id: "sess-1",
        spaceId: "space-home",
        title: sessionTitle,
        ...sessionAttribution(),
        latestMessageText: "Hello Cohub",
        activeTurn: !archived ? { id: "turn-live", status: "running" } : null,
        createdAt: "2026-11-27T00:00:00Z",
        updatedAt: "2026-11-27T00:00:02Z",
        lastMessageAt: sessionActivity
      }, ...(!archived && forkedSession ? [forkedSession] : [])] : [],
      pageInfo: { hasMore: false, nextCursor: null }
    });
  }
  if (url.pathname === "/api/sessions/sess-1" && req.method === "GET") {
    return json(200, {
      space: { id: "space-home", name: "Home", slug: "home" },
      session: { id: "sess-1", spaceId: "space-home", title: sessionTitle, activeTurn: paginated ? turns.find(({ status }) => status === "running") : null,
        ...sessionAttribution(),
        lastMessageAt: sessionActivity,
        archivedAt: archived ? "2026-11-27T00:01:00Z" : null }
    });
  }
  if (url.pathname === "/api/sessions/sess-1" && req.method === "PATCH") {
    const body = JSON.parse(rawBody);
    sessionTitle = body.title;
    return json(200, { session: { id: "sess-1", spaceId: "space-home", title: sessionTitle } });
  }
  if (url.pathname === "/api/sessions/sess-1/archive") {
    archived = req.method === "PUT";
    return json(200, { session: { id: "sess-1", spaceId: "space-home", archivedAt: archived ? "2026-11-27T00:01:00Z" : null } });
  }
  if (url.pathname === "/api/sessions/sess-1/turns") {
    if (paginated) {
      const cursor = url.searchParams.get("cursor");
      pages.push(cursor);
      const candidates = turns.filter(turn => cursor === null || turn.sequence < Number(cursor))
        .sort((a, b) => b.sequence - a.sequence);
      const page = candidates.slice(0, cursor === null ? 4 : 100);
      return json(200, { turns: page, hasMore: candidates.length > page.length,
        nextCursor: page.at(-1)?.sequence });
    }
    return json(200, {
      session: { id: "sess-1", spaceId: "space-home", title: sessionTitle },
      turns,
      hasMore: false,
      nextCursor: null
    });
  }
  const singleTurn = url.pathname.match(/^\/api\/sessions\/sess-1\/turns\/([^/]+)$/);
  if (singleTurn && req.method === "GET") {
    const turn = turns.find(({ id }) => id === singleTurn[1]);
    return turn ? json(200, { turn }) : json(404, { message: "Missing turn" });
  }
  if (url.pathname === "/api/sessions/sess-1/turns/turn-1/signed-urls") {
    return json(200, { urls: { "inter-1": `${baseUrl}/s3/inter-1`, "tc-1": `${baseUrl}/s3/tc-1` } });
  }
  if (url.pathname === `/api/sessions/sess-1/turns/${forkEdge.anchorTurnId}/fork` && req.method === "POST") {
    const body = JSON.parse(rawBody);
    if (forkedSession || body.title !== "Initial Title (1)") return json(400, { message: "Unexpected fork request" });
    forkedSession = { id: "fork-1", spaceId: "space-home", title: body.title,
      source: sessionSource, meta: { fork: { createdBy: forkEdge.createdBy } } };
    return json(201, { session: forkedSession, fork: forkEdge });
  }
  if (forkedSession && url.pathname === "/api/sessions/fork-1") {
    return json(200, { space: { id: "space-home" }, session: forkedSession });
  }
  if (forkedSession && url.pathname === "/api/sessions/fork-1/turns") {
    return json(200, {
      turns: turns.filter(turn => turn.sequence <= forkEdge.anchorSequence).map(turn => ({
        ...turn, sessionId: "fork-1", sourceSessionId: "sess-1", sourceTurnId: turn.id, intermediateIndex: null,
      })),
      hasMore: false, nextCursor: null
    });
  }
  if (url.pathname === "/api/spaces/space-home/sessions") {
    const ids = url.searchParams.get("ids").split(",");
    const mode = url.searchParams.get("archived");
    if (url.searchParams.get("includeForks") !== "1") return json(400, { message: "Expected fork lookup" });
    if (mode === "exclude" && (!forkedSession || ids.join(",") !== "sess-1,fork-1")) {
      return json(503, { message: "Synthetic batch lineage outage" });
    }
    return json(200, { forks: ids.includes("fork-1") ? [{ ...forkEdge, parentTitle: sessionTitle }] : [] });
  }
  if (url.pathname === "/api/models") {
    if (url.searchParams.get("spaceId") !== "space-home") {
      return json(400, { message: "Expected the Home Space model catalog" });
    }
    return json(200, {
      anthropic: [{
        provider: "anthropic",
        id: "claude-sonnet-4",
        model: { id: "claude-sonnet-4", name: "Claude Sonnet 4", reasoning: true }
      }]
    });
  }
  if (url.pathname === "/api/spaces/space-home/prompt" && req.method === "POST") {
    const body = JSON.parse(rawBody);
    const source = body.source ?? "public_api";
    if (!body.sessionId) sessionSource = source;
    if (turns.length === 0) sessionActivity = "2026-11-27T00:02:02Z";
    writes.push(["prompt", body.clientMessageId]);
    const active = turns.find(({ status }) => status === "running");
    const gate = promptGates.shift();
    const turnId = `turn-${turns.length + 1}`;
    const text = (body.content || []).filter(b => b.type === "text").map(b => b.text).join("\n");
    turns.push({
      id: turnId,
      sessionId: "sess-1",
      sequence: turns.length + 1,
      status: active ? "queued" : gate ? "running" : "completed",
      intent: body.intent,
      meta: { clientMessageId: body.clientMessageId, source },
      executionKind: "agent",
      userText: text,
      userContent: body.content,
      assistantText: `Echo: ${text}`,
      assistantContent: [{ type: "text", text: `Echo: ${text}` }],
      provider: body.provider || "anthropic",
      model: body.model || "claude-sonnet-4",
      thinkingLevel: body.thinkingLevel || null,
      createdAt: "2026-11-27T00:02:00Z",
      completedAt: "2026-11-27T00:02:01Z"
    });
    if (gate) await gate;
    return json(200, {
      mode: active ? "queued" : "immediate",
      session: { id: "sess-1", spaceId: "space-home", title: sessionTitle, activeTurn: active, lastMessageAt: sessionActivity,
        ...sessionAttribution() },
      turn: turns[turns.length - 1]
    });
  }
  if (url.pathname === "/api/testing/hold-prompt") {
    promptGates.push(new Promise(resolve => { promptReleases.push(resolve); }));
    return json(200, { ok: true });
  }
  if (url.pathname === "/api/testing/release-prompt") {
    promptReleases.shift()();
    return json(200, { ok: true });
  }
  if (url.pathname === "/api/testing/state") {
    return json(200, { writes, pages, turns: Object.fromEntries(turns.map(turn => [turn.id, turn])) });
  }
  if (url.pathname === "/api/testing/seed-public-api-session") {
    sessionSource = "public_api";
    return json(200, { ok: true });
  }
  if (url.pathname === "/api/testing/empty-session") {
    turns = [];
    sessionActivity = null;
    return json(200, { ok: true });
  }
  if (url.pathname === "/api/testing/merged") {
    Object.assign(forkEdge, { anchorTurnId: "addition", anchorSequence: 2 });
    paginated = true;
    turns = [
      { id: "target", sequence: 1, status: "failed", userText: "same", assistantText: "partial reply", errorMessage: "failed" },
      { id: "addition", sequence: 2, status: "merged", userText: "same", intent: "steer",
        summary: { reason: "merge", mergedIntoTurnId: "target" } },
      ...[3, 4, 5].map(sequence => ({ id: "later-" + sequence, sequence, status: "completed", userText: "later" })),
    ];
    return json(200, { ok: true });
  }
  if (url.pathname === "/api/testing/gap" && req.method === "POST") {
    paginated = true;
    turns.find(({ id }) => id === "external").status = "completed";
    for (let i = 0; i < 6; i++) {
      turns.push({ id: `gap-${i}`, sequence: turns.length + 1, status: "completed",
        userText: `Cloud input ${i}`, assistantText: `Cloud reply ${i}` });
    }
    turns.push({ id: "new-active", sequence: turns.length + 1, status: "running",
      userText: "Cloud still running" });
    return json(200, { ok: true });
  }
  if (url.pathname === "/api/testing/finish" && req.method === "POST") {
    for (const turn of turns) {
      if (turn.status === "queued") turn.sequence = Math.max(...turns.map(t => t.sequence)) + 1;
      if (turn.status === "running" || turn.status === "queued") turn.status = "completed";
    }
    return json(200, { ok: true });
  }
  if (url.pathname === "/api/testing/external" && req.method === "POST") {
    turns.push(
      { id: "external", sequence: turns.length + 1, status: "running", userText: "External run" },
      { id: "web-queue", sequence: turns.length + 2, status: "queued", userText: "Follow-up from web" }
    );
    return json(200, { ok: true });
  }
  const queueAction = url.pathname.match(/^\/api\/spaces\/space-home\/sessions\/sess-1\/turns\/([^/]+)\/(steer|cancel)$/);
  if (queueAction && req.method === "POST") {
    writes.push([queueAction[2], queueAction[1]]);
    const turn = turns.find(({ id }) => id === queueAction[1]);
    if (turn?.status !== "queued") return json(409, { message: "Turn is no longer queued" });
    if (queueAction[2] === "steer") turn.intent = "steer";
    else turn.status = "cancelled";
    return json(200, { ok: true, turn, affectedTurns: [] });
  }
  if (url.pathname === "/api/sessions/sess-1/abort" && req.method === "POST") {
    const body = JSON.parse(rawBody);
    writes.push(["abort", body.turnId]);
    const turn = turns.find(({ id }) => id === body.turnId);
    if (turn?.status !== "running") return json(409, { message: "Wrong active turn" });
    turn.status = "abort_requested";
    return json(200, { ok: true });
  }
  return json(404, { message: `not found: ${url.pathname}` });
});

server.listen(0, "127.0.0.1", () => {
  const addr = server.address();
  baseUrl = `http://127.0.0.1:${addr.port}`;
  process.stdout.write(JSON.stringify({ baseUrl, wsUrl: `ws://127.0.0.1:${addr.port}/ws` }) + "\n");
});
