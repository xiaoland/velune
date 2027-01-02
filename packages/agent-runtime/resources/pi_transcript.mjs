import { randomUUID } from "node:crypto";

const latestEdits = branch => new Map(branch
  .filter(entry => entry.type === "context_edit").map(edit => [edit.targetId, edit]));

function editedMessages(messages, edit) {
  if (!edit) return messages;
  if (edit.replacement === null) return [];
  const {content} = edit.replacement;
  return messages.map(message => {
    if (!["user", "assistant", "toolResult", "custom"].includes(message.role)) return message;
    const blocks = (message.role === "assistant" || message.role === "toolResult")
      && typeof content === "string" ? [{type:"text", text:content}] : content;
    return {...message, content:blocks};
  });
}

const compactionOperations = Symbol.for("velune.pi.compaction-operations");
const failedCompaction = entry => entry.type === "custom" && entry.customType === "velune.compaction-result"
  && ["failed","cancelled","skipped"].includes(entry.data?.status);

function displayEntryMessages(entry, convert) {
  if (failedCompaction(entry)) {
    return [{role:"compactionStatus", status:entry.data.status, errorMessage:entry.data.errorMessage,
      timestamp:Date.parse(entry.timestamp)}];
  }
  return convert(entry);
}

function entryMessageId(manager, entry, ordinal) {
  return `pi:${manager.getSessionId()}:${entry.id}:${ordinal}`;
}

// Observe the native append return value, which identifies the exact entry even
// when two summaries have identical text. The SDK's session_compact hook can
// report an older entry with matching summary text.
export function observePiCompactions(session, convert) {
  const manager = session.sessionManager;
  const operations = new Map();
  manager[compactionOperations] = operations;
  let active;
  const append = manager.appendCompaction.bind(manager);
  manager.appendCompaction = (...args) => {
    const id = append(...args);
    if (active) {
      active.entryId = id;
      operations.set(id, active.id);
    }
    return id;
  };
  session.subscribe(event => {
    if (event.type === "compaction_start") {
      const lastAssistant = manager.getBranch().findLast(entry => entry.type === "message" && entry.message.role === "assistant");
      const inExecution = event.reason === "overflow" && lastAssistant?.message.stopReason !== "stop";
      active = {id:`pi-compaction-${randomUUID()}`, inExecution};
      event.veluneCompactionInExecution = inExecution;
      event.veluneCompactionId = active.id;
    } else if (event.type === "compaction_end" && active) {
      const operation = active;
      active = undefined;
      event.veluneCompactionId = operation.id;
      event.veluneCompactionInExecution = operation.inExecution;
      try {
        if (!operation.entryId) {
          if (event.result) throw new Error("native compaction entry is missing");
          const status = event.aborted ? "cancelled" : event.errorMessage ? "failed" : "skipped";
          operation.entryId = manager.appendCustomEntry("velune.compaction-result", {
            status, errorMessage:event.errorMessage, inExecution:operation.inExecution,
          });
        }
        const entry = manager.getEntry(operation.entryId);
        const rows = displayEntryMessages(entry, convert);
        const ordinal = rows.findIndex(row => ["compactionSummary","compactionStatus"].includes(row.role));
        if (ordinal < 0) throw new Error("native compaction display row is missing");
        operations.set(entry.id, operation.id);
        event.veluneCompactionEntryId = entry.id;
        event.veluneCompactionMessage = {...rows[ordinal], id:entryMessageId(manager,entry,ordinal)};
      } catch (error) {
        process.stderr.write(`Pi 无法确认压缩结果：${error.message}\n`);
      }
    } else if (event.type === "compaction_end") {
      // A second overflow can report the recovery failure without starting any
      // new compaction. It is the original execution's failure.
      event.veluneCompactionWithoutOperation = true;
    }
  });
}

export function piMetadataEntries(branch) {
  const edits = latestEdits(branch);
  return branch.flatMap(entry => {
    const edit = edits.get(entry.id);
    if (entry.type === "message") return editedMessages([entry.message], edit);
    return entry.type === "custom_message" && edit?.replacement === null ? [] : [entry];
  });
}

function terminalReason(message) {
  if (["error", "aborted"].includes(message.stopReason)) return message.stopReason;
  if (Array.isArray(message.content) && message.content.some(block => block.type === "toolCall")) return;
  if (["stop", "length"].includes(message.stopReason)) return message.stopReason;
}

// Pi drains pending input between model calls. A tool round keeps the
// execution open, while a final answer can precede another input inside
// the same agent_start / agent_settled pair. Use the active journal before
// applying edits so a hidden prompt cannot donate its reply to its neighbour.
export function piExecutions(branch, edits = latestEdits(branch)) {
  const byEntry = new Map();
  const isRetry = entry => entry.type === "custom" && entry.customType === "velune.execution-retry";
  const checkpoints = new Map(branch.filter(entry => isRetry(entry) && entry.data?.compactionId)
    .map(({data}) => [data.compactionId, data.entryId]));
  let work;
  for (const [index, entry] of branch.entries()) {
    const message = entry.type === "message" ? entry.message : undefined;
    const maintenance = ["compaction", "branch_summary"].includes(entry.type)
      || (failedCompaction(entry) && (!entry.data.inExecution || !work))
      || (entry.type === "custom_message" && entry.customType === "velune.maintenance");
    const external = entry.type === "custom_message" || ["custom", "bashExecution", "system"].includes(message?.role);
    const retryOf = entry.type === "compaction" ? checkpoints.get(entry.id)
      : isRetry(entry) && !entry.data?.compactionId ? entry.data?.entryId : undefined;
    if (retryOf && retryOf === work?.lastMessage) {
      // Recovery stays inside the execution being retried, including any new input.
      work.closed = false;
      work.reason = undefined;
    } else if (maintenance) {
      work = {kind:"ContextMaintenance", reason:entry.type === "compaction" ? "stop"
        : failedCompaction(entry) ? ({failed:"error",cancelled:"aborted"})[entry.data.status] : undefined};
    } else if (message?.role === "user") {
      // Imported histories explicitly distinguish prompts and steer inputs.
      if (work?.kind !== "UserTurn" || message.veluneInput === "prompt"
          || (work.closed && message.veluneInput !== "steer")) {
        work = {kind:"UserTurn"};
      }
      work.closed = false;
      work.reason = undefined;
      if (edits.get(entry.id)?.replacement !== null) work.lastUser = entry.id;
    } else if (message || external) {
      if (!work || work.kind === "ContextMaintenance" || (external && work.closed)) {
        work = {kind:"Independent"};
      }
      if (message?.role === "assistant") {
        const reason = terminalReason(message);
        work.closed = Boolean(reason);
        work.reason = edits.get(entry.id)?.replacement === null ? undefined : reason;
      }
    } else if (entry.type === "custom" && entry.customType === "velune.execution-settled") {
      if (!work?.lastMessage || work.lastMessage !== entry.data?.entryId ||
          !["aborted", "error", "length"].includes(entry.data?.reason)) continue;
      work.closed = true;
      work.reason = entry.data.reason;
    } else if (entry.type !== "custom" || !work || work.end !== index) {
      continue;
    }
    if (message) work.lastMessage = entry.id;
    work.end = index + 1;
    work.through = entry.id;
    byEntry.set(entry.id, work);
  }
  return byEntry;
}

export function piTurnEnd(branch, user, throughEntryId) {
  const selected = branch[user];
  const work = piExecutions(branch).get(selected?.id);
  if (!work?.reason || work.lastUser !== selected?.id || work.through !== throughEntryId) {
    throw new Error("Pi turn boundary must be the last active input of a complete execution");
  }
  return work.end;
}

export function projectPiDisplayHistory(sessionManager, sessionEntryToContextMessages) {
  if (typeof sessionEntryToContextMessages !== "function") {
    throw new TypeError("Pi SDK session entry converter is unavailable");
  }
  const branch = sessionManager.getBranch();
  const edits = latestEdits(branch);

  const entries = [];
  let model;
  let effort;
  let turnSettings;
  for (const sourceEntry of branch) {
    const nativeMessage = sourceEntry.type === "message" ? sourceEntry.message : undefined;
    if (sourceEntry.type === "model_change") {
      model = typeof sourceEntry.modelId === "string" && sourceEntry.modelId
        ? {provider:sourceEntry.provider, modelId:sourceEntry.modelId} : undefined;
    } else if (sourceEntry.type === "thinking_level_change") {
      effort = sourceEntry.thinkingLevel;
    } else if (nativeMessage?.role === "user") {
      turnSettings = {model, effort};
    } else if (turnSettings && nativeMessage?.role === "assistant") {
      if (!turnSettings.model && typeof nativeMessage.model === "string" && nativeMessage.model) {
        turnSettings.model = {provider:nativeMessage.provider, modelId:nativeMessage.model};
      }
      if (turnSettings.model) turnSettings = undefined;
    } else if (turnSettings?.model && !turnSettings.route &&
        sourceEntry.type === "custom" && sourceEntry.customType === "pi.virtual-model-state") {
      const {provider, modelId, state} = sourceEntry.data ?? {};
      if (provider === turnSettings.model.provider && modelId === turnSettings.model.modelId &&
          provider === "velune" && state?.provider === "velune-gateway" &&
          typeof state.modelRecordKey === "string" && state.modelRecordKey &&
          typeof state.physicalModelId === "string" && state.physicalModelId) {
        turnSettings.route = {modelRecordKey:state.modelRecordKey, modelId:state.physicalModelId};
      }
    }

    let messages = editedMessages(displayEntryMessages(sourceEntry, sessionEntryToContextMessages), edits.get(sourceEntry.id));
    if (nativeMessage?.role === "user") {
      messages = messages.map(message => message.role === "user"
        ? {...message, turnSettings} : message);
    }
    entries.push({sourceEntry, messages});
  }
  return {entries, messages:entries.flatMap(entry => entry.messages)};
}

// The native append position is stable even for entries without timestamps.
export function piContentVersion(manager, history) {
  const positions = new Map(manager.getEntries().map((entry, index) => [entry.id, index + 1]));
  let version = null, legacyUnixMs = null;
  for (const {sourceEntry, messages} of history.entries) {
    if (sourceEntry.type !== "message") continue;
    for (const [ordinal, message] of messages.entries()) {
      if (!["user", "assistant"].includes(message.role)) continue;
      const content = message.content;
      const visible = (typeof content === "string" && content.trim()) ||
        (Array.isArray(content) && content.some(block => (block.type === "text" && block.text?.trim()) || block.type === "image")) ||
        (message.role === "assistant" && message.stopReason === "error");
      if (!visible) continue;
      const timestamp = typeof message.timestamp === "number" ? message.timestamp : Date.parse(sourceEntry.timestamp);
      if (Number.isFinite(timestamp)) legacyUnixMs = Math.max(legacyUnixMs ?? timestamp, timestamp);
      const sequence = positions.get(sourceEntry.id);
      if (sequence != null && (!version || sequence >= version.sequence)) {
        version = {messageId:entryMessageId(manager, sourceEntry, ordinal), sequence, legacyUnixMs};
      }
    }
  }
  return version;
}

// Both inspection and RPC synchronization must describe the very same rows.
// Offsets count SDK messages, including invisible tool results and checkpoints.
export function piDisplaySnapshot(manager, {entries}, liveMessages) {
  const work = piExecutions(entries.map(entry => entry.sourceEntry));
  const messages = [], identityConfirmations = [], executionRanges = [], retainedReplyIds = [];
  const operations = manager[compactionOperations];
  let previous;
  for (const {sourceEntry, messages:rows} of entries) {
    const current = work.get(sourceEntry.id);
    for (const [ordinal, message] of rows.entries()) {
      const id = entryMessageId(manager, sourceEntry, ordinal);
      const operation = operations?.get(sourceEntry.id);
      const previousId = sourceEntry.type === "message" && ordinal === 0 ? liveMessages?.get(sourceEntry.message)
        : ["compactionSummary","compactionStatus"].includes(message.role) ? operation : undefined;
      if (previousId) identityConfirmations.push({previousId, currentId:id});
      if (current !== previous) {
        const {kind, reason, through, lastUser} = current;
        executionRanges.push({
          start:messages.length,
          kind:kind === "UserTurn" && !lastUser ? "Independent" : kind,
          reason, through:reason && lastUser ? through : undefined,
        });
        previous = current;
      }
      messages.push({...message, id});
    }
  }
  for (const [i, range] of executionRanges.entries()) {
    range.end = executionRanges[i + 1]?.start ?? messages.length;
    if (range.kind !== "Independent") continue;
    const closing = messages[range.end - 1];
    const last = Array.isArray(closing.content) && closing.content.at(-1);
    if (closing.role === "assistant" && last?.type === "text" && last.text?.trim()) {
      retainedReplyIds.push(closing.id);
    }
  }
  return {messages, executionRanges, retainedReplyIds, identityConfirmations};
}
