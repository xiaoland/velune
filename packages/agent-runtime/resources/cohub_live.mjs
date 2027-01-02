import {
  cohubForkParentId,
  cohubContentVersion,
  compareTurns,
  formatCohubNativeId,
  listSessionTurns,
  LIVE_TURN_STATUSES as liveTurnStatuses,
  needsTurnUsage,
  projectCohubError,
  projectQueuedMessages,
  projectTurnUserMessage,
  projectTurnUsage,
  readHistoryInputs,
  readSessionTriggers,
  resolveCohubInitiator,
  sessionActivityUnixMs,
  SettledTurnCache,
  splitLiveTurns,
  toUnixMs,
  turnTotalUsage,
  turnUsageCostUsd,
  withTurnUsage,
} from "./cohub_history.mjs";
import { projectTurnFragments } from "./cohub_archive.mjs";
import { executionKind, mergedInputs, projectExecutions, turnFragment } from "./cohub_executions.mjs";

function withTurnEndDetails(turn, fallback) {
  if (!fallback) return turn;
  const summary = turn.summary || fallback.summary;
  return {
    ...turn,
    stopReason: turn.stopReason ?? fallback.stopReason,
    errorMessage: turn.errorMessage?.trim() || fallback.errorMessage,
    summary: summary && {
      ...fallback.summary,
      ...turn.summary,
      text: turn.summary?.text?.trim() || fallback.summary?.text,
      reason: turn.summary?.reason?.trim() || fallback.summary?.reason,
      billing: turn.summary?.billing ?? fallback.summary?.billing,
    },
  };
}

export class LiveProjection {
  constructor(config, createClient, emit) {
    this.config = config;
    this.createClient = createClient;
    this.emit = emit;
    this.compactStream = false;
    this.baseMembershipChanged = false;
    this.streamTimer = null;
    this.emittedGenerationTurn = null;
    this.seedHeadPending = false;
    this.headSequence = null;
    this.settledTurnCache = new SettledTurnCache();
    this.client = null;
    this.spaceId = null;
    this.sessionId = null;
    this.title = null;
    this.session = null;
    this.sessionFork = undefined;
    this.unsubscribe = null;
    this.pollingTurn = false;
    this.historyRefresh = null;
    this.baseMessages = [];
    this.contentVersion = null;
    this.baseExecutions = { records: [], current: null };
    this.streamingTurnId = null;
    this.streamingTurnStatus = null;
    this.streamingTurn = null;
    this.streamingUserMessage = null;
    this.streamingBlocks = [];
    this.turnRunning = false;
    this.queuedTurns = new Map();
    this.settledTurnIds = new Set();
    this.resumeBasis = null;
    this.costBeforeRecent = null;
    this.accountedCosts = new Map();
    this.observedCosts = new Map();
    this.retainedUsage = new Map();
    this.ownedTurnIds = new Set();
    this.settledOwnedTurnId = null;
    this.terminalUpdates = new Map();
    this.usageReads = new Map();
    this.turnErrors = new Map();
    this.generationVersion = 0;
    this.pendingInteractions = [];
    this.messageIdentityConfirmations = new Map();
    this.shuttingDown = false;
  }

  async reloadHistory(acknowledgedTurn = null, terminalTurnId = null) {
    if (!this.client || !this.spaceId || !this.sessionId) return;
    const generationVersion = this.generationVersion;
    const inputs = await readHistoryInputs(this.client, this, listSessionTurns, this.sessionFork);
    const { sessionClient, session, turns, fork } = inputs;
    this.session = session;
    this.spaceRuntimeId = inputs.spaceRuntimeId ?? null;
    this.title = session.title ?? this.title;
    this.sessionFork = fork;
    if (terminalTurnId && !turns.some((turn) => turn.id === terminalTurnId && !liveTurnStatuses.has(turn.status))) {
      const terminalUpdate = acknowledgedTurn?.status && !liveTurnStatuses.has(acknowledgedTurn.status)
        ? acknowledgedTurn : null;
      try {
        const { turn } = await sessionClient.turns.get(terminalTurnId);
        if (turn.id !== terminalTurnId) throw new Error("Cohub 返回不同的轮次");
        acknowledgedTurn = terminalUpdate && liveTurnStatuses.has(turn.status)
          ? { ...turn, ...terminalUpdate } : turn;
      } catch (error) {
        if (!terminalUpdate) throw error;
      }
    }
    if (acknowledgedTurn?.status && !liveTurnStatuses.has(acknowledgedTurn.status)) {
      const index = turns.findIndex((turn) => turn.id === acknowledgedTurn.id);
      if (index < 0) turns.push(acknowledgedTurn);
      else if (liveTurnStatuses.has(turns[index].status)) turns[index] = { ...turns[index], ...acknowledgedTurn };
    }

    const nativeTurns = turns.map((turn) => {
      const update = this.terminalUpdates.get(turn.id);
      const resolved = withTurnUsage(withTurnEndDetails(turn, update), update);
      this.noteMessageIdentity(resolved);
      return resolved;
    });
    const { messages, executions } = await projectTurnFragments({
      ...inputs,
      turns: nativeTurns,
      fork: fork ?? null,
      runtimeId: this.config.runtimeId,
      turnErrors: this.turnErrors,
      readUsageDetails: false,
      settledTurnCache: this.settledTurnCache,
    });
    this.baseMessages = messages;
    this.contentVersion = cohubContentVersion(nativeTurns, messages);
    const persisted = new Map(turns.map((turn) => [turn.id, turn]));
    const settled = [...this.ownedTurnIds].findLast(id =>
      persisted.has(id) && !liveTurnStatuses.has(persisted.get(id).status))
      ?? (persisted.has(this.settledOwnedTurnId) ? this.settledOwnedTurnId : null);
    if (settled) this.endCurrentExecution(executions, settled);
    else if (this.baseExecutions.current) this.endCurrentExecution(executions, null, this.baseExecutions.current.execution_id);
    this.baseExecutions = executions;
    const latest = terminalTurnId ?? acknowledgedTurn?.id;
    if (latest) {
      const turn = nativeTurns.find(({ id }) => id === latest);
      if (turn) this.refreshTurnUsage(sessionClient, turn);
    } else {
      for (const turn of nativeTurns.toSorted((a, b) => b.sequence - a.sequence).slice(0, 4)) {
        this.refreshTurnUsage(sessionClient, turn);
      }
    }

    this.seedHeadPending = false;
    this.headSequence = turns.reduce((latest, turn) => Math.max(latest, turn.sequence ?? 0), 0);
    this.trackPersistedTurns(session, turns, generationVersion);
  }

  trackPersistedTurns(session, turns, generationVersion) {
    for (const turn of turns) this.markSettled(turn);
    if (this.generationVersion !== generationVersion) return;
    const { head, queued } = splitLiveTurns(
      turns.filter((turn) => liveTurnStatuses.has(turn.status) && !this.isSettled(turn.id)),
      this.isSettled(session.activeTurn?.id) ? null : session,
    );
    this.queuedTurns = new Map(queued.map((turn) => [turn.id, turn]));
    if (head) this.activateTurn(head);
    else if (!this.streamingTurnId || this.settledTurnIds.has(this.streamingTurnId)) this.activateNextQueued();
  }

  refreshTurnUsage(sessionClient, turn) {
    if (!needsTurnUsage(turn) || this.usageReads.has(turn.id)) return;
    const { spaceId, sessionId } = this;
    const session = { spaceId, id: sessionId };
    const pending = new Promise((resolve) => setImmediate(resolve))
      .then(() => this.shuttingDown ? turn : this.settledTurnCache.withUsage(sessionClient, session, turn))
      .then(async (resolved) => {
        if (needsTurnUsage(resolved)) return;
        while (this.historyRefresh) await this.historyRefresh;
        if (this.shuttingDown || this.spaceId !== spaceId || this.sessionId !== sessionId) return;
        const update = this.terminalUpdates.get(turn.id) ?? {};
        const merged = withTurnUsage(update, resolved);
        this.terminalUpdates.set(turn.id, merged);
        if (this.applyResolvedTurnUsage(turn.id, merged)) this.emitSnapshot();
      })
      .finally(() => this.usageReads.delete(turn.id));
    this.usageReads.set(turn.id, pending);
  }

  applyResolvedTurnUsage(id, turn) {
    const index = this.baseMessages.findIndex((message) => message.id === `cohub-user:${id}`);
    if (index < 0) {
      if (!this.resumeBasis || !this.settledTurnIds.has(id)) return false;
      const usage = projectTurnUsage(turn);
      const changed = usage && JSON.stringify(usage) !== JSON.stringify(this.retainedUsage.get(id));
      if (changed) this.retainedUsage.set(id, usage);
      let delta = 0;
      const cost = turnUsageCostUsd(turn);
      if (cost != null) {
        const micro = Math.round(cost * 1e6);
        const prior = this.accountedCosts.get(id) ?? 0;
        delta = micro - prior;
        this.accountedCosts.set(id, micro);
        this.observedCosts.set(id, micro);
        this.costBeforeRecent = (this.costBeforeRecent ?? 0) + delta;
        this.adjustFollowingCosts(0, delta);
      }
      return Boolean(changed || delta);
    }
    const message = this.baseMessages[index];
    const priorCost = this.priorSessionCost(index);
    const previousCost = message.turn_usage?.sessionCostMicroUsd ?? priorCost;
    const turnCost = turnUsageCostUsd(turn);
    if (turnCost != null) this.observedCosts.set(id, Math.round(turnCost * 1e6));
    const cost = turnCost == null ? previousCost : (priorCost ?? 0) + Math.round(turnCost * 1e6);
    const usage = projectTurnUsage(turn, cost == null ? null : cost / 1e6);
    if (JSON.stringify(usage) === JSON.stringify(message.turn_usage)) return false;
    this.baseMessages[index] = { ...message, turn_usage: usage };
    this.adjustFollowingCosts(index + 1, (cost ?? 0) - (previousCost ?? 0));
    return true;
  }

  endCurrentExecution(executions, turnId, executionId = `cohub-turn:${turnId}`) {
    if (executions.records.some((record) => record.id === executionId)) {
      executions.current = { id: executionId, execution_id: executionId, ended: true };
    }
  }

  markSettled(turn) {
    if (turn.status && !liveTurnStatuses.has(turn.status)) {
      this.settledTurnIds.add(turn.id);
      this.queuedTurns.delete(turn.id);
      if (this.ownedTurnIds.delete(turn.id)) this.settledOwnedTurnId = turn.id;
    }
  }

  async refreshSeedHead() {
    const generationVersion = this.generationVersion;
    const sessionClient = this.client.space(this.spaceId).session(this.sessionId);
    const [{ session }, page] = await Promise.all([
      sessionClient.get(),
      sessionClient.turns.listPaginated({ limit: 4, direction: "older" }),
    ]);
    if (session.spaceId && session.spaceId !== this.spaceId) throw new Error("Cohub 会话不在指定的 Space");
    this.session = { ...session, spaceId: this.spaceId };
    this.title = session.title ?? this.title;
    const known = new Set(this.settledTurnIds);
    const pending = this.streamingTurnId ?? this.resumeBasis?.activeTurnId;
    const ordered = await this.readRecentTurns(sessionClient, page, session.activeTurn?.id, known, pending);
    const overlap = ordered.findLastIndex((turn) =>
      known.has(turn.id) && turn.id !== this.resumeBasis?.activeTurnId);
    const changes = ordered.filter((turn, index) => turn.status !== "queued"
      && !liveTurnStatuses.has(turn.status)
      && !this.settledTurnIds.has(turn.id)
      && (turn.id === this.streamingTurnId || turn.id === this.resumeBasis?.activeTurnId ||
        (this.headSequence == null ? index > overlap : turn.sequence > this.headSequence)));
    // A seed can list a merged input as settled while its target is
    // running. Replacing that target must retain the input as well.
    const refresh = new Set(changes.map(turn => turn.id));
    const related = mergedInputs(ordered, [pending, session.activeTurn?.id, ...refresh]);
    const present = new Set(this.baseExecutions.records.map(r => r.id));
    for (const turn of ordered) {
      const retained = turn.status === "merged" && known.has(turn.id)
        && related.has(turn.id) && !present.has(`cohub-turn:${turn.id}`);
      if (!retained && !refresh.has(turn.id)) continue;
      await this.projectPersistedTurn(sessionClient, turn);
      // Move the retained charge out of the prefix after restoring its row.
      const cost = retained && this.accountedCosts.get(turn.id);
      if (cost && this.costBeforeRecent != null) {
        this.costBeforeRecent -= cost;
        this.adjustFollowingCosts(0, -cost);
      }
    }
    for (const turn of ordered) {
      if (!this.settledTurnIds.has(turn.id)) continue;
      const update = this.terminalUpdates.get(turn.id);
      const resolved = withTurnUsage(turn, update);
      if (turnTotalUsage(resolved)) {
        if (this.applyResolvedTurnUsage(turn.id, resolved)) {
          this.terminalUpdates.set(turn.id, withTurnUsage(update ?? {}, resolved));
        }
      } else {
        this.refreshTurnUsage(sessionClient, resolved);
      }
    }
    for (const turn of ordered) {
      if (turn.status !== "queued" && !liveTurnStatuses.has(turn.status) && Number.isInteger(turn.sequence)) {
        this.headSequence = Math.max(this.headSequence ?? 0, turn.sequence);
      }
    }
    this.seedHeadPending = false;
    this.trackPersistedTurns(session, ordered, generationVersion);
  }

  async readRecentTurns(sessionClient, page, activeId, known = new Set(), pending = null) {
    const turns = [...page.turns];
    const seen = new Set();
    while (page.hasMore && ((activeId && !turns.some(({ id }) => id === activeId))
      || (pending && !known.has(pending) && !turns.some(({ id }) => id === pending))
      || (known.size > 0 && !turns.some(({ id, status }) => known.has(id) && status !== "queued"))
      || (page.turns.length > 0 && page.turns.every(({ status }) => status === "queued")))) {
      const cursor = page.nextCursor;
      if (cursor == null || seen.has(cursor)) throw new Error("Cohub 分页游标未推进");
      seen.add(cursor);
      page = await sessionClient.turns.listPaginated({ limit: 100, direction: "older", cursor });
      turns.push(...page.turns);
    }
    return turns.sort(compareTurns);
  }

  async reloadTurn(acknowledged, turnId, fullRecord) {
    const sessionClient = this.client.space(this.spaceId).session(this.sessionId);
    const terminal = acknowledged?.status && !liveTurnStatuses.has(acknowledged.status);
    // A settled turn moves the session activity; the directory lists it and reads compare against it.
    const detail = sessionClient.get().catch(() => null);
    let turn = terminal && fullRecord && Number.isInteger(acknowledged.sequence) ? acknowledged : null;
    if (!turn) {
      try {
        ({ turn } = await sessionClient.turns.get(turnId));
        if (turn.id !== turnId) throw new Error("Cohub 返回不同的轮次");
      } catch (error) {
        if (!terminal) throw error;
        if (acknowledged.sequence == null) {
          if (!this.resumeBasis) return this.reloadHistory(acknowledged, turnId);
          await this.refreshSeedHead();
          if (this.settledTurnIds.has(turnId)) return;
          throw error;
        }
        turn = acknowledged;
      }
    }
    if (terminal && liveTurnStatuses.has(turn.status)) turn = { ...turn, ...acknowledged };
    if (liveTurnStatuses.has(turn.status)) return;

    const updated = await detail;
    if (updated?.session) {
      if (updated.session.spaceId && updated.session.spaceId !== this.spaceId) {
        throw new Error("Cohub 会话不在指定的 Space");
      }
      this.session = { ...updated.session, spaceId: this.spaceId };
      this.title = this.session.title ?? this.title;
    }
    const known = this.baseExecutions.records.some(({ id }) => id === `cohub-turn:${turnId}`) ||
      this.baseMessages.some(({ id }) => id === `${turnId}:note`);
    if (this.resumeBasis && this.settledTurnIds.has(turnId) && !known) {
      if (turnTotalUsage(turn)) this.applyResolvedTurnUsage(turnId, turn);
      else this.refreshTurnUsage(sessionClient, turn);
      return;
    }
    if (!known && (this.seedHeadPending ||
        (this.headSequence !== null && Number.isInteger(turn.sequence) && turn.sequence !== this.headSequence + 1
          && !(turnId === this.streamingTurnId && turn.sequence <= this.headSequence)))) {
      if (!this.resumeBasis) return this.reloadHistory(turn, turnId);
      await this.refreshSeedHead();
      if (this.settledTurnIds.has(turnId)) return;
    }

    await this.projectPersistedTurn(sessionClient, turn);
    if (Number.isInteger(turn.sequence)) this.headSequence = Math.max(this.headSequence ?? 0, turn.sequence);
    this.markSettled(turn);
    if (this.settledOwnedTurnId === turnId) this.endCurrentExecution(this.baseExecutions, turnId);
    if (this.streamingTurnId === turnId) {
      this.activateNextQueued();
    }
  }

  async projectPersistedTurn(sessionClient, rawTurn) {
    const update = this.terminalUpdates.get(rawTurn.id);
    const turn = withTurnUsage(withTurnEndDetails(rawTurn, update), update);
    this.noteMessageIdentity(turn);
    const recordId = `cohub-turn:${turn.id}`;
    const records = this.baseExecutions.records;
    const existing = records.findIndex(({ id }) => id === recordId);
    const messageIds = new Set(existing < 0 ? [`${turn.id}:note`] : records[existing].message_ids);
    // A merge can arrive before the terminal record of the earlier running turn.
    const later = existing < 0 ? records.findIndex(r => r.sequence > turn.sequence) : -1;
    const before = later < 0 ? null : records[later].message_ids[0];
    const index = this.baseMessages.findIndex(({ id }) => id === before || messageIds.has(id));
    const start = index < 0 ? this.baseMessages.length : index;
    const priorCost = this.priorSessionCost(start);
    const { messages, executions } = await projectTurnFragments({
      client: this.client, sessionClient, session: this.session ?? { id: this.sessionId, spaceId: this.spaceId },
      turns: [turn], runtimeId: this.config.runtimeId, spaceRuntimeId: this.spaceRuntimeId ?? null, fork: null,
      triggersByTurn: await readSessionTriggers(this.client, this.sessionId, turn.id),
      startsAtSessionBeginning: start === 0 && !this.resumeBasis?.settledTurnIds?.length, countSessionCost: true, priorCostUsd: priorCost == null ? null : priorCost / 1e6,
      turnErrors: this.turnErrors, settledTurnCache: this.settledTurnCache, readUsageDetails: false,
    });
    const version = cohubContentVersion([turn], messages);
    if (version && (!this.contentVersion || version.sequence > this.contentVersion.sequence)) {
      this.contentVersion = version;
    }
    const turnCost = turnUsageCostUsd(turn);
    if (turnCost != null) this.observedCosts.set(turn.id, Math.round(turnCost * 1e6));
    const previousCost = this.baseMessages[start]?.turn_usage?.sessionCostMicroUsd ?? priorCost ?? 0;
    const cost = messages[0]?.turn_usage?.sessionCostMicroUsd ?? priorCost ?? 0;
    this.baseMessages = [
      ...this.baseMessages.slice(0, start),
      ...messages,
      ...this.baseMessages.slice(start).filter(({ id }) => !messageIds.has(id)),
    ];
    if (existing >= 0 || later >= 0) {
      this.adjustFollowingCosts(start + messages.length, cost - (existing >= 0 ? previousCost : priorCost ?? 0));
    }
    const slot = existing >= 0 ? existing : later >= 0 ? later : records.length;
    records.splice(slot, existing < 0 ? 0 : 1, ...executions.records);
    this.refreshTurnUsage(sessionClient, turn);
  }

  priorSessionCost(index) {
    for (let i = index - 1; i >= 0; i--) {
      const cost = this.baseMessages[i].turn_usage?.sessionCostMicroUsd;
      if (cost != null) return cost;
    }
    return this.costBeforeRecent;
  }

  adjustFollowingCosts(start, delta) {
    if (!delta) return;
    for (let i = start; i < this.baseMessages.length; i++) {
      const message = this.baseMessages[i];
      const usage = message.turn_usage;
      if (usage) this.baseMessages[i] = { ...message, turn_usage: {
        ...usage, sessionCostMicroUsd: (usage.sessionCostMicroUsd ?? 0) + delta,
      } };
    }
  }

  setCurrentTurn(turn) {
    const id = turn?.id ?? null;
    if (id !== this.streamingTurnId) {
      this.flushStreamUpdate();
      this.emittedGenerationTurn = null;
      this.streamingUserMessage = null;
      this.streamingBlocks = [];
    }
    this.streamingTurnId = id;
    this.streamingTurnStatus = turn?.status ?? null;
    this.streamingTurn = turn;
    this.turnRunning = Boolean(id && liveTurnStatuses.has(turn.status));
  }

  isSettled(id) {
    return this.settledTurnIds.has(id) || this.terminalUpdates.get(id)?.status != null;
  }

  noteMessageIdentity(turn) {
    const previousId = turn?.meta?.clientMessageId;
    if (typeof previousId !== "string" || !previousId || typeof turn?.id !== "string" || !turn.id) return;
    this.messageIdentityConfirmations.set(previousId, `cohub-user:${turn.id}`);
  }

  messageIdentityConfirmationList() {
    return [...this.messageIdentityConfirmations].map(([previousId, currentId]) => ({ previousId, currentId }));
  }

  activateTurn(turn) {
    this.noteMessageIdentity(turn);
    const previous = this.streamingTurn;
    const details = previous?.id === turn.id ? previous : this.queuedTurns.get(turn.id);
    this.queuedTurns.delete(turn.id);
    const current = { ...details, ...turn };
    this.setCurrentTurn(current);
    this.projectStreamingUser(current);
  }

  activateNextQueued() {
    const next = [...this.queuedTurns.values()].sort(compareTurns)[0];
    if (next) this.activateTurn(next);
    else this.setCurrentTurn(null);
  }

  receiveLiveTurn(turn) {
    if (this.isSettled(turn.id)) return;
    this.generationVersion++;
    if (turn.status === "queued" && this.turnRunning && this.streamingTurnId !== turn.id) {
      const previous = this.queuedTurns.get(turn.id);
      this.queuedTurns.set(turn.id, {
        ...previous, ...turn,
        meta: { ...previous?.meta, ...turn.meta },
      });
      if (this.streamingTurnStatus === "queued" && compareTurns(turn, this.streamingTurn) < 0) {
        this.queuedTurns.set(this.streamingTurnId, this.streamingTurn);
        this.activateTurn(turn);
      } else if (!previous && turn.userText == null && !turn.userContent?.length) {
        this.reconcile();
      }
    } else if (turn.status !== "queued" || !this.turnRunning || this.streamingTurnStatus === "queued") {
      this.activateTurn(turn);
    }
    this.emitStreamUpdate();
  }

  projectStreamingUser(turn) {
    if (this.streamingTurnId !== turn.id || (turn.intent !== "compact" && !turn.userContent?.length && !turn.userText) ||
        this.baseExecutions.records.some(({ id }) => id === `cohub-turn:${turn.id}`)) return;
    // A stream delta can append text, but cannot regroup a previously
    // published input when its missing target first becomes visible.
    if (!this.streamingUserMessage && this.baseExecutions.records.some(r => r.mergedInto === `cohub-turn:${turn.id}`)) {
      this.baseMembershipChanged = true;
    }
    this.streamingUserMessage = projectTurnUserMessage(turn, {
      session: this.session ?? { id: this.sessionId },
      runtimeId: this.config.runtimeId,
      spaceRuntimeId: this.spaceRuntimeId ?? null,
      firstTurn: this.baseExecutions.records.length === 0,
    });
  }

  async pollTurn() {
    if (!this.streamingTurnId || !this.turnRunning || this.pollingTurn || this.historyRefresh) return;
    const turnId = this.streamingTurnId;
    const generationVersion = this.generationVersion;
    this.pollingTurn = true;
    try {
      const sessionClient = this.client.space(this.spaceId).session(this.sessionId);
      const { turn } = await sessionClient.turns.get(turnId);
      if (this.shuttingDown || this.streamingTurnId !== turnId) return;
      if (!liveTurnStatuses.has(turn.status)) this.reconcile(turn, turn.id, null, true);
      else {
        if (this.generationVersion === generationVersion && this.streamingTurnStatus !== turn.status) {
          this.activateTurn(turn);
          this.emitStreamUpdate();
        }
        if (!this.streamingUserMessage) {
          this.projectStreamingUser(turn);
          if (this.streamingUserMessage) this.emitStreamUpdate();
        }
      }
    } catch {
    } finally {
      this.pollingTurn = false;
    }
  }

  reconcile(turn = null, terminalTurnId = null, error = null, fullRecord = false) {
    if (this.shuttingDown) return;
    if (this.historyRefresh) {
      this.historyRefresh.then(() => this.reconcile(turn, terminalTurnId, error, fullRecord));
      return;
    }
    this.flushStreamUpdate();
    const refresh = terminalTurnId ? this.reloadTurn(turn, terminalTurnId, fullRecord)
      : this.seedHeadPending || this.headSequence !== null ? this.refreshSeedHead()
      : this.reloadHistory();
    this.historyRefresh = refresh
      .then(() => { if (!this.shuttingDown) this.emitSnapshot(error); })
      .catch((failure) => {
        if (this.shuttingDown) return;
        const hasTurnError = this.streamingTurnId === terminalTurnId && this.turnErrors.has(terminalTurnId);
        this.emitSnapshot(error ?? (hasTurnError ? null : failure.message));
      })
      .finally(() => {
        this.historyRefresh = null;
        if (this.turnRunning && !this.streamingUserMessage) void this.pollTurn();
      });
  }

  receiveTerminalTurn(turn, fullRecord = false) {
    if (!turn.id) return;
    const { status, summary, stopReason, errorMessage } = turn;
    const previous = this.terminalUpdates.get(turn.id) ?? {};
    const { totalUsage, finalUsage, finalUsageIsTotal } = turn;
    const details = withTurnUsage(withTurnEndDetails({
      status: status ?? previous.status, summary, stopReason, errorMessage,
      totalUsage, finalUsage, finalUsageIsTotal,
    }, previous), previous);
    if (JSON.stringify(details) === JSON.stringify(previous)) return;
    this.terminalUpdates.set(turn.id, details);
    if (status) {
      this.generationVersion++;
      if (this.queuedTurns.delete(turn.id)) this.emitStreamUpdate();
    }
    this.reconcile(status ? turn : { ...turn, status: details.status }, turn.id, null, fullRecord);
  }

  receiveGenerationError({ message, rawEvent }) {
    const payload = rawEvent?.payload;
    const turnId = payload?.turnId ?? (rawEvent?.type === "session.turn.error" ? this.streamingTurnId : null);
    const previous = this.turnErrors.get(turnId);
    const error = { message, billing: payload?.billing ?? previous?.billing };
    const block = projectCohubError(error);
    if (!block.detail) return;
    if (!turnId) {
      this.reconcile(null, null, block.detail);
      return;
    }
    if (previous && projectCohubError(previous).detail === block.detail) return;
    this.turnErrors.set(turnId, error);
    if (turnId === this.streamingTurnId) this.emitStreamUpdate();
    this.reconcile(null, turnId);
  }

  projectedBase() {
    const message = this.streamingUserMessage;
    const active = message && this.turnRunning
      ? { message, record: turnFragment(this.streamingTurn, [message.id], null) } : null;
    return projectExecutions(this.baseMessages, this.baseExecutions, active);
  }

  emitSnapshot(transientError = null) {
    this.baseMembershipChanged = false;
    this.flushStreamUpdate();
    if (this.compactStream) {
      this.emit({
        type: "event", event: "snapshot",
        snapshot: { ...this.projectedBase(), ...this.streamUpdate(transientError) },
      });
    } else {
      this.emit({ type: "event", event: "snapshot", snapshot: this.snapshot(transientError) });
    }
  }

  emitStreamUpdate(coalesce = false) {
    if (coalesce) {
      this.streamTimer ??= setTimeout(() => this.flushStreamUpdate(), 50);
      return;
    }
    clearTimeout(this.streamTimer);
    this.streamTimer = null;
    if (this.compactStream && !this.baseMembershipChanged) {
      this.emit({ type: "event", event: "stream_update", update: this.streamUpdate() });
    } else {
      this.emitSnapshot();
    }
  }

  flushStreamUpdate() {
    if (this.streamTimer) this.emitStreamUpdate();
  }

  displayedContentVersion() {
    const active = this.streamingTurn && this.streamingUserMessage
      ? cohubContentVersion([this.streamingTurn], [this.streamingUserMessage]) : null;
    return active && (!this.contentVersion || active.sequence > this.contentVersion.sequence)
      ? active : this.contentVersion;
  }

  streamUpdate(transientError = null) {
    const turnId = this.turnRunning ? this.streamingTurnId : null;
    const error = turnId && this.turnErrors.get(turnId);
    return {
      retainedUsage: Object.fromEntries(this.retainedUsage),
      observedCosts: Object.fromEntries(this.observedCosts),
      headSequence: this.headSequence,
      sessionCostMicroUsd: this.priorSessionCost(this.baseMessages.length),
      nativeId: this.sessionId ? formatCohubNativeId(this.spaceId, this.sessionId) : null,
      spaceId: this.spaceId,
      sessionId: this.sessionId,
      title: this.title,
      updatedAtUnixMs: sessionActivityUnixMs(this.session),
      contentVersion: this.displayedContentVersion(),
      createdAtUnixMs: toUnixMs(this.session?.createdAt),
      initiator: resolveCohubInitiator(this.session),
      forkParentId: cohubForkParentId(this.spaceId, this.sessionId, this.config.runtimeId, this.sessionFork),
      turnId,
      turnKind: turnId ? executionKind(this.streamingTurn) : null,
      userMessage: turnId ? this.streamingUserMessage : null,
      liveAssistantMessage: turnId && this.streamingBlocks.length ? {
        completed: false, id: `cohub-live:${turnId}`, role: "assistant",
        timestamp_unix_ms: null, blocks: this.streamingBlocks,
      } : null,
      turnErrorMessage: error ? {
        completed: true, id: `cohub-error:${turnId}`, role: "system",
        timestamp_unix_ms: this.streamingUserMessage?.timestamp_unix_ms ?? null,
        blocks: [projectCohubError(error)],
      } : null,
      transientErrorMessage: transientError ? {
        completed: true, id: `cohub-transient:${Date.now()}`, role: "system",
        timestamp_unix_ms: this.streamingUserMessage?.timestamp_unix_ms ?? null,
        blocks: [projectCohubError({ message: transientError })],
      } : null,
      turnRunning: this.turnRunning,
      activeTurnStatus: this.streamingTurnStatus,
      queuedMessages: this.queuedMessages(),
      pendingInteractions: this.pendingInteractions,
      messageIdentityConfirmations: this.messageIdentityConfirmationList(),
    };
  }

  snapshot(transientError = null) {
    const base = this.projectedBase();
    const messages = [...base.messages];
    const records = base.executions.records.map((record) => ({
      ...record,
      message_ids: [...(record.message_ids ?? [])],
    }));
    let current = base.executions.current ?? null;

    if (this.turnRunning && this.streamingTurnId) {
      const hasTurnUser = messages.some((m) => m.id === `cohub-user:${this.streamingTurnId}`);
      const execId = `cohub-turn:${this.streamingTurnId}`;
      const memberIds = [];
      let userMsgId = `cohub-user:${this.streamingTurnId}`;

      if (!hasTurnUser && this.streamingUserMessage) {
        messages.push(this.streamingUserMessage);
      } else if (!hasTurnUser) {
        userMsgId = null;
      }

      if (this.streamingBlocks.length > 0) {
        const existing = records.find((record) => record.id === execId);
        if (existing) {
          const replaced = new Set(existing.message_ids.filter((id) => id !== userMsgId &&
            messages.some((message) => message.id === id && message.role === "assistant")));
          existing.message_ids = existing.message_ids.filter((id) => !replaced.has(id));
          for (let i = messages.length - 1; i >= 0; i--) {
            if (replaced.has(messages[i].id)) messages.splice(i, 1);
          }
        }
        const liveAssistantId = `cohub-live:${this.streamingTurnId}`;
        memberIds.push(liveAssistantId);
        messages.push({
          completed: false,
          id: liveAssistantId,
          role: "assistant",
          timestamp_unix_ms: null,
          blocks: this.streamingBlocks,
        });
      }

      const error = this.turnErrors.get(this.streamingTurnId);
      const errorId = `cohub-error:${this.streamingTurnId}`;
      if (error && !messages.some((message) => message.id === errorId)) {
        memberIds.push(errorId);
        messages.push({
          completed: true,
          id: errorId,
          role: "system",
          timestamp_unix_ms: this.streamingUserMessage?.timestamp_unix_ms ?? null,
          blocks: [projectCohubError(error)],
        });
      }

      const existing = records.find((r) => r.id === execId);
      const nextIds = [userMsgId, ...memberIds].filter(Boolean);
      if (existing) {
        for (const id of nextIds) {
          if (!existing.message_ids.includes(id)) existing.message_ids.push(id);
        }
        existing.outcome = null;
        current = { id: execId, execution_id: execId, ended: false };
      } else if (nextIds.length > 0) {
        records.push({ id: execId, kind: executionKind(this.streamingTurn), membership: "Native", message_ids: nextIds, outcome: null });
        current = { id: execId, execution_id: execId, ended: false };
      }
    }

    if (transientError && !messages.at(-1)?.blocks.some((block) =>
      block.kind === "runtimeFailure" && block.detail === transientError)) {
      messages.push({
        completed: true,
        id: `cohub-transient:${Date.now()}`,
        role: "system",
          timestamp_unix_ms: this.streamingUserMessage?.timestamp_unix_ms ?? null,
        blocks: [projectCohubError({ message: transientError })],
      });
    }

    return {
      nativeId: this.sessionId ? formatCohubNativeId(this.spaceId, this.sessionId) : null,
      spaceId: this.spaceId,
      sessionId: this.sessionId,
      title: this.title,
      updatedAtUnixMs: sessionActivityUnixMs(this.session),
      contentVersion: this.displayedContentVersion(),
      createdAtUnixMs: toUnixMs(this.session?.createdAt),
      initiator: resolveCohubInitiator(this.session),
      forkParentId: cohubForkParentId(this.spaceId, this.sessionId, this.config.runtimeId, this.sessionFork),
      messages,
      executions: { records, current },
      turnRunning: this.turnRunning,
      activeTurnStatus: this.streamingTurnStatus,
      queuedMessages: this.queuedMessages(),
      pendingInteractions: this.pendingInteractions,
      messageIdentityConfirmations: this.messageIdentityConfirmationList(),
    };
  }

  queuedMessages() {
    return projectQueuedMessages([...this.queuedTurns.values()].sort(compareTurns), this.streamingTurnStatus);
  }

}
