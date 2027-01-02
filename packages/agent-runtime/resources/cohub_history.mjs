import { statSync } from "node:fs";
import { createHash } from "node:crypto";
import { createInterface } from "node:readline";
import { resolveCohubConfig } from "./cohub_sdk.mjs";
import { createAuthedCohubClient } from "./cohub_auth.mjs";
import { mergeTargetId } from "./cohub_executions.mjs";
import {
  LIVE_TURN_STATUSES,
  compareTurns,
  cohubContentVersion,
  controlTurn,
  encodeCohubModelKey,
  formatCohubNativeId,
  hasLiveActiveTurn,
  parseCohubNativeId,
  projectQueuedMessages,
  spaceName,
  summarizeSession,
  turnSettings,
  turnUsageCostUsd,
  usableRuntimeAddressPart,
} from "./cohub_turns.mjs";
import {
  COMPLETE_READ_ARCHIVE_BUDGET_MS,
  SettledTurnCache,
  projectTurnsToHistory,
  readForkMetadata,
  readSessionFork,
  readSessionTriggers,
} from "./cohub_archive.mjs";

export {
  cohubContentVersion,
  LIVE_TURN_STATUSES,
  MODEL_KEY_PREFIX,
  cohubFileReferenceBlock,
  cohubForkParentId,
  cohubTurnRuntimeId,
  compareTurns,
  controlTurn,
  decodeCohubModelKey,
  encodeCohubModelKey,
  formatCohubNativeId,
  hasLiveActiveTurn,
  parseCohubNativeId,
  projectCohubError,
  projectContentBlocks,
  projectQueuedMessages,
  projectTurnUsage,
  projectTurnUserMessage,
  resolveCohubInitiator,
  sessionActivityUnixMs,
  splitLiveTurns,
  toUnixMs,
  turnTotalUsage,
  turnUsageCostUsd,
  withTurnUsage,
} from "./cohub_turns.mjs";
export {
  SettledTurnCache,
  needsTurnUsage,
  projectTurnsToHistory,
  readSessionFork,
  readSessionTriggers,
} from "./cohub_archive.mjs";

const SPACE_RUNTIME_READS = 6;
const ACCOUNT_SESSION_PAGE_SIZE = 500;
const SPACE_AUXILIARY_TIMEOUT_MS = 8_000;

async function historyStep(step, read) {
  const started = Date.now();
  try {
    return await read();
  } catch (error) {
    const timeout = error?.name === "TimeoutError" || error?.name === "AbortError";
    const network = error?.message === "fetch failed";
    if (!timeout && !network) throw error;
    const code = timeout ? "timeout" : "transport";
    const reason = timeout ? "请求超时" : "网络请求失败";
    throw Object.assign(new Error(`${step}${reason}（${Date.now() - started} ms）`), { code });
  }
}

async function mapBounded(items, limit, map) {
  const results = new Array(items.length);
  let next = 0;
  const worker = async () => {
    while (next < items.length) {
      const index = next++;
      results[index] = await map(items[index]);
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
  return results;
}

export function spaceRuntimeFacts(runtime) {
  if (runtime === null || runtime?.kind === "cloud") {
    return { kind: "cloud" };
  }
  if (runtime?.kind !== "local" || !usableRuntimeAddressPart(runtime.runtimeId)) {
    return { kind: "unavailable", reason: "invalidResponse" };
  }
  const capabilities = runtime.capabilities ?? {};
  const harnesses = Array.isArray(capabilities.harnesses)
    ? capabilities.harnesses.filter((harness) => typeof harness === "string" && harness && harness !== "cohub")
    : undefined;
  const approvalModes = {};
  for (const harness of harnesses ?? []) {
    const modes = capabilities.approvalModes?.[harness];
    if (Array.isArray(modes) && modes.every((mode) => typeof mode === "string" && mode)) {
      approvalModes[harness] = modes;
    }
  }
  return {
    kind: "local", connected: runtime.online === true, runtimeId: runtime.runtimeId, approvalModes,
    ...(harnesses === undefined ? {} : { harnesses }),
  };
}

async function collectPages(readPage) {
  const items = [];
  const seenCursors = new Set();
  let cursor;
  for (;;) {
    const page = await readPage(cursor);
    for (const item of page.items) items.push(item);
    if (!page.hasMore) return items;
    if (page.nextCursor == null || seenCursors.has(page.nextCursor)) {
      throw new Error("Cohub 分页游标未推进");
    }
    cursor = page.nextCursor;
    seenCursors.add(cursor);
  }
}

export function listSessionTurns(sessionClient) {
  return collectPages(async (cursor) => {
    const page = await sessionClient.turns.listPaginated({ cursor, limit: 100, direction: "older" });
    return { items: page.turns, hasMore: page.hasMore, nextCursor: page.nextCursor };
  });
}

async function listSessionsWithForks(client, archived) {
  const forks = new Map();
  const missingBySpace = new Map();
  let includeForks = true;
  const collectForks = (records) => {
    for (const fork of records ?? []) {
      if (fork?.spaceId && fork.childSessionId) {
        forks.set(formatCohubNativeId(fork.spaceId, fork.childSessionId), fork);
      }
    }
  };
  const sessions = await collectPages(async (cursor) => {
    const options = { limit: ACCOUNT_SESSION_PAGE_SIZE, cursor, archived };
    // This is the directory read itself. The short optional-fork timeout would
    // discard a valid slow page and turn it into one lookup per Space.
    let page;
    if (includeForks) {
      try {
        page = await client.user.listSessions({ ...options, includeForks: true });
      } catch (error) {
        if (error?.status !== 400 && error?.status !== 422) throw error;
        includeForks = false;
      }
    }
    page ??= await client.user.listSessions(options);
    if (Array.isArray(page.forks)) {
      collectForks(page.forks);
    } else {
      includeForks = false;
      for (const { spaceId, id } of page.sessions) {
        if (!spaceId) continue;
        if (!missingBySpace.has(spaceId)) missingBySpace.set(spaceId, new Set());
        missingBySpace.get(spaceId).add(id);
      }
    }
    return { items: page.sessions, ...page.pageInfo };
  });
  const lookups = [];
  if (client.space) {
    for (const [spaceId, ids] of missingBySpace) {
      const list = [...ids];
      for (let offset = 0; offset < list.length; offset += 100) {
        lookups.push(() => readForkMetadata((fetch) => client.space(spaceId).sessions.list({
          ids: list.slice(offset, offset + 100), includeForks: true, archived,
        }, fetch)));
      }
    }
  }
  for (const page of await mapBounded(lookups, SPACE_RUNTIME_READS, (read) => read())) {
    if (Array.isArray(page?.forks)) collectForks(page.forks);
  }
  return { sessions, forks };
}

async function listAccountSpaces(client, home) {
  const [spaces, defaultSpace] = await Promise.all([
    historyStep("读取 Space 列表", () => collectPages(async (cursor) => {
      const page = await client.spaces.list({ filter: "all", limit: 100, cursor });
      return { items: page.items, ...page.pageInfo };
    })),
    (async () => {
      try {
        const signal = AbortSignal.timeout(SPACE_AUXILIARY_TIMEOUT_MS);
        return (await client.spaces.getDefault((input, init) => fetch(input, { ...init, signal })))?.space;
      } catch {
        return null;
      }
    })(),
  ]);
  const ownedHome = spaces.find((space) => space.slug === "home" && space.relation === "owner");
  if (ownedHome) home?.remember(ownedHome.id);
  const defaultSpaceId = defaultSpace?.id || null;
  if (defaultSpaceId && !spaces.some((space) => space.id === defaultSpaceId)) {
    spaces.unshift(defaultSpace);
  }

  const bindings = new Map();
  await mapBounded(spaces, SPACE_RUNTIME_READS, async ({ id }) => {
    bindings.set(id, (await readSpaceRuntime(client, id)).facts);
  });
  return { spaces, defaultSpaceId, bindings };
}

async function latestContentVersion(client, session) {
  if (!session.lastMessageId && !session.lastMessageAt && !session.activeTurn && !session.lastTurnIssue) return null;
  const turns = client.space?.(session.spaceId)?.session?.(session.id)?.turns;
  if (!turns?.listPaginated) return null;
  let cursor;
  do {
    const page = await turns.listPaginated({ cursor, limit: 4, direction: "older" });
    const version = cohubContentVersion(page.turns);
    if (version) return version;
    if (!page.hasMore || page.nextCursor == null || page.nextCursor === cursor) return null;
    cursor = page.nextCursor;
  } while (true);
}

export async function listSpacesAndSessions(request, clientOverride = null, home = null) {
  const { client } = clientOverride ? { client: clientOverride } : await createAuthedCohubClient(request);
  const archived = request.archived === true ? "only" : "exclude";
  const [{ spaces, defaultSpaceId, bindings }, { sessions, forks }, accountId] = await Promise.all([
    listAccountSpaces(client, home),
    historyStep("读取账号会话索引", () => listSessionsWithForks(client, archived)),
    (async () => {
      try {
        const me = await client.user.getMe();
        const uuid = typeof me?.uuid === "string" ? me.uuid.trim() : "";
        return uuid ? JSON.stringify([resolveCohubConfig(request).apiBaseUrl, uuid]) : null;
      } catch {
        return null;
      }
    })(),
  ]);

  // A session can reference a Space outside the account directory. Keep
  // its project and assignment, but don't infer a binding (even Cloud).
  // History reads and model selection resolve the exact Space on demand.
  const spaceById = new Map(spaces.map((s) => [s.id, s]));
  for (const session of sessions) {
    if (session.spaceId && !spaceById.has(session.spaceId)) {
      spaceById.set(session.spaceId, {
        id: session.spaceId,
        name: session.space?.name ?? session.space?.title ?? session.spaceId,
        slug: session.space?.slug ?? null,
        title: session.space?.title ?? null,
      });
    }
  }

  const projects = Array.from(spaceById.values(), (space) => ({
    id: space.id,
    name: spaceName(space),
    roots: [],
    kind: {
      kind: "cohubSpace",
      slug: space.slug ?? null,
      isDefault: space.id === defaultSpaceId,
      runtime: bindings.get(space.id) ?? null,
    },
  }));

  const assignments = {};
  const conversations = [];
  const activeConversationIds = [];
  const versions = await mapBounded(sessions, SPACE_RUNTIME_READS, (session) => latestContentVersion(client, session));
  for (const [index, session] of sessions.entries()) {
    const summary = summarizeSession(session, request.runtimeId,
      forks.get(formatCohubNativeId(session.spaceId, session.id)), versions[index]);
    conversations.push(summary);
    if (session.spaceId) {
      assignments[summary.id] = session.spaceId;
    }
    if (request.archived !== true && hasLiveActiveTurn(session)) {
      activeConversationIds.push(summary.id);
    }
  }

  return {
    contractVersion: 1,
    cohubAccount: accountId ? { id: accountId, spaceIds: spaces.map(({ id }) => id) } : null,
    defaultProjectId: defaultSpaceId,
    projects,
    assignments,
    conversations,
    activeConversationIds,
  };
}

export async function listActiveSessions(request, clientOverride = null) {
  const { client } = clientOverride ? { client: clientOverride } : await createAuthedCohubClient(request);
  const sessions = await collectPages(async (cursor) => {
    const page = await client.user.listSessions({ limit: ACCOUNT_SESSION_PAGE_SIZE, cursor, archived: "include" });
    return { items: page.sessions, ...page.pageInfo };
  });
  const activeConversationIds = [];
  for (const session of sessions) {
    if (hasLiveActiveTurn(session)) {
      activeConversationIds.push(summarizeSession(session, request.runtimeId).id);
    }
  }
  return {
    contractVersion: 1,
    activeConversationIds,
  };
}

export async function readHistoryInputs(client, parsed, readTurns, knownFork) {
  let { spaceId, sessionId } = parsed;
  let sessionPromise;
  if (spaceId) {
    sessionPromise = client.space(spaceId).session(sessionId).get().then(({ session }) => {
      if (session.spaceId && session.spaceId !== spaceId) {
        throw new Error("Cohub 会话不在指定的 Space");
      }
      return { ...session, spaceId };
    });
  } else {
    const { space, session } = await client.user.getSession(sessionId);
    spaceId = session.spaceId ?? space.id;
    sessionPromise = { ...session, spaceId };
  }
  const sessionClient = client.space(spaceId).session(sessionId);
  const [session, turns, fork, triggersByTurn, spaceRuntime] = await Promise.all([
    sessionPromise,
    historyStep("读取会话轮次", () => readTurns(sessionClient)),
    knownFork === undefined ? readSessionFork(client, { id: sessionId, spaceId }) : knownFork,
    readSessionTriggers(client, sessionId),
    readSpaceRuntime(client, spaceId),
  ]);
  const spaceRuntimeId = spaceRuntime.facts.runtimeId ?? null;
  return { client, sessionClient, session, turns, fork, triggersByTurn, spaceRuntimeId };
}

export async function readSessionHistory(request, client, settledTurnCache) {
  const inputs = await readHistoryInputs(client, parseCohubNativeId(request.nativeId), listSessionTurns);
  return projectSessionHistory(inputs, request.runtimeId, settledTurnCache, COMPLETE_READ_ARCHIVE_BUDGET_MS);
}

async function projectSessionHistory(inputs, runtimeId, settledTurnCache, archiveBudgetMs) {
  const { messages, executions, head, queued, archivesPending } = await projectTurnsToHistory({
    ...inputs, runtimeId, settledTurnCache, fork: inputs.fork ?? null, archiveBudgetMs,
  });
  const response = sessionHistoryResponse(inputs.session, runtimeId, messages, executions, inputs.fork, head, queued, inputs.turns);
  response.history.resumeBasis = turnResumeBasis(inputs.turns, inputs.spaceRuntimeId, head);
  response.history.archivesPending = archivesPending;
  return response;
}

export async function readSessionHistoryPage(request, clientOverride = null, settledTurnCache) {
  const { client } = clientOverride ? { client: clientOverride } : await createAuthedCohubClient(request);
  const before = request.before == null ? undefined : JSON.parse(request.before);
  const cursor = before?.cursor ?? before;
  const inputs = await readHistoryInputs(client, parseCohubNativeId(request.nativeId),
    (sessionClient) => sessionClient.turns.listPaginated({ cursor, limit: 4, direction: "older" }));
  const { session, turns: initial } = inputs;
  const first = request.before == null;
  const live = hasLiveActiveTurn(session) || initial.turns.some(({ status }) => LIVE_TURN_STATUSES.has(status));
  if (first && !request.forSubmission && live) return null;

  // Compare the source metadata and newest window before loading the older turn basis.
  const sourceRevision = first && session.updatedAt && !live
    ? createHash("sha256").update(JSON.stringify([
        session, initial, inputs.fork, [...inputs.triggersByTurn], inputs.spaceRuntimeId,
      ])).digest("hex")
    : undefined;
  if (sourceRevision && request.knownRevision === sourceRevision) return { unchanged: true };

  const basis = first ? await readWindowBasis(inputs, request.runtimeId) : null;
  const { page, olderCursor } = await executionWindow(inputs, cursor, basis?.links ?? before?.links ?? []);
  if (basis && page !== initial) {
    for (const turn of page.turns.slice(initial.turns.length)) {
      basis.olderCostUsd -= turnUsageCostUsd(turn) ?? 0;
    }
  }
  const { messages, executions, head, queued, detailsComplete } = await projectTurnsToHistory({
    ...inputs, turns: page.turns, runtimeId: request.runtimeId, settledTurnCache,
    fork: inputs.fork ?? null, startsAtSessionBeginning: !page.hasMore,
    priorCostUsd: basis?.olderCostUsd,
    countSessionCost: first || !page.hasMore,
  });
  const response = sessionHistoryResponse(session, request.runtimeId, messages, executions, inputs.fork, head, queued, page.turns);
  if (basis) {
    let priorCost = Math.round((basis.olderCostUsd ?? 0) * 1e6);
    for (const message of messages) {
      const cost = message.turn_usage?.sessionCostMicroUsd;
      if (cost == null || !message.id.startsWith("cohub-user:")) continue;
      const id = message.id.slice("cohub-user:".length);
      if (cost !== priorCost) basis.resume.accountedCosts[id] = cost - priorCost;
      priorCost = cost;
    }
    response.history.resumeBasis = { ...basis.resume, activeTurnId: head?.id, activeTurnStatus: head?.status };
  }
  return {
    ...response,
    sourceRevision: detailsComplete && basis?.costComplete ? sourceRevision : undefined,
    ...(basis ? { turnSettingsHead: basis.settings, costComplete: basis.costComplete } : {}),
    olderCursor,
  };
}

// The initial metadata scan already sees both sides of each merge. Carry
// only links not yet displayed with the opaque cursor. They guide paging;
// the body records themselves must prove membership in projectExecutions.
async function executionWindow({ sessionClient, turns: initial }, cursor, links) {
  let page = initial;
  const seen = new Set([cursor]);
  const ids = new Set(page.turns.map(t => t.id));
  while (page.hasMore) {
    const next = page.nextCursor;
    if (!(Number.isSafeInteger(next) || (typeof next === "string" && next)) || seen.has(next)) {
      throw new Error("Cohub 分页游标未推进");
    }
    if (!links.some(([a, b]) => ids.has(a) !== ids.has(b))) {
      const older = links.filter(([a]) => !ids.has(a));
      const token = older.length ? { cursor: next, links: older } : next;
      return { page, olderCursor: JSON.stringify(token) };
    }
    seen.add(next);
    const extra = await sessionClient.turns.listPaginated({ cursor: next, limit: 4, direction: "older" });
    for (const turn of extra.turns) ids.add(turn.id);
    page = { ...extra, turns: [...page.turns, ...extra.turns] };
  }
  return { page, olderCursor: null };
}

async function readWindowBasis({ sessionClient, turns, spaceRuntimeId }, runtimeId) {
  const runtimes = Object.create(null);
  let latestRuntimeId;
  let olderCostUsd = null;
  let costComplete = true;
  const resume = turnResumeBasis([], spaceRuntimeId);
  const merges = [];
  const visible = new Set();
  const add = (turns, older) => {
    appendSettledTurns(resume, turns);
    for (const turn of [...turns].sort(compareTurns).reverse()) {
      if (turn.status === "queued" || turn.executionKind === "note") continue;
      visible.add(turn.id);
      const target = mergeTargetId(turn);
      if (target) merges.push([turn.id, target]);
      const settings = turnSettings(turn, runtimeId, spaceRuntimeId);
      if (latestRuntimeId === undefined) latestRuntimeId = settings.runtimeId;
      if (settings.runtimeId !== null) {
        const entry = runtimes[settings.runtimeId] ??= { latest: settings, latestModel: null };
        if (settings.modelSelection) entry.latestModel ??= settings;
      }
      const cost = turnUsageCostUsd(turn);
      if (cost == null) costComplete = false;
      else if (older) olderCostUsd = (olderCostUsd ?? 0) + cost;
    }
  };
  add(turns.turns, false);
  const cursors = new Set();
  while (turns.hasMore) {
    const cursor = turns.nextCursor;
    if (cursor == null || cursors.has(cursor)) throw new Error("Cohub 分页游标未推进");
    cursors.add(cursor);
    turns = await sessionClient.turns.listPaginated({ cursor, limit: 100, direction: "older" });
    add(turns.turns, true);
  }
  const links = merges.filter(([, target]) => visible.has(target));
  return { settings: { latestRuntimeId: latestRuntimeId ?? null, runtimes }, olderCostUsd, costComplete, resume, links };
}

function turnResumeBasis(turns, spaceRuntimeId, head = null) {
  const basis = { settledTurnIds: [], headSequence: null, spaceRuntimeId, accountedCosts: Object.create(null),
    activeTurnId: head?.id, activeTurnStatus: head?.status };
  appendSettledTurns(basis, turns);
  return basis;
}

function appendSettledTurns(basis, turns) {
  for (const turn of turns) {
    if (!turn.status || turn.status === "queued" || LIVE_TURN_STATUSES.has(turn.status)) continue;
    basis.settledTurnIds.push(turn.id);
    const cost = turnUsageCostUsd(turn);
    if (cost != null) basis.accountedCosts[turn.id] = Math.round(cost * 1e6);
    if (Number.isSafeInteger(turn.sequence)) {
      basis.headSequence = Math.max(basis.headSequence ?? 0, turn.sequence);
    }
  }
}

function sessionHistoryResponse(session, runtimeId, messages, executions, fork, head = null, queued = [], turns = []) {
  const canonicalId = formatCohubNativeId(session.spaceId, session.id);
  const summary = summarizeSession(session, runtimeId, fork, cohubContentVersion(turns, messages));

  return {
    contractVersion: 1,
    history: {
      nativeReadState: null,
      nativeId: canonicalId,
      title: summary.title,
      cwd: null,
      messages,
      pendingInteractions: [],
      executions,
      canResume: false,
      activeTurnStatus: head?.status ?? null,
      queuedMessages: projectQueuedMessages(queued, head?.status),
    },
    summary,
  };
}

export async function forkSession(request, clientOverride = null, settledTurnCache) {
  const { client } = clientOverride ? { client: clientOverride } : await createAuthedCohubClient(request);
  const { spaceId, sessionId } = parseCohubNativeId(request.nativeId);
  const sourceSpaceId = spaceId ?? (await client.user.getSession(sessionId)).session.spaceId;
  const { session, fork } = await client.space(sourceSpaceId).session(sessionId)
    .turn(request.turnId).fork({ title: request.title });
  try {
    const sessionClient = client.space(session.spaceId).session(session.id);
    const [turns, triggersByTurn] = await Promise.all([
      listSessionTurns(sessionClient), readSessionTriggers(client, session.id),
    ]);
    return {
      ...await projectSessionHistory({ client, sessionClient, session, turns, triggersByTurn, fork },
        request.runtimeId, settledTurnCache),
      spaceId: session.spaceId,
    };
  } catch (error) {
    throw Object.assign(new Error(
      `Cohub 分叉 ${formatCohubNativeId(session.spaceId, session.id)} 已创建，但历史读取失败：${error.message}`,
      { cause: error },
    ), { code: "fork_created" });
  }
}

async function readSessionSummary(request, client) {
  const parsed = parseCohubNativeId(request.nativeId);
  try {
    const { space, session } = await historyStep("读取会话摘要", () => client.user.getSession(parsed.sessionId));
    const spaceId = session.spaceId ?? space?.id;
    if (parsed.spaceId && parsed.spaceId !== spaceId) {
      return { contractVersion: 1, summary: null, archived: false };
    }
    const canonicalSession = { ...session, spaceId };
    return {
      contractVersion: 1,
      summary: summarizeSession(canonicalSession, request.runtimeId, await readSessionFork(client, canonicalSession)),
      archived: session.archivedAt != null,
    };
  } catch (error) {
    if (error?.status !== 404) throw error;
    return { contractVersion: 1, summary: null, archived: false };
  }
}

async function listModels(request, { client, sdk }, home) {
  const spaceId = request.spaceId || await home.get(client);
  if (request.harness && request.harness !== "cohub") {
    const { facts, runtime } = await readSpaceRuntime(client, spaceId);
    if (facts.kind === "unavailable") {
      return { contractVersion: 1, spaceRuntimeFailure: facts.reason };
    }
    if (request.runtimeId && (facts.kind !== "local" || facts.runtimeId !== request.runtimeId)) {
      throw new Error("此 Cohub 运行时当前没有挂接的 Space");
    }
    const models = (runtime?.capabilities?.models ?? [])
      .filter((model) => model?.id && model.harness === request.harness)
      .map((model) => ({
        providerId: model.provider ?? model.harness,
        id: encodeCohubModelKey(model.provider ?? model.harness, model.id, model.harness),
        name: (typeof model.name === "string" && model.name.trim()) || model.id,
        reasoningEfforts: reasoningEffortsFor(sdk, model),
        isDefault: model.isDefault === true,
      }));
    return { contractVersion: 1, models };
  }
  const catalog = await client.models.list({ spaceId });
  const options = [];
  for (const [provider, entries] of Object.entries(catalog ?? {})) {
    if (!Array.isArray(entries)) continue;
    for (const entry of entries) {
      const model = entry?.model ?? {};
      if (model.hidden === true) continue;
      const modelId = entry.id || model.id;
      if (!modelId) continue;
      const entryProvider = entry.provider || provider;
      const displayName = (typeof model.name === "string" && model.name.trim()) || modelId;
      options.push({
        providerId: entryProvider,
        id: encodeCohubModelKey(entryProvider, modelId, "cohub"),
        name: `${displayName}（${entryProvider}）`,
        reasoningEfforts: reasoningEffortsFor(sdk, model),
      });
    }
  }
  return { contractVersion: 1, models: options };
}

function reasoningEffortsFor(sdk, model) {
  return typeof sdk.supportedThinkingLevels === "function"
    ? sdk.supportedThinkingLevels(model)
    : (model.reasoning === true ? ["off", "low", "medium", "high"] : []);
}

async function readSpaceRuntime(client, spaceId) {
  try {
    const space = client.space?.(spaceId);
    if (typeof space?.getRuntime !== "function") {
      return { facts: { kind: "unavailable", reason: "unsupported" } };
    }
    const runtime = await space.getRuntime(undefined, {
      signal: AbortSignal.timeout(SPACE_AUXILIARY_TIMEOUT_MS),
    });
    return { facts: spaceRuntimeFacts(runtime), runtime };
  } catch (error) {
    // SDK errors can include request details. Carry a reason without copying the response.
    const reason = error?.status === 401 || error?.status === 403 ? "accessDenied" : "readFailed";
    return { facts: { kind: "unavailable", reason } };
  }
}

async function manageSession(request, client) {
  const parsed = parseCohubNativeId(request.nativeId);
  let spaceId = parsed.spaceId;
  if (!spaceId) {
    const info = await client.user.getSession(parsed.sessionId);
    spaceId = info.session.spaceId;
  }
  const sessionClient = client.space(spaceId).session(parsed.sessionId);
  if (request.operation === "rename") {
    const res = await sessionClient.rename(request.title ?? null);
    return { contractVersion: 1, session: res.session };
  }
  if (request.operation === "archive") {
    const res = await sessionClient.archive();
    return { contractVersion: 1, session: res.session };
  }
  if (request.operation === "unarchive") {
    const res = await sessionClient.unarchive();
    return { contractVersion: 1, session: res.session };
  }
  throw new Error(`Unsupported operation: ${request.operation}`);
}

class HomeSpace {
  #id = null;
  #expires = 0;
  #pending = null;

  remember(id) {
    this.#id = id;
    this.#expires = Date.now() + 30_000;
  }

  async get(client) {
    if (Date.now() < this.#expires) return this.#id;
    this.#pending ??= client.spaces.getOwnedBySlug("home").then((space) => {
      this.remember(space.id);
      return space.id;
    }).catch((error) => {
      if (error?.status !== 404) throw error;
      return null;
    }).finally(() => { this.#pending = null; });
    return this.#pending;
  }
}

async function dispatch(request, authed, cache, home) {
  const { client } = authed;
  switch (request.operation) {
    case "list": return listSpacesAndSessions(request, client, home);
    case "list_active": return listActiveSessions(request, client);
    case "read": return readSessionHistory(request, client, cache);
    case "read_page": return readSessionHistoryPage(request, client, cache);
    case "fork": return forkSession(request, client, cache);
    case "summary": return readSessionSummary(request, client);
    case "models": return listModels(request, authed, home);
    case "steer_turn":
    case "cancel_turn":
    case "abort": {
      const { spaceId, sessionId } = parseCohubNativeId(request.nativeId);
      const space = spaceId ?? (await client.user.getSession(sessionId)).session.spaceId;
      return controlTurn(client.space(space).session(sessionId), request.operation, request.turnId);
    }
    case "rename":
    case "archive":
    case "unarchive": return manageSession(request, client);
    case "ensure_home_space": {
      const space = await client.spaces.ensureHome();
      home.remember(space.id);
      return { contractVersion: 1, spaceId: space.id, name: spaceName(space) };
    }
    default: throw new Error(`Unsupported cohub_history operation: ${request.operation}`);
  }
}

function authGeneration(path) {
  try {
    const { ino, mtimeNs, ctimeNs, size } = statSync(path, { bigint: true });
    return `${ino}:${mtimeNs}:${ctimeNs}:${size}`;
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
    return "missing";
  }
}

export async function serve(input, output, createClient = createAuthedCohubClient, idleMs = 90_000) {
  let generation;
  let timer;
  const pending = new Set();
  const lines = createInterface({ input, crlfDelay: Infinity });
  const write = (frame) => output.write(JSON.stringify(frame) + "\n");
  const idle = () => {
    clearTimeout(timer);
    if (!pending.size) timer = setTimeout(() => lines.close(), idleMs);
  };
  const handle = async (line) => {
    let id = null;
    try {
      const frame = JSON.parse(line);
      id = frame.id;
      const { request } = frame;
      const config = resolveCohubConfig(request);
      const key = JSON.stringify([config, authGeneration(config.authFilePath)]);
      if (generation?.key !== key) {
        generation = {
          key, client: createClient(request), cache: new SettledTurnCache({ background: true }), home: new HomeSpace(),
        };
      }
      const current = generation;
      const authed = await historyStep("准备 Cohub 连接", () => current.client.catch((error) => {
        if (generation === current) generation = undefined;
        throw error;
      }));
      const data = await historyStep("执行 Cohub 请求", () => dispatch(request, authed, current.cache, current.home));
      write({ id, ok: true, data });
    } catch (error) {
      write({ id, ok: false, error: error?.message ?? String(error), code: error?.code ?? "cohub_history_failed" });
    }
  };

  write({ type: "ready", protocol: 1 });
  idle();
  for await (const line of lines) {
    if (!line.trim()) continue;
    clearTimeout(timer);
    const work = handle(line).finally(() => {
      pending.delete(work);
      idle();
    });
    pending.add(work);
  }
  await Promise.all(pending);
  clearTimeout(timer);
  input.pause();
}

async function main() {
  if (process.argv.includes("--serve")) {
    await serve(process.stdin, process.stdout);
    await new Promise((resolve) => process.stdout.write("", resolve));
    process.exit(0);
  }
  let raw = "";
  for await (const chunk of process.stdin) raw += chunk;
  const request = JSON.parse(raw);
  const authed = await historyStep("准备 Cohub 连接", () => createAuthedCohubClient(request));
  const output = await historyStep("执行 Cohub 请求", () =>
    dispatch(request, authed, new SettledTurnCache(), new HomeSpace()));
  process.stdout.write(JSON.stringify(output));
}

const isEntrypoint = process.argv[1]?.endsWith("cohub_history.mjs");
if (isEntrypoint) {
  main().catch((error) => {
    const code = error?.code ?? "cohub_history_failed";
    process.stderr.write(`${code}: ${error?.message ?? String(error)}\n`);
    process.exitCode = 1;
  });
}
