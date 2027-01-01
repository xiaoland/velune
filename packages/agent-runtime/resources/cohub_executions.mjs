// Cohub accepts and updates each server turn separately. A merged turn is
// settled for queue control, but its input shares another turn's result.
// Keep fragments separate until publishing a snapshot, so replacing one
// server turn never discards the other inputs or counts their usage twice.
export function executionKind(turn) {
  return turn?.intent === "compact" ? "ContextMaintenance" : "UserTurn";
}

export function mergeTargetId(turn) {
  const id = turn.summary?.mergedIntoTurnId;
  return turn.status === "merged" && typeof id === "string" && id ? id : null;
}

// On resume the target can be live or just settled. Its merged inputs
// may already be in the seed, including indirect links in either order.
export function mergedInputs(turns, targets) {
  const children = new Map();
  for (const turn of turns) {
    const parent = mergeTargetId(turn);
    if (!parent) continue;
    if (!children.has(parent)) children.set(parent, []);
    children.get(parent).push(turn.id);
  }
  const ids = new Set(targets);
  for (const id of ids) {
    for (const child of children.get(id) ?? []) ids.add(child);
  }
  return ids;
}

export function turnFragment(turn, messageIds, outcome) {
  return {
    id: `cohub-turn:${turn.id}`,
    kind: executionKind(turn),
    membership: "Native",
    message_ids: messageIds,
    outcome,
    sequence: turn.sequence,
    mergedInto: turn.status === "merged" ? `cohub-turn:${mergeTargetId(turn) ?? ""}` : null,
  };
}

// Resolve only explicit links. Dispatch intent, matching text and an
// interruption that names a successor are not evidence of a shared answer.
function mergeTargets(records) {
  const byId = new Map(records.map(record => [record.id, record]));
  const targets = new Map();
  for (const start of records) {
    if (!start.mergedInto || targets.has(start)) continue;
    const path = new Set();
    let target = start;
    while (target?.mergedInto && !targets.has(target) && !path.has(target)) {
      path.add(target);
      target = byId.get(target.mergedInto);
    }
    if (targets.has(target)) target = targets.get(target);
    if (target?.mergedInto || target?.kind !== "UserTurn") target = null;
    for (const record of path) targets.set(record, target);
  }
  return targets;
}

function nativeRecord({ sequence, mergedInto, ...record }) {
  return record;
}

export function projectExecutions(messages, { records, current }, active = null) {
  if (!records.some(r => r.mergedInto)) {
    return { messages, executions: { records: records.map(nativeRecord), current } };
  }
  // A merge can be persisted before the running turn has a history row.
  if (active && records.some(r => r.mergedInto === active.record.id) &&
      !records.some(r => r.id === active.record.id)) {
    const next = Number.isInteger(active.record.sequence)
      ? records.findIndex(r => r.sequence > active.record.sequence)
      : records.findIndex(r => r.mergedInto === active.record.id);
    const index = next < 0 ? records.length : next;
    const before = next < 0 ? messages.length : messages.findIndex(m => m.id === records[next].message_ids[0]);
    records = records.toSpliced(index, 0, active.record);
    messages = messages.toSpliced(before, 0, active.message);
  }

  const targets = mergeTargets(records);
  const groups = new Map();
  for (const record of records) {
    const target = targets.get(record) ?? record;
    if (!groups.has(target)) groups.set(target, []);
    groups.get(target).push(record);
  }

  const positions = new Map(messages.map((m, index) => [m.id, index]));
  const ordered = messages.slice();
  const result = new Map();
  for (const [target, group] of groups) {
    if (group.length === 1 && !target.mergedInto) {
      result.set(target, nativeRecord(target));
      continue;
    }
    const members = group.flatMap(r => r.message_ids);
    const indices = members.map(id => positions.get(id));
    // Never move an answer across unrelated work or a fork origin.
    if (target.mergedInto || !indices.every((i, offset) => i === indices[0] + offset)) {
      for (const record of group) {
        const index = positions.get(record.message_ids[0]);
        ordered[index] = { ...messages[index], branch_point: null };
        result.set(record, { ...nativeRecord(record), membership: "Partial", outcome: null });
      }
      continue;
    }
    const inputs = group.map(record => messages[positions.get(record.message_ids[0])]);
    const canFork = target.outcome != null && inputs.every(m => m.branch_point);
    const users = inputs.map((m, i) => i === inputs.length - 1 && canFork ? m : { ...m, branch_point: null });
    const outputs = group.flatMap(record => record.message_ids.slice(1).map(id => messages[positions.get(id)]));
    const combined = [...users, ...outputs];
    combined.forEach((message, i) => { ordered[indices[i]] = message; });
    result.set(target, { ...nativeRecord(target), message_ids: combined.map(m => m.id) });
    if (group.some(r => r.id === current?.execution_id)) {
      current = { ...current, execution_id: target.id };
    }
  }
  return { messages: ordered, executions: { records: records.map(r => result.get(r)).filter(Boolean), current } };
}
