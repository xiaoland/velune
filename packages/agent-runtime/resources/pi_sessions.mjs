
import { resolvePiSdk } from "./pi_sdk.mjs";
import { piMetadataEntries, piDisplaySnapshot, piExecutions, piTurnEnd, projectPiDisplayHistory } from "./pi_transcript.mjs";
import { readSubagentMetadata } from "./pi_subagents.mjs";
import { lstat, open } from "node:fs/promises";
import { isAbsolute, join, relative, resolve, sep } from "node:path";

const args = process.argv.slice(2);
const value = (name) => {
  const index = args.indexOf(name);
  return index >= 0 ? args[index + 1] : undefined;
};
const agentDir = value("--agent-dir");
if (agentDir) process.env.PI_CODING_AGENT_DIR = agentDir;
const installation = resolvePiSdk({binary:value("--cli"),runtimeTypeId:value("--runtime-type")});
const sessionManager = () => installation.importModule("dist/core/session-manager.js");
const sessionDir = value("--session-dir");
const sessionsRoot = () => resolve(agentDir, "sessions");
const isolatedInspectPath = value("--inspect-isolated-session");
const inspectPath = isolatedInspectPath ?? value("--inspect-session");
const mutationPath = value("--rename-session") ?? value("--delete-session");
const exportPath = value("--export-context");
const deleteMessagePath = value("--delete-message");
const forkPath = value("--fork-session");

const maxChildDepth = 16;
const runID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const runSlot = name => /^run-(0|[1-9][0-9]{0,9})$/.test(name) && Number(name.slice(4)) <= 0xffffffff;
const revisionOf = ({dev, ino, size, mtimeNs, ctimeNs}) => [dev, ino, size, mtimeNs, ctimeNs].join(":");
const hasSessionIdentity = header => typeof header?.id === "string" && header.id.length > 0;

function forkParentPath(path, header, subagentParent) {
  const parent = header?.parentSession;
  if (subagentParent || typeof parent !== "string" || !isAbsolute(parent)) return null;
  const candidate = resolve(parent);
  const within = relative(sessionDir ? resolve(sessionDir) : sessionsRoot(), candidate);
  return candidate !== path && within && within.split(sep)[0] !== ".." &&
    !isAbsolute(within) && candidate.endsWith(".jsonl") ? candidate : null;
}

async function readHeader(path) {
  const file = await open(path, "r");
  try {
    const buffer = Buffer.alloc(65536);
    const { bytesRead } = await file.read(buffer, 0, buffer.length, 0);
    const line = buffer.subarray(0, bytesRead).toString("utf8").split("\n")[0];
    const value = JSON.parse(line);
    return value?.type === "session" ? value : null;
  } catch {
    return null;
  } finally {
    await file.close();
  }
}

async function inspectSource(path) {
  const root = sessionDir ? resolve(sessionDir) : sessionsRoot();
  const within = relative(root, path);
  const parts = within.split(sep);
  const baseParts = sessionDir ? 1 : 2;
  const depth = (parts.length - baseParts) / 3;
  const reject = () => { throw new Error("Pi session is not in the configured history source"); };
  if (!within || parts[0] === ".." || isAbsolute(within) || join(root, within) !== path
      || !Number.isInteger(depth) || depth < 0 || depth > maxChildDepth
      || !parts.at(-1).endsWith(".jsonl")) reject();
  if (sessionDir && !(await lstat(root).catch(() => null))?.isDirectory()) reject();

  let directory = root;
  for (const part of parts.slice(0, -1)) {
    directory = join(directory, part);
    if (!(await lstat(directory).catch(() => null))?.isDirectory()) reject();
  }
  let parentPath = null, previousChild = null, source;
  for (;;) {
    const candidate = join(root, ...parts);
    const stats = await lstat(candidate, { bigint: true }).catch(() => null);
    if (!stats?.isFile()) reject();
    const header = await readHeader(candidate).catch(() => null);
    if (!hasSessionIdentity(header) || (previousChild && previousChild.parentSession !== candidate)) reject();
    if (!source) source = {header, stats};
    if (parts.length === baseParts) break;
    const [run, slot, name] = parts.splice(-3);
    if (run !== "forks" && !(runID.test(run) && runSlot(slot) && name === "session.jsonl")) reject();
    parts[parts.length - 1] += ".jsonl";
    parentPath ??= join(root, ...parts);
    previousChild = header;
  }
  return {...source, parentPath, revision: JSON.stringify([path, revisionOf(source.stats)])};
}

// Opening an old file for persistence can migrate it on disk. Listing,
// inspection and context export only need an in-memory view of its journal.
function readSession(path, sdk) {
  const entries = sdk.loadEntriesFromFile(path);
  const header = entries[0];
  if (header?.type !== "session" || !hasSessionIdentity(header)) {
    throw new Error("Invalid Pi session header");
  }
  return sdk.SessionManager.inMemory(header.cwd, undefined, entries);
}

function inspectedSummary(path, source, manager, history) {
  const header = manager.getHeader();
  if (header?.id !== source.header.id || header.parentSession !== source.header.parentSession) {
    throw new Error("Pi session identity changed during history read");
  }
  let firstMessage = "", lastActivity = 0;
  for (const {sourceEntry:entry, messages} of history.entries) {
    if (entry.type !== "message") continue;
    const message = messages[0];
    if (message?.role !== "user" && message?.role !== "assistant") continue;
    if (!("content" in message)) continue;
    const timestamp = typeof message.timestamp === "number" ? message.timestamp : Date.parse(entry.timestamp);
    if (Number.isFinite(timestamp)) lastActivity = Math.max(lastActivity, timestamp);
    if (!firstMessage && message.role === "user") {
      const content = message.content;
      firstMessage = typeof content === "string" ? content
        : (Array.isArray(content) ? content.filter(block => block.type === "text").map(block => block.text).join(" ") : "");
    }
  }
  const created = Date.parse(header.timestamp);
  return {
    path, sessionId: header.id, parentPath: source.parentPath, forkParentPath: forkParentPath(path, header, source.parentPath),
    cwd: manager.getCwd(), name: manager.getSessionName() ?? null,
    createdUnixMs: Number.isFinite(created) ? created : null,
    modifiedUnixMs: new Date(lastActivity || (Number.isFinite(created) ? created : Number(source.stats.mtimeMs))).getTime(),
    firstMessage: firstMessage || "(no messages)",
  };
}

function effectivePiPrefix(branch, end) {
  const prefix = branch.slice(0, end);
  const retained = new Set(prefix.map(entry => entry.id));
  const latest = new Map(branch.filter(entry => entry.type === "context_edit").map(entry => [entry.targetId, entry]));
  for (const edit of latest.values()) {
    if (retained.has(edit.targetId) && !retained.has(edit.id)) {
      prefix.push({...edit, parentId:prefix.at(-1)?.id ?? null});
    }
  }
  return prefix;
}

const isPiUser = entry => entry?.type === "message" && entry.message.role === "user";

if (forkPath) {
  const sdk = await sessionManager();
  const { SessionManager, CURRENT_SESSION_VERSION, loadEntriesFromFile, buildSessionProjection, sessionEntryToContextMessages } = sdk;
  const { existsSync, writeFileSync, readFileSync, openSync, fsyncSync, closeSync } = await import("node:fs");
  const { dirname } = await import("node:path");
  const { createHash } = await import("node:crypto");
  const { isDeepStrictEqual } = await import("node:util");
  let input = "";
  for await (const chunk of process.stdin) input += chunk;
  let copyStarted = false;
  let targetPath;
  try {
    const { position, entryId, throughEntryId, expectedDigest = null } = JSON.parse(input);
    let original;
    if (expectedDigest !== null) {
      if (position !== "before") throw new Error("Edit fork requires a before boundary");
      original = readFileSync(forkPath);
      if (typeof expectedDigest !== "string" || !/^[0-9a-f]{64}$/.test(expectedDigest)
          || createHash("sha256").update(original).digest("hex") !== expectedDigest) {
        throw new Error("Pi edit source differs from the authorized byte digest");
      }
      const text = new TextDecoder("utf-8", {fatal:true}).decode(original);
      if (!text.endsWith("\n")) throw new Error("Incomplete Pi source");
      for (const line of text.split("\n").filter(line => line.trim())) JSON.parse(line);
    }
    const entries = loadEntriesFromFile(forkPath);
    if (entries[0]?.type !== "session" || entries[0].version !== CURRENT_SESSION_VERSION) {
      throw new Error("Pi source must use the current native format before forking");
    }
    const source = SessionManager.open(forkPath, sessionDir);
    const branch = source.getBranch();
    const boundary = branch.findIndex(entry => entry.id === entryId);
    if (!["at", "before", "turn"].includes(position)) throw new Error("Invalid Pi fork position");
    if (boundary < 0) throw new Error("Pi fork boundary is not on the active branch");
    if (position === "before" && !isPiUser(branch[boundary])) {
      throw new Error("Pi before boundary is not a native user entry");
    }
    const end = position === "turn"
      ? piTurnEnd(branch, boundary, throughEntryId)
      : boundary + Number(position === "at");
    const prefix = effectivePiPrefix(branch, end);
    const leaf = branch[end - 1]?.id ?? null;
    const expectedProjection = buildSessionProjection(prefix, prefix.at(-1)?.id ?? null);
    const expectedDisplay = projectPiDisplayHistory(
      {getBranch:() => prefix}, sessionEntryToContextMessages);
    if (original && !readFileSync(forkPath).equals(original)) throw new Error("Pi edit source changed before fork");

    copyStarted = true;
    let target = source;
    if (leaf) {
      targetPath = target.createBranchedSession(leaf);
    } else {
      target = SessionManager.create(source.getCwd(), source.getSessionDir());
      target.newSession({parentSession:forkPath});
      targetPath = target.getSessionFile();
    }
    if (!targetPath) throw new Error("Pi did not create a fork identity");
    if (!existsSync(targetPath)) {
      const records = [target.getHeader(), ...target.getEntries()];
      writeFileSync(targetPath, records.map(record => JSON.stringify(record)).join("\n") + "\n", {flag:"wx", mode:0o600});
    }
    if (prefix.length > end) {
      target = SessionManager.open(targetPath, sessionDir);
      for (const edit of prefix.slice(end)) target.appendContextEdit(edit.targetId, edit.replacement);
    }
    const reopened = SessionManager.open(targetPath, sessionDir);
    if (!isDeepStrictEqual(reopened.buildSessionProjection().messages, expectedProjection.messages)) {
      throw new Error("Pi fork did not preserve the effective native prefix");
    }
    const displayIdentity = projection => projection.entries.flatMap(entry =>
      entry.messages.map((message, ordinal) => ({sourceEntryId:entry.sourceEntry.id, ordinal, message})));
    if (!isDeepStrictEqual(displayIdentity(projectPiDisplayHistory(reopened, sessionEntryToContextMessages)),
        displayIdentity(expectedDisplay))) {
      throw new Error("Pi fork did not preserve the complete display prefix or native message identities");
    }
    for (const entry of prefix.filter(item => item.type === "custom" || item.type === "custom_message")) {
      const copied = reopened.getEntry(entry.id);
      if (!copied || !isDeepStrictEqual({...copied, parentId:entry.parentId}, entry)) {
        throw new Error("Pi fork lost native custom data");
      }
    }
    if (original) {
      if (!readFileSync(forkPath).equals(original)) throw new Error("Pi edit source changed during fork; recovery copy retained");
      const file = openSync(targetPath, "r+");
      try { fsyncSync(file); } finally { closeSync(file); }
      const directory = openSync(dirname(targetPath), "r");
      try { fsyncSync(directory); } finally { closeSync(directory); }
      if (!readFileSync(forkPath).equals(original)) throw new Error("Pi edit source changed before durable fork completion; recovery copy retained");
    }
    process.stdout.write(JSON.stringify({path:targetPath}));
  } catch (error) {
    const code = targetPath ? "fork_created" : copyStarted ? "fork_outcome_unknown" : "fork_rejected";
    process.stdout.write(JSON.stringify({error:`Pi fork${targetPath ? ` ${targetPath}` : ""}: ${error.message}`, code}));
  }
} else if (deleteMessagePath) {
  const { SessionManager, CURRENT_SESSION_VERSION, assertValidSessionId } = await sessionManager();
  const { isDeepStrictEqual } = await import("node:util");
  const { realpath, lstat, readFile, mkdir, open } = await import("node:fs/promises");
  const { resolve, relative, isAbsolute, join } = await import("node:path");
  const { createHash, randomUUID } = await import("node:crypto");
  let input = "";
  for await (const chunk of process.stdin) input += chunk;
  const { messageId, truncate, expectedDigest, backupDirectory } = JSON.parse(input);
  const root = await realpath(sessionDir ?? resolve(agentDir, "sessions"));
  const actual = await realpath(deleteMessagePath);
  const within = relative(root, actual);
  const stat = await lstat(deleteMessagePath);
  if (stat.isSymbolicLink() || stat.nlink !== 1 || !within || within.startsWith("../") || isAbsolute(within)) throw new Error("Session source escaped configured root");
  const original = await readFile(actual);
  const digest = bytes => createHash("sha256").update(bytes).digest("hex");
  if (digest(original) !== expectedDigest) throw new Error("Session changed before deletion");
  const parseStrict = bytes => {
    const text = new TextDecoder("utf-8", {fatal:true}).decode(bytes);
    if (!text.endsWith("\n")) throw new Error("Incomplete Pi session JSONL");
    const records = text.split("\n").filter(line => line.trim()).map(line => JSON.parse(line));
    const header = records[0];
    if (!header || header.type !== "session") throw new Error("Invalid Pi session header");
    const version = header.version ?? 1;
    if (!Number.isInteger(version) || version < 1 || version > CURRENT_SESSION_VERSION) throw new Error("Unsupported Pi session version");
    assertValidSessionId(header.id);
    const known = new Set(["message", "thinking_level_change", "model_change", "usage", "compaction", "branch_summary", "custom", "custom_message", "context_edit", "label", "session_info"]);
    const ids = new Set();
    for (const entry of records.slice(1)) {
      if (!entry || typeof entry !== "object" || !known.has(entry.type)) throw new Error("Unknown Pi session entry");
      if (version >= 2) {
        if (typeof entry.id !== "string" || !entry.id || ids.has(entry.id)
            || (entry.parentId !== null && !ids.has(entry.parentId))) throw new Error("Invalid Pi session entry identity or parent");
      }
      if (entry.type === "message" && (!entry.message || typeof entry.message.role !== "string")) throw new Error("Invalid Pi message entry");
      if (entry.type === "context_edit" && (!ids.has(entry.targetId)
          || (entry.replacement !== null && (!entry.replacement || typeof entry.replacement !== "object"
            || (typeof entry.replacement.content !== "string" && !Array.isArray(entry.replacement.content)))))) throw new Error("Invalid Pi context edit");
      if (typeof entry.id === "string") ids.add(entry.id);
    }
    return records;
  };
  const originalRecords = parseStrict(original);
  const prefix = `pi:${originalRecords[0].id}:`;
  if (typeof messageId !== "string" || !messageId.startsWith(prefix)) throw new Error("Invalid Pi message identity");
  const parts = messageId.slice(prefix.length).split(":");
  if (parts.length !== 2 || parts[1] !== "0" || typeof truncate !== "boolean" || !isAbsolute(backupDirectory)) throw new Error("Invalid deletion request");
  await mkdir(backupDirectory, {recursive:true, mode:0o700});
  const directory = await lstat(backupDirectory);
  if (!directory.isDirectory() || directory.isSymbolicLink()) throw new Error("Invalid backup directory");
  const backupPath = join(backupDirectory, `${randomUUID()}.pi.jsonl`);
  const backup = await open(backupPath, "wx", 0o600);
  try { await backup.writeFile(original); await backup.sync(); } finally { await backup.close(); }
  const directoryHandle = await open(backupDirectory, "r");
  try { await directoryHandle.sync(); } finally { await directoryHandle.close(); }
  if (digest(await readFile(actual)) !== expectedDigest) throw new Error("Session changed during deletion");
  if (!(await SessionManager.listAll(sessionDir)).some(session => session.path === deleteMessagePath)) throw new Error("Session not in configured source");
  let manager;
  try { manager = SessionManager.open(actual); }
  catch (error) { throw new Error(`Pi could not open the source safely; original backup: ${backupPath}`, {cause:error}); }
  const afterOpen = await readFile(actual);
  if (digest(afterOpen) !== expectedDigest) {
    let upgraded;
    try { upgraded = parseStrict(afterOpen); }
    catch (error) { throw new Error(`Pi source changed while opening; original backup: ${backupPath}`, {cause:error}); }
    const sourceVersion = originalRecords[0].version ?? 1;
    const messages = records => records.filter(entry => entry.type === "message").map(entry => {
      const message = structuredClone(entry.message);
      if (message.role === "hookMessage") message.role = "custom";
      return message;
    });
    if (sourceVersion >= CURRENT_SESSION_VERSION || upgraded.length !== originalRecords.length
        || upgraded[0].version !== CURRENT_SESSION_VERSION || !isDeepStrictEqual(messages(originalRecords), messages(upgraded))) {
      throw new Error(`Pi source changed while opening; deletion was not applied. Original backup: ${backupPath}`);
    }
    const upgradedHandle = await open(actual, "r+");
    try { await upgradedHandle.sync(); } finally { await upgradedHandle.close(); }
    throw new Error(`Pi session was safely migrated; reload it before retrying deletion. Original backup: ${backupPath}`);
  }
  const projection = manager.buildSessionProjection();
  const projected = projection.entries.find(entry => entry.sourceEntry.id === parts[0]);
  if (projected?.messages.length !== 1 || projected.messages[0].role !== "user") throw new Error("Pi deletion needs an exact single user entry");
  if (digest(await readFile(actual)) !== expectedDigest) throw new Error("Session changed during deletion");
  if (truncate) {
    const retained = new Set(projected.sourceEntry.parentId
      ? manager.getBranch(projected.sourceEntry.parentId).map(entry => entry.id) : []);
    const edits = new Map(manager.getBranch().filter(entry => entry.type === "context_edit")
      .map(entry => [entry.targetId, entry]));
    const carry = [...edits.values()].filter(entry => retained.has(entry.targetId) && !retained.has(entry.id));
    if (projected.sourceEntry.parentId) manager.branch(projected.sourceEntry.parentId);
    else manager.resetLeaf();
    for (const edit of carry) manager.appendContextEdit(edit.targetId, edit.replacement);
    manager.appendSessionInfo(manager.getSessionName() ?? "");
  } else {
    manager.appendContextEdit(projected.sourceEntry.id, null);
  }
  const handle = await open(actual, "r+");
  try { await handle.sync(); } finally { await handle.close(); }
  const fresh = SessionManager.open(actual).buildSessionProjection();
  if (fresh.entries.some(entry => entry.sourceEntry.id === projected.sourceEntry.id && entry.messages.length)) throw new Error("Pi deletion did not persist; original source is backed up");
  process.stdout.write(JSON.stringify({ok:true, backupPath}));
} else if (exportPath) {
  const sdk = await sessionManager();
  const { buildSessionProjection } = sdk;
  const { convertToLlm } = await installation.importModule("dist/core/messages.js");
  const manager = readSession(exportPath, sdk);
  const before = value("--before-message-id");
  const throughTurn = value("--through-turn-message-id");
  const branch = manager.getBranch();
  const executions = piExecutions(branch);
  let context;
  if (before === undefined && throughTurn === undefined) {
    context = manager.buildSessionProjection();
  } else {
    const prefix = `pi:${manager.getSessionId()}:`;
    const locate = id => {
      if (!id.startsWith(prefix)) throw new Error("Pi message belongs to another session");
      const parts = id.slice(prefix.length).split(":");
      if (parts.length !== 2 || !/^\d+$/.test(parts[1])) throw new Error("Invalid Pi message boundary");
      const [entryId, ordinalText] = parts;
      const boundary = branch.findIndex(entry => entry.id === entryId);
      if (boundary < 0) throw new Error("Pi user message is no longer on the active branch");
      return {boundary, ordinal:Number(ordinalText)};
    };
    const projectAt = end => {
      const prefix = effectivePiPrefix(branch, end);
      return buildSessionProjection(prefix, prefix.at(-1)?.id ?? null);
    };
    if (throughTurn !== undefined) {
      const {boundary, ordinal} = locate(throughTurn);
      if (ordinal !== 0) throw new Error("Pi turn boundary is not a native user entry");
      context = projectAt(piTurnEnd(branch, boundary, value("--through-entry-id")));
    } else {
      const {boundary, ordinal} = locate(before);
      const through = projectAt(boundary + 1);
      const projected = through.entries.find(entry => entry.sourceEntry.id === branch[boundary].id);
      if (projected?.messages[ordinal]?.role !== "user") throw new Error("Pi boundary is not a user message");
      if (ordinal === 0) {
        context = projectAt(boundary);
      } else {
        const at = through.entries.indexOf(projected);
        context = {entries: through.entries.slice(0, at).concat({
          ...projected, messages:projected.messages.slice(0, ordinal),
        })};
      }
    }
  }
  const blocks = content => typeof content === "string" ? [{type:"text", text:content}] : content.flatMap(block => {
    switch (block.type) {
      case "text": return [{type:"text", text:block.text}];
      case "image": return [{type:"image", media_type:block.mimeType, data:block.data}];
      case "toolCall": return [{type:"tool_call", id:block.id, name:block.name, arguments:block.arguments}];
      case "thinking": return [];
      default: throw new Error(`Unsupported Pi context block: ${block.type}`);
    }
  });
  // Pi lowers summaries, custom messages and shell output to user-role
  // content. Capture their purpose before that conversion loses the source.
  const seenInputs = new Set();
  const messages = [];
  for (const {sourceEntry, messages:rows} of context.entries) {
    for (const source of rows) {
      messages.push(...convertToLlm([source]).flatMap(message => exportMessage(sourceEntry, source, message)));
    }
  }
  function exportMessage(sourceEntry, source, message) {
    if (message.role === "system") return [];
    if (message.role === "toolResult") return [{role:"user",content:[{type:"tool_result",id:message.toolCallId,content:blocks(message.content),is_error:message.isError}]}];
    if (!["user", "assistant"].includes(message.role)) throw new Error(`Unsupported Pi context role: ${message.role}`);
    const content = blocks(message.content);
    if (!content.length) return [];
    const entry = {role:message.role,content};
    if (message.role === "user") {
      if (["branchSummary", "compactionSummary"].includes(source.role)
          || (source.role === "custom" && source.customType === "velune.maintenance")) {
        entry.purpose = "maintenance";
      } else if (source.role !== "user") {
        entry.purpose = "runtime";
      } else {
        const work = executions.get(sourceEntry.id);
        entry.source_message_id = sourceEntry.id;
        // Only retained inputs count. Compaction may have removed the prompt.
        if (seenInputs.has(work)) entry.purpose = "steer";
        seenInputs.add(work);
      }
    }
    return [entry];
  }
  process.stdout.write(JSON.stringify({messages}));
} else if (mutationPath) {
  const { SessionManager } = await sessionManager();
  const { realpath, lstat, unlink } = await import("node:fs/promises");
  const { resolve, relative, isAbsolute } = await import("node:path");
  const root = await realpath(sessionDir ?? resolve(agentDir, "sessions"));
  const sessions = await SessionManager.listAll(sessionDir);
  if (!sessions.some(session => session.path === mutationPath)) throw new Error("Session not in configured source");
  const actual = await realpath(mutationPath);
  const within = relative(root, actual);
  const stat = await lstat(mutationPath);
  if (stat.isSymbolicLink() || stat.nlink !== 1 || !within || within.startsWith("../") || isAbsolute(within)) throw new Error("Session source escaped configured root");
  if (args.includes("--rename-session")) {
    let input = "";
    for await (const chunk of process.stdin) input += chunk;
    const {title} = JSON.parse(input);
    if (typeof title !== "string" || !title.trim()) throw new Error("Nonempty title required");
    const manager = SessionManager.open(mutationPath);
    manager.appendSessionInfo(title.trim());
    if (SessionManager.open(mutationPath).getSessionName() !== title.trim()) throw new Error("Session rename was not persisted");
  } else {
    await unlink(mutationPath);
  }
  process.stdout.write(JSON.stringify({ok:true}));
} else
if (inspectPath) {
  const source = isolatedInspectPath || args.includes("--with-summary") ? await inspectSource(inspectPath) : null;
  if (source && source.revision === value("--known-revision")) {
    process.stdout.write(JSON.stringify({ unchanged: true }));
  } else {
    await inspectSession(inspectPath, source, await sessionManager());
  }
} else {
  const { readdir, stat } = await import("node:fs/promises");
  const { dirname, basename } = await import("node:path");
  let input = "";
  for await (const chunk of process.stdin) input += chunk;
  const request = JSON.parse(input);
  const want = new Set(request.want);
  const indexed = Object.values(request.paths ?? {});
  const root = sessionsRoot();
  const directories = indexed.length ? [] : sessionDir
    ? [sessionDir]
    : await readdir(root, { withFileTypes: true })
        .then((entries) => entries.filter((entry) => entry.isDirectory()).map((entry) => join(root, entry.name)))
        .catch(() => []);
  const headers = new Map();
  const header = path => {
    if (!headers.has(path)) headers.set(path, readHeader(path).catch(() => null));
    return headers.get(path);
  };
  const parentPaths = new Map();
  const children = async (directory, depth = 0, parent = null, modern = false) => {
    if (depth > maxChildDepth || !(await lstat(directory).catch(() => null))?.isDirectory()) return [];
    const entries = await readdir(directory, { withFileTypes: true }).catch(() => []);
    const candidates = entries.filter(entry => entry.isFile()
      && (modern ? entry.name === "session.jsonl" : entry.name.endsWith(".jsonl")));
    const files = [];
    for (const entry of candidates) {
      const file = join(directory, entry.name);
      const start = await header(file);
      if (parent && (start?.parentSession !== parent || !hasSessionIdentity(start))) continue;
      files.push(file);
      if (parent) parentPaths.set(file, parent);
      if (!hasSessionIdentity(start)) continue;
      const stem = join(dirname(file), basename(file, ".jsonl"));
      if (!(await lstat(stem).catch(() => null))?.isDirectory()) continue;
      const forks = join(stem, "forks");
      if ((await lstat(forks).catch(() => null))?.isDirectory()) {
        const runs = await readdir(forks, { withFileTypes: true }).catch(() => []);
        for (const run of runs.filter(item => item.isDirectory())) {
          files.push(...await children(join(forks, run.name), depth + 1, file));
        }
      }
      const runs = await readdir(stem, { withFileTypes: true }).catch(() => []);
      for (const run of runs.filter(item => item.isDirectory() && runID.test(item.name))) {
        const directory = join(stem, run.name);
        const slots = await readdir(directory, { withFileTypes: true }).catch(() => []);
        for (const slot of slots.filter(item => item.isDirectory() && runSlot(item.name))) {
          files.push(...await children(join(directory, slot.name), depth + 1, file, true));
        }
      }
    }
    return files;
  };
  const paths = [...new Set((await Promise.all(directories.map(directory => children(directory)))).flat())];
  for (const path of indexed) {
    const source = await inspectSource(path).catch(() => null);
    if (!source) continue;
    headers.set(path, source.header);
    if (source.parentPath) parentPaths.set(path, source.parentPath);
    paths.push(path);
  }
  const files = (await Promise.all(paths.map(async (path) => {
    try {
      const stats = await stat(path, { bigint: true });
      const start = await header(path);
      const created = typeof start?.timestamp === "string" ? Date.parse(start.timestamp) : NaN;
      return { path, sessionId: typeof start?.id === "string" ? start.id : null, size: String(stats.size), mtimeNs: String(stats.mtimeNs), revision:revisionOf(stats),
        modifiedAtUnixMs: Number(stats.mtimeMs),
        cwd: typeof start?.cwd === "string" && start.cwd ? start.cwd : null,
        forkParentPath: forkParentPath(path, start, parentPaths.get(path)),
        createdAtUnixMs: Number.isFinite(created) ? created : null };
    } catch {
      return null;
    }
  }))).filter((file) => file !== null);
  const knownPaths = new Set(files.map(file => file.path));
  for (const file of files) {
    const parent = parentPaths.get(file.path);
    file.parentPath = parent && (indexed.length || knownPaths.has(parent)) ? parent : null;
  }
  const wanted = files.filter((file) => want.has(file.path) ||
    (file.sessionId && want.has(`pi-session:${file.sessionId}`)));
  const sessions = [];
  if (wanted.length) {
    const sdk = await sessionManager();
    for (const file of wanted) {
      try {
        const source = {header:await header(file.path), parentPath:file.parentPath,
          stats:{mtimeMs:file.modifiedAtUnixMs}};
        const manager = readSession(file.path, sdk);
        const history = projectPiDisplayHistory(manager, sdk.sessionEntryToContextMessages);
        const summary = inspectedSummary(file.path, source, manager, history);
        const current = await lstat(file.path, {bigint:true});
        if (file.revision !== revisionOf(current)) file.unstable = true;
        sessions.push(summary);
      } catch {
        // A disappearing or unreadable session must not hide its siblings.
        file.unstable = true;
      }
    }
  }
  process.stdout.write(JSON.stringify({ contractVersion: 3, files, sessions }));
}

async function inspectSession(path, source, sdk) {
  const manager = readSession(path, sdk);
  const history = projectPiDisplayHistory(manager, sdk.sessionEntryToContextMessages);
  const summary = source ? inspectedSummary(inspectPath, source, manager, history) : undefined;
  const context = manager.buildSessionContext();
  const {messages, executionRanges, retainedReplyIds} = piDisplaySnapshot(manager, history);
  const entries = piMetadataEntries(manager.getBranch());
  const virtualEntry = [...entries]
    .reverse()
    .find((entry) => entry.type === "custom" && entry.customType === "pi.virtual-model-state");
  process.stdout.write(JSON.stringify({
    name: manager.getSessionName() ?? null,
    cwd: manager.getCwd(),
    summary,
    revision: source?.revision,
    subAgents: await readSubagentMetadata(inspectPath, entries),
    messages, executionRanges, retainedReplyIds,
    model: context.model,
    thinkingLevel: context.thinkingLevel,
    virtualState: virtualEntry?.data ?? null,
  }));
}
