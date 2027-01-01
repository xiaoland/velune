import {
  SETTLED_TURN_STATUSES,
  chatImageUrl,
  compareTurns,
  contentBlockText,
  hydrateChatImage,
  nonEmptyText,
  projectContentBlocks,
  projectTurnEnd,
  projectTurnUserMessage,
  splitLiveTurns,
  summarizeTitle,
  toUnixMs,
  turnTotalUsage,
  turnUsageCostUsd,
  withTurnUsage,
} from "./cohub_turns.mjs";
import { projectExecutions, turnFragment } from "./cohub_executions.mjs";

const INTERMEDIATE_GET_TIMEOUT_MS = 10_000;
const INTERMEDIATE_TOOLS_TIMEOUT_MS = 12_000;
const TOTAL_ARCHIVE_BUDGET_MS = 28_000;
export const COMPLETE_READ_ARCHIVE_BUDGET_MS = 2_500;
const BACKGROUND_ARCHIVE_BUDGET_MS = 180_000;
const REFERENCES_TIMEOUT_MS = 6_000;
const FORK_LOOKUP_TIMEOUT_MS = 3_000;
export async function readSessionTriggers(client, sessionId, turnId = null) {
  if (!client?.references?.query || !sessionId) return new Map();
  let timer = null;
  try {
    const res = await Promise.race([
      client.references.query({
        source: turnId ? `turn:${turnId}` : `session:${sessionId}`,
        direction: "outgoing",
        kinds: ["turn_trigger"],
        limit: 100,
      }),
      new Promise((resolve) => {
        timer = setTimeout(() => resolve(null), REFERENCES_TIMEOUT_MS);
        timer.unref?.();
      }),
    ]);
    const triggersByTurn = new Map();
    for (const ref of res?.references ?? []) {
      if (ref?.kind !== "turn_trigger" || ref?.sourceType !== "turn" || !ref.sourceId) continue;
      const targetSpaceId = ref?.meta?.targetSpaceId;
      const targetSessionId = ref?.meta?.targetSessionId;
      if (!targetSpaceId || !targetSessionId || targetSessionId === sessionId) continue;
      let list = triggersByTurn.get(ref.sourceId);
      if (!list) {
        list = [];
        triggersByTurn.set(ref.sourceId, list);
      }
      if (!list.some((item) => item.targetSpaceId === targetSpaceId && item.targetSessionId === targetSessionId)) {
        list.push({
          targetSpaceId,
          targetSessionId,
          toolCallId: ref?.meta?.toolCallId ?? null,
        });
      }
    }
    return triggersByTurn;
  } catch {
    return new Map();
  } finally {
    clearTimeout(timer);
  }
}

export async function readForkMetadata(read) {
  const controller = new AbortController();
  let timer;
  try {
    return await Promise.race([
      read((input, init) => fetch(input, { ...init, signal: controller.signal })),
      new Promise((resolve) => {
        timer = setTimeout(() => {
          controller.abort();
          resolve(undefined);
        }, FORK_LOOKUP_TIMEOUT_MS);
      }),
    ]);
  } catch {
    return undefined;
  } finally {
    clearTimeout(timer);
  }
}

export async function readSessionFork(client, session) {
  if (!client?.space || !session?.spaceId || !session.id) return null;
  const page = await readForkMetadata((fetch) => client.space(session.spaceId).sessions.list({
    ids: [session.id], includeForks: true, archived: "include",
  }, fetch));
  return page && (Array.isArray(page.forks)
    ? page.forks.find((fork) => fork?.childSessionId === session.id) ?? null
    : null);
}

async function forkOriginMessage(client, fork) {
  let title = nonEmptyText(fork.parentTitle);
  if (!title && fork.parentSessionId) {
    const parent = await readForkMetadata((fetch) => client.user.getSession(fork.parentSessionId, fetch));
    if (parent?.session) title = summarizeTitle(parent.session).text ?? "";
  }
  const label = (title || "来源会话").replace(/\s+/g, " ").replace(/[\\\x60*_{}\[\]()<>#+.!~&]/g, "\\$&");
  const parent = fork.parentSessionId
    ? `[${label}](cohub://spaces/${encodeURIComponent(fork.spaceId)}/sessions/${encodeURIComponent(fork.parentSessionId)})`
    : "来源会话（不可访问）";
  return {
    completed: true,
    id: `cohub-fork-origin:${fork.childSessionId}`,
    role: "system",
    timestamp_unix_ms: toUnixMs(fork.createdAt),
    blocks: [{ kind: "notice", text: `分叉自 ${parent}` }],
  };
}

function forkBoundary(ordered, fork) {
  if (!fork) return -1;
  const exact = ordered.findIndex((turn) => turn.id === fork.anchorTurnId ||
    (turn.sourceTurnId === fork.anchorTurnId && turn.sourceSessionId === fork.anchorSourceSessionId));
  if (exact >= 0) return exact + 1;
  const bySequence = ordered.findIndex((turn) => turn.sequence === fork.anchorSequence &&
    (turn.sourceSessionId ?? turn.sessionId) !== fork.childSessionId);
  return bySequence >= 0 ? bySequence + 1 : -1;
}

async function readIntermediateMessages(sessionClient, turn, deadlineMs) {
  const archive = sessionClient?.turns?.intermediate;
  const key = turn.intermediateIndex?.messagesObjectKey;
  if (!key || !archive || turn.executionKind === "note") return { messages: [], complete: true };
  const remaining = deadlineMs - Date.now();
  if (remaining <= 0) return null;

  const signal = AbortSignal.timeout(Math.min(INTERMEDIATE_GET_TIMEOUT_MS, remaining));
  const intermediate = await archive.get(turn.id, key, { signal }).catch(() => null);
  if (!intermediate) return null;
  const messages = intermediate.messages ?? [];
  const toolMessages = messages.filter((msg) => msg.toolCallsObjectKey ||
    (Array.isArray(msg.content) && msg.content.some((block) => ["tool_use", "toolCall"].includes(block.type))));
  let tools = new Map();
  if (toolMessages.length) {
    const remaining = deadlineMs - Date.now();
    tools = remaining > 0 ? await archive.listToolCalls(turn.id, toolMessages, {
      signal: AbortSignal.timeout(Math.min(INTERMEDIATE_TOOLS_TIMEOUT_MS, remaining)),
    }).catch(() => null) : null;
  }
  return {
    complete: tools !== null,
    messages: messages.toSorted((a, b) => (a.sequence ?? 0) - (b.sequence ?? 0))
      .map((msg) => ({ msg, toolCalls: tools?.get(msg.id)?.toolCalls ?? [] })),
  };
}

export function needsTurnUsage(turn) {
  return Boolean(turn?.id && SETTLED_TURN_STATUSES.has(turn.status) &&
    turn.executionKind !== "note" && !turnTotalUsage(turn));
}

async function readTurnUsage(sessionClient, turn, deadline = Date.now() + INTERMEDIATE_GET_TIMEOUT_MS) {
  if (!needsTurnUsage(turn) || !sessionClient?.turns?.get) return turn;
  const remaining = deadline - Date.now();
  if (remaining <= 0) return turn;
  try {
    const { turn: detail } = await sessionClient.turns.get(turn.id, {
      signal: AbortSignal.timeout(Math.min(INTERMEDIATE_GET_TIMEOUT_MS, remaining)),
    });
    if (detail?.id === turn.id && SETTLED_TURN_STATUSES.has(detail.status)) {
      return withTurnUsage(turn, detail);
    }
  } catch {
  }
  return turn;
}

export class SettledTurnCache {
  #entries = new Map();
  #pending = new Map();
  #bytes = 0;
  #warming = new Set();

  constructor({ background = false } = {}) {
    this.background = background;
  }

  #known(key) {
    return this.#entries.has(key) || this.#pending.has(key);
  }

  async hydrate(sessionClient, session, turn, deadline, late = false) {
    const load = async () => {
      const blocks = turn.executionKind !== "note" && Array.isArray(turn.userContent) ? turn.userContent : [];
      const [userContent, archive] = await Promise.all([
        Promise.all(blocks.map(hydrateChatImage)),
        readIntermediateMessages(sessionClient, turn, deadline),
      ]);
      return {
        userContent,
        intermediateMessages: archive?.messages ?? [],
        complete: archive?.complete === true && userContent.every((block, index) =>
          block !== blocks[index] || !chatImageUrl(block)),
      };
    };
    if (!turn.id || !SETTLED_TURN_STATUSES.has(turn.status)) return load();

    const key = JSON.stringify(["archive", session?.spaceId, session?.id, turn.id,
      turn.intermediateIndex?.messagesObjectKey, turn.status, turn.updatedAt]);
    if (late && !this.#known(key)) return null;
    return this.#load(key, load, (value) => value.complete);
  }

  async withUsage(sessionClient, session, turn, deadline, late = false) {
    if (!needsTurnUsage(turn)) return turn;
    const key = JSON.stringify(["usage", session?.spaceId, session?.id, turn.id, turn.updatedAt]);
    if (late && !this.#known(key)) return null;
    const usage = await this.#load(key, async () => {
      const resolved = await readTurnUsage(sessionClient, turn, deadline);
      return needsTurnUsage(resolved) ? null : {
        totalUsage: turnTotalUsage(resolved),
        finalUsage: resolved.finalUsage,
        finalUsageIsTotal: resolved.finalUsageIsTotal,
      };
    }, (value) => value !== null);
    return withTurnUsage(turn, usage);
  }

  warm(sessionClient, session, turns, readUsageDetails) {
    const id = JSON.stringify([session?.spaceId, session?.id]);
    if (!this.background || turns.length === 0 || this.#warming.has(id)) return;
    this.#warming.add(id);
    const deadline = Date.now() + BACKGROUND_ARCHIVE_BUDGET_MS;
    hydrateTurns(sessionClient, session, turns, this, readUsageDetails, deadline)
      .catch(() => {})
      .finally(() => this.#warming.delete(id));
  }

  async #load(key, read, isComplete) {
    const hit = this.#entries.get(key);
    if (hit) {
      this.#entries.delete(key);
      this.#entries.set(key, hit);
      return hit.value;
    }
    if (this.#pending.has(key)) return this.#pending.get(key);

    const pending = read().then((value) => {
      if (isComplete(value)) {
        const bytes = Buffer.byteLength(JSON.stringify(value));
        const byteLimit = 64 * 1024 * 1024;
        if (bytes <= byteLimit) {
          while (this.#entries.size >= 256 || this.#bytes + bytes > byteLimit) {
            const oldest = this.#entries.keys().next().value;
            this.#bytes -= this.#entries.get(oldest).bytes;
            this.#entries.delete(oldest);
          }
          this.#entries.set(key, { value, bytes });
          this.#bytes += bytes;
        }
      }
      return value;
    }).finally(() => this.#pending.delete(key));
    this.#pending.set(key, pending);
    return pending;
  }
}

async function hydrateTurns(sessionClient, session, turns, cache, readUsageDetails, deadline) {
  const batchSize = 6;
  const hydrated = new Array(turns.length);
  const deferred = new Set();
  for (let end = turns.length; end > 0; end -= batchSize) {
    const start = Math.max(0, end - batchSize);
    await Promise.all(turns.slice(start, end).map(async (turn, offset) => {
      const late = Date.now() >= deadline;
      const [archive, usageTurn] = await Promise.all([
        cache.hydrate(sessionClient, session, turn, deadline, late),
        readUsageDetails ? cache.withUsage(sessionClient, session, turn, deadline, late) : turn,
      ]);
      const cut = archive?.complete === false && Date.now() >= deadline;
      if (archive === null || usageTurn === null || cut) deferred.add(start + offset);
      hydrated[start + offset] = {
        turn: usageTurn ?? turn,
        ...(archive ?? { userContent: turn.userContent, intermediateMessages: [], complete: false }),
      };
    }));
  }
  return { hydrated, deferred: turns.filter((_, index) => deferred.has(index)) };
}

export async function projectTurnsToHistory(options) {
  const page = await projectTurnFragments(options);
  const { messages, executions } = projectExecutions(page.messages, page.executions);
  const id = page.head && `cohub-turn:${page.head.id}`;
  if (id && executions.records.some(record => record.id === id)) {
    executions.current = { id, execution_id: id, ended: false };
  }
  return { ...page, messages, executions };
}

export async function projectTurnFragments({
  client, sessionClient, session, turns, runtimeId, spaceRuntimeId = null, fork: knownFork, triggersByTurn = null, turnErrors = null,
  startsAtSessionBeginning = true, readUsageDetails = true,
  priorCostUsd = null, countSessionCost = startsAtSessionBeginning,
  settledTurnCache = new SettledTurnCache(), archiveBudgetMs = TOTAL_ARCHIVE_BUDGET_MS,
}) {
  const { head, queued } = splitLiveTurns(turns, session);
  const ordered = turns.filter((turn) => turn.status !== "queued" || turn.id === head?.id).sort(compareTurns);
  const [resolvedTriggers, fork] = await Promise.all([
    triggersByTurn ?? readSessionTriggers(client, session?.id),
    knownFork === undefined ? readSessionFork(client, session) : knownFork,
  ]);
  const boundary = forkBoundary(ordered, fork);
  const origin = boundary >= 0 ? await forkOriginMessage(client, fork) : null;
  const messages = [];
  const executionRecords = [];
  let sessionCostUsd = priorCostUsd;
  let turnIndex = 0;

  const { hydrated, deferred } = await hydrateTurns(
    sessionClient, session, ordered, settledTurnCache, readUsageDetails, Date.now() + archiveBudgetMs,
  );
  settledTurnCache.warm(sessionClient, session, deferred, readUsageDetails);
  for (const { turn, userContent, intermediateMessages } of hydrated) {
    const currentIndex = turnIndex++;
    if (origin && currentIndex === boundary) messages.push(origin);
    if (turn.executionKind === "note") {
      const noteText = contentBlockText(turn.userContent, turn.userText);
      if (noteText) {
        messages.push({
          completed: true,
          id: `${turn.id}:note`,
          role: "system",
          timestamp_unix_ms: toUnixMs(turn.createdAt),
          blocks: [{ kind: "notice", text: noteText }],
        });
      }
      continue;
    }

    const turnCostUsd = turnUsageCostUsd(turn);
    if (countSessionCost && turnCostUsd != null) {
      sessionCostUsd = (sessionCostUsd ?? 0) + turnCostUsd;
    }
    const userMessage = projectTurnUserMessage(turn, {
      session, runtimeId, spaceRuntimeId, firstTurn: startsAtSessionBeginning && currentIndex === 0, userContent, sessionCostUsd,
    });
    const userMsgId = userMessage.id;
    messages.push(userMessage);

    const memberIds = [];
    const running = turn.status === "queued" || turn.status === "running" || turn.status === "abort_requested";
    const turnTriggers = resolvedTriggers.get(turn.id) ?? [];


    const archivedFinal = intermediateMessages.some(({ msg }) =>
      msg.role === "assistant" && msg.meta?.messageKind === "generation_result" &&
      ["completed", "failed"].includes(msg.meta.generationStatus),
    );
    const finalBlocks = archivedFinal ? [] : projectContentBlocks(turn.assistantContent, {
      fallbackText: turn.assistantText,
      running,
    });
    if (turnTriggers.length > 0 && runtimeId) {
      const visibleText = finalBlocks.filter((b) => b.kind === "text").map((b) => b.text).join("\n");
      const missingLinks = turnTriggers
        .map((trigger) => `cohub://spaces/${trigger.targetSpaceId}/sessions/${trigger.targetSessionId}`)
        .filter((uri) => !visibleText.includes(uri))
        .map((uri) => `[打开已创建的会话](${uri})`);
      if (missingLinks.length > 0) {
        const suffix = missingLinks.join("\n\n");
        const lastText = [...finalBlocks].reverse().find((b) => b.kind === "text");
        if (lastText) {
          lastText.text = `${lastText.text}\n\n${suffix}`;
        } else {
          finalBlocks.push({ kind: "text", text: suffix });
        }
      }
    }

    for (let i = 0; i < intermediateMessages.length; i++) {
      const { msg, toolCalls } = intermediateMessages[i];
      const toolCallsById = new Map(toolCalls.map((call) => [call.id, call]));
      const messageRunning = running && i === intermediateMessages.length - 1 && finalBlocks.length === 0;
      const blocks = projectContentBlocks(msg.content, {
        fallbackText: msg.text,
        toolCallsById,
        running: messageRunning,
        turnTriggers,
        runtimeId,
      });
      if (blocks.length === 0) continue;
      const msgId = `cohub-msg:${turn.id}:${msg.id || i}`;
      memberIds.push(msgId);
      messages.push({
        completed: !messageRunning,
        id: msgId,
        role: msg.role,
        timestamp_unix_ms: toUnixMs(msg.createdAt) ?? toUnixMs(turn.completedAt),
        blocks,
      });
    }

    if (finalBlocks.length > 0) {
      const msgId = `cohub-assistant:${turn.id}`;
      memberIds.push(msgId);
      messages.push({
        completed: !running,
        id: msgId,
        role: turn.intent === "compact" ? "system" : "assistant",
        timestamp_unix_ms: toUnixMs(turn.completedAt) ?? toUnixMs(turn.updatedAt),
        blocks: finalBlocks,
      });
    }

    const { outcome, block } = projectTurnEnd(turn, intermediateMessages, turnErrors?.get(turn.id));
    if (block) {
      const msgId = `cohub-${outcome === "failed" ? "error" : "cancelled"}:${turn.id}`;
      memberIds.push(msgId);
      messages.push({
        completed: true,
        id: msgId,
        role: "system",
        timestamp_unix_ms: toUnixMs(turn.completedAt) ?? toUnixMs(turn.updatedAt),
        blocks: [block],
      });
    }

    executionRecords.push(turnFragment(turn, [userMsgId, ...memberIds], outcome));
  }
  if (origin && boundary === ordered.length) messages.push(origin);

  return {
    messages,
    head,
    queued,
    executions: {
      records: executionRecords,
      current: null,
    },
    archivesPending: deferred.length > 0,
    detailsComplete: hydrated.every(({ turn, complete }) => complete && !needsTurnUsage(turn)),
  };
}
