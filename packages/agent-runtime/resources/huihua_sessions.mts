import type { ContentBlock, RawRecord, SessionEvent, SessionRef, Timestamp } from "huihua";
import { deepseekProvider } from "huihua/providers/deepseek";
import { isAbsolute, join, relative, sep } from "node:path";
import { constants } from "node:fs";
import { request as httpRequest, type IncomingMessage } from "node:http";
import { lstat, open, readFile, realpath, stat } from "node:fs/promises";

class RequestError extends Error {
  declare readonly code: string;
  constructor(code: string) {
    super(code);
    this.code = code;
  }
}

type ToolBlock = {
  kind: "tool";
  toolID: string | null;
  title: string;
  state: "pending" | "running" | "completed" | "failed";
  output: string | null;
};

type Block = { kind: "text" | "reasoning" | "notice"; text: string } | ToolBlock;

type Usage = {
  inputTokens: number | null;
  outputTokens: number | null;
  cacheReadTokens: number | null;
  cacheWriteTokens: number | null;
  reasoningTokens: number | null;
};

type Message = {
  id: string;
  role: string;
  timestamp_unix_ms: number | null;
  blocks: Block[];
  turn_usage?: Usage;
};

type OpenTurn = {
  number: number;
  prompt: Message | null;
  ambiguous: boolean;
  replies: Map<string, Usage>;
};

type NativeUsageRecord = {
  type?: string;
  data?: { turn?: number; message?: { id?: string }; usage?: unknown };
};

function requiredString(value: unknown): string {
  if (typeof value !== "string" || !value.trim()) throw new RequestError("invalid_request");
  return value;
}
function timestamp(value: Timestamp | undefined) {
  if (!value) return null;
  const ms = value.format === "rfc3339" ? Date.parse(value.value) : value.value;
  return Number.isFinite(ms) ? ms : null;
}
function contentBlocks(content: readonly ContentBlock[]): Block[] {
  return content.map(block => block.type === "text"
    ? {kind:"text",text:block.data}
    : {kind:"notice",text:block.type === "image" ? "图片" : block.type === "file" ? "文件" : "结构化内容"});
}
function message(event: SessionEvent, nativePromptId: string | undefined): Message | null {
  const id = nativePromptId ?? `history:${event.sequence}:${event.type}`;
  switch (event.type) {
    case "user_message": return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"user",blocks:contentBlocks(event.data.content)};
    case "assistant_message": return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"assistant",blocks:contentBlocks(event.data.content)};
    case "reasoning": {
      const text = event.data.text ?? event.data.summary;
      return text ? {id,timestamp_unix_ms:timestamp(event.timestamp),role:"assistant",blocks:[{kind:"reasoning",text}]} : null;
    }
    case "tool_call": return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"tool",blocks:[{kind:"tool",toolID:event.data.callId ?? null,title:event.data.toolName,state:"pending",output:null}]};
    case "tool_result": return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"tool",blocks:[{kind:"tool",toolID:event.data.callId ?? null,title:event.data.toolName ?? "工具结果",state:event.data.isError ? "failed" : "completed",output:resultText(event.data.result)}]};
    case "error": {
      const details = typeof event.data.details === "string" ? event.data.details : event.data.details == null ? "" : JSON.stringify(event.data.details, null, 2);
      const text = [...new Set([event.data.message, details].filter(value => typeof value === "string" && value.trim()))].join("\n");
      return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"system",blocks:[{kind:"notice",text:text || "运行时记录了错误（未提供详情）"}]};
    }
    case "file_change": return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"tool",blocks:[{kind:"notice",text:`${event.data.operation}: ${event.data.path}`}]};
    case "command": return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"tool",blocks:[{kind:"notice",text:"运行时执行了命令"}]};
    case "permission_request": return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"system",blocks:[{kind:"notice",text:"历史权限请求"}]};
    case "subagent": return {id,timestamp_unix_ms:timestamp(event.timestamp),role:"system",blocks:[{kind:"notice",text:`${event.data.name ?? event.data.agentId}: ${event.data.kind}`}]};
    case "unknown": return null;
    case "system": case "usage": return null;
  }
}

function resultText(result: unknown): string | null {
  if (typeof result === "string") return result;
  if (Array.isArray(result)) return result.map(part => typeof part === "string" ? part : part?.text ?? (part?.type === "text" ? part.data : "")).filter(Boolean).join("\n");
  if (result && typeof result === "object" && "content" in result) return resultText(result.content);
  return result == null ? null : JSON.stringify(result);
}

function count(value: unknown): number | null {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null;
}

function requestUsage(usage: unknown): Usage {
  const value = usage as Record<string, unknown> | undefined;
  const output = count(value?.outputTokens);
  const input = count(value?.inputTokens);
  const read = count(value?.cacheReadTokens);
  const write = count(value?.cacheWriteTokens);
  const total = count(value?.totalTokens);
  const splitInput = input != null && read != null && write != null ? count(input + read + write) : null;
  return {
    inputTokens: splitInput ?? (total != null && output != null ? count(total - output) : null),
    outputTokens: output,
    cacheReadTokens: read,
    cacheWriteTokens: write,
    reasoningTokens: count(value?.reasoningTokens),
  };
}

function projectTurnUsage(records: readonly RawRecord[], prompts: Map<number, Message>) {
  const userMessageByAssistantId = new Map<string, string>();
  let turn: OpenTurn | null = null;
  for (const record of records) {
    const native = record.native as NativeUsageRecord | null;
    const data = native?.data;
    if (native?.type === "turn/start" && typeof data?.turn === "number") {
      turn = {number:data.turn, prompt:null, ambiguous:false, replies:new Map()};
    } else if (turn && native?.type === "user/message") {
      const prompt = prompts.get(record.sequence);
      if (prompt) {
        turn.ambiguous ||= turn.prompt !== null;
        turn.prompt = prompt;
      }
    } else if (turn && native?.type === "assistant/message" && data?.turn === turn.number) {
      const id = data?.message?.id;
      if (typeof id === "string" && id) turn.replies.set(id, requestUsage(data?.usage));
      else turn.ambiguous = true;
    } else if (turn && native?.type === "turn/end" && data?.turn === turn.number) {
      if (turn.prompt && !turn.ambiguous && turn.replies.size > 0) {
        const [first, ...rest] = turn.replies.values();
        for (const key of Object.keys(first) as (keyof Usage)[]) {
          for (const reply of rest) {
            const a = first[key], b = reply[key];
            first[key] = a != null && b != null ? count(a + b) : null;
          }
        }
        if (Object.values(first).some(value => value !== null)) turn.prompt.turn_usage = first;
        for (const id of turn.replies.keys()) {
          userMessageByAssistantId.set(id, userMessageByAssistantId.has(id) ? "" : turn.prompt.id);
        }
      }
      turn = null;
    }
  }
  return Object.fromEntries(userMessageByAssistantId);
}

async function readUsageTail(ref: SessionRef, limit: unknown) {
  if (typeof limit !== "number" || !Number.isSafeInteger(limit) || limit < 1 || limit > 8 * 1024 * 1024) {
    throw new RequestError("invalid_tail_limit");
  }
  if (ref.source.format !== "jsonl") return null;
  const file = await open(ref.source.path, "r");
  try {
    const offset = Math.max(0, (await file.stat()).size - limit);
    const boundary = Number(offset !== 0);
    const tail = Buffer.alloc(limit + boundary);
    const { bytesRead } = await file.read(tail, 0, tail.length, offset - boundary);
    let jsonl = tail.subarray(0, bytesRead);
    if (offset) {
      const lineEnd = jsonl.indexOf(10);
      if (lineEnd < 0) return null;
      const header = Buffer.alloc(64 * 1024);
      const head = await file.read(header, 0, header.length, 0);
      const headerEnd = header.indexOf(10);
      if (headerEnd < 0 || headerEnd >= head.bytesRead) return null;
      jsonl = Buffer.concat([header.subarray(0, headerEnd + 1), jsonl.subarray(lineEnd + 1)]);
    }
    jsonl = jsonl.subarray(0, jsonl.lastIndexOf(10) + 1);
    return deepseekProvider.parse({jsonl, source:ref.source.path, id:ref.id});
  } finally {
    await file.close();
  }
}

async function workspacePins(home: string) {
  const data = JSON.parse(await readFile(join(home, "storages", "workspace.json"), "utf8"));
  const pins = data?.global?.pinnedSessionIds;
  if (data?.unit?.name !== "workspace" || data.unit.version !== 2 ||
      !Array.isArray(pins) || !pins.every(id => typeof id === "string")) {
    throw new RequestError("invalid_workspace");
  }
  return new Set<string>(pins);
}

// Never send the launch token or cookie through an environment proxy. A
// one-shot HTTP request does not follow the login redirect.
function localRequest(url: URL, signal: AbortSignal, post?: { cookie: string; body: string }) {
  return new Promise<IncomingMessage>((resolve, reject) => {
    const req = httpRequest(url, {
      agent: false, signal, method: post ? "POST" : "GET",
      headers: post ? {"content-type": "application/json", cookie: post.cookie} : {},
    }, resolve);
    req.on("error", reject);
    req.end(post?.body);
  });
}

// DSH owns the live workspace and persists it asynchronously. Never edit its
// storage behind its back. The launch URL stays on the runtime host.
async function setWorkspacePin(home: string, nativeId: string, pinned: boolean) {
  let submitted = false;
  try {
    const before = await workspacePins(home);
    if (before.has(nativeId) === pinned) return false;
    const file = await open(join(home, "velune-web-url"), constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
    let url: URL;
    try {
      const info = await file.stat();
      if (!info.isFile() || info.size > 4096 || info.uid !== process.getuid?.() || (info.mode & 0o077)) {
        throw new RequestError("invalid_web_url");
      }
      url = new URL((await file.readFile("utf8")).trim());
    } finally {
      await file.close();
    }
    if (url.protocol !== "http:" || url.hostname !== "127.0.0.1" || !url.port ||
        url.username || url.password || url.pathname !== "/" || !url.searchParams.get("token")) {
      throw new RequestError("invalid_web_url");
    }
    const signal = AbortSignal.timeout(5000);
    const login = await localRequest(url, signal);
    const cookie = login.headers["set-cookie"]?.[0]?.split(";")[0];
    login.resume();
    if (login.statusCode !== 303 || !cookie) throw new RequestError("web_login");
    const rpcId = crypto.randomUUID();
    const method = pinned ? "workspace/pinSession" : "workspace/unpinSession";
    submitted = true;
    const response = await localRequest(new URL("/api/" + method, url), signal, {
      cookie,
      body:JSON.stringify({type:"client-request", rpcId, method, payload:{args:{request:{sessionId:nativeId}}}}),
    });
    let payload = "";
    for await (const chunk of response.setEncoding("utf8")) {
      payload += chunk;
      if (payload.length > 1024 * 1024) throw new RequestError("invalid_reply");
    }
    const reply = JSON.parse(payload);
    const pins = reply?.result?.value?.pinnedSessionIds;
    if (response.statusCode !== 200 || reply?.type !== "server-response" || reply.rpcId !== rpcId ||
        reply.result?.ok !== true || !Array.isArray(pins) || pins.includes(nativeId) !== pinned ||
        (await workspacePins(home)).has(nativeId) !== pinned) {
      throw new RequestError("pin_unconfirmed");
    }
    return true;
  } catch {
    // Never expose a launch URL, cookie or HTTP error in bridge diagnostics.
    throw new RequestError(submitted ? "pin_unconfirmed" : "workspace_pin_failed");
  }
}

async function main() {
  let input = "";
  for await (const chunk of process.stdin) input += chunk;
  const request: Record<string, unknown> = JSON.parse(input);
  const providerId = requiredString(request.provider);
  const provider = providerId === "deepseek" ? deepseekProvider : null;
  if (!provider) throw new RequestError("unsupported_provider");
  const home = requiredString(request.home);
  if (!isAbsolute(home) || !Array.isArray(request.roots) || request.roots.length === 0) throw new RequestError("invalid_history_roots");
  const roots = request.roots.map(requiredString);
  if (roots.some(root => !isAbsolute(root))) throw new RequestError("invalid_history_roots");
  let scanRoots = roots;
  if (request.operation === "summaries" && request.paths && typeof request.paths === "object") {
    const indexed = Object.values(request.paths).map(requiredString);
    if (indexed.length) {
      const base = await realpath(roots[0]);
      scanRoots = [];
      for (const path of indexed) {
        const subpath = relative(roots[0], path);
        if (!subpath || isAbsolute(subpath) || subpath.split(sep)[0] === ".." || join(roots[0], subpath) !== path) continue;
        if (await realpath(path).catch(() => null) === join(base, subpath)) scanRoots.push(path);
      }
    }
  }
  const refs = (await provider.scan({homeDir:home,roots:{[provider.id]:scanRoots}}))
    .filter(ref => ref.metadata.id_origin === "native");
  const revision = async (ref: SessionRef) => {
    const info = await stat(ref.source.path, {bigint:true});
    return {revision:[info.dev,info.ino,info.size,info.mtimeNs,info.ctimeNs].join(":"),modifiedAtUnixMs:Number(info.mtimeMs)};
  };
  if (request.operation === "index") {
    const pins = await workspacePins(home).catch(() => new Set<string>());
    const configured = await lstat(join(home, "velune-web-url")).then(() => true, () => false);
    const entries = [];
    const seen = new Set<string>();
    for (const ref of refs) {
      if (seen.has(ref.id)) throw new RequestError("ambiguous_session");
      seen.add(ref.id);
      const file = await revision(ref).catch(() => null);
      if (file) entries.push({nativeId:ref.id,nativePin:pins.has(ref.id) || (configured ? false : undefined),path:ref.source.path,...file,createdAtUnixMs:timestamp(ref.createdAt),cwd:ref.workspace?.path ?? null});
    }
    return {contractVersion:1,entries};
  }
  const summary = (ref: SessionRef, events: readonly SessionEvent[] = []) => {
    const name = ref.title?.trim();
    const first = events.find(event => event.type === "user_message");
    const firstText = first?.type === "user_message" ? first.data.content.filter(block=>block.type === "text").map(block=>block.data).join(" ") : "";
    const createdAtUnixMs = timestamp(ref.createdAt);
    return {nativeId:ref.id,title:name ? {source:"native",text:name} : firstText.trim() ? {source:"firstMessage",text:[...firstText.trim().replace(/\s+/g," ")].slice(0,80).join("")} : {source:"untitled"},updatedAtUnixMs:timestamp(ref.updatedAt),createdAtUnixMs,cwd:ref.workspace?.path ?? null};
  };
  if (request.operation === "summaries") {
    const wanted = new Set((request.nativeIds as string[]).map(requiredString));
    const sessions = [];
    const observations: Record<string, {revision:string}> = Object.create(null);
    const failures = [];
    for (const ref of refs) {
      if (!wanted.has(ref.id)) continue;
      try {
        const before = await revision(ref);
        // Retain only summary facts, never a snapshot of records, tools and messages.
        const session = {...ref};
        const first: SessionEvent[] = [];
        const reader = await provider.open(ref);
        for await (const frame of reader.stream()) {
          if (frame.type === "metadata") Object.assign(session, frame.patch);
          if (frame.type === "event" && !first.length && frame.event.type === "user_message") first.push(frame.event);
        }
        if (session.id !== ref.id) throw new RequestError("ambiguous_session");
        const stable = before.revision === (await revision(ref)).revision;
        sessions.push(summary(session,first));
        if (stable) observations[ref.id] = {revision:before.revision};
      } catch (error) {
        failures.push({code:"provider_read",detail:error instanceof Error ? `${error.name}: ${error.message}\n${error.stack ?? ""}` : String(error)});
      }
    }
    return {contractVersion:1,sessions,failures,observations};
  }
  if (!["read", "locate", "turn_usage", "set_pin"].includes(String(request.operation))) throw new RequestError("unsupported_operation");
  const nativeId = requiredString(request.nativeId);
  const matches = refs.filter(ref => ref.id === nativeId);
  if (matches.length !== 1) throw new RequestError(matches.length ? "ambiguous_session" : "session_not_found");
  if (request.operation === "set_pin") {
    if (typeof request.pinned !== "boolean") throw new RequestError("invalid_request");
    const changed = await setWorkspacePin(home, nativeId, request.pinned);
    return {contractVersion:1,nativeId,pinned:request.pinned,changed};
  }
  if (request.operation === "locate") return {contractVersion:1,path:matches[0].source.path};
  const before = await revision(matches[0]);
  if (request.knownRevision === before.revision) return {contractVersion:1,nativeId,unchanged:true};
  const readingUsage = request.operation === "turn_usage";
  const session = readingUsage ? await readUsageTail(matches[0], request.tailBytes) : await provider.read(matches[0]);
  if (!session) return {contractVersion:1,nativeId,usage:null};
  const messages: Message[] = [];
  const tools = new Map<string, ToolBlock>();
  const prompts = new Map<number, Message>();
  const promptIds = new Map<number, string>();
  const seenPromptIds = new Set();
  const repeatedPromptIds = new Set();
  for (const record of session.records) {
    const native = record.native as { type?: string; data?: { id?: unknown } } | null;
    const id = native?.data?.id;
    if (native?.type !== "user/message" || typeof id !== "string" || !id) continue;
    if (seenPromptIds.has(id)) repeatedPromptIds.add(id);
    seenPromptIds.add(id);
    promptIds.set(record.sequence, id);
  }
  for (const event of session.events) {
    const promptId = event.type === "user_message" ? promptIds.get(event.record) : undefined;
    const projected = message(event, promptId && !repeatedPromptIds.has(promptId) ? `deepseek-user:${promptId}` : undefined);
    if (!projected) continue;
    if (event.type === "user_message") {
      const existing = prompts.get(event.record);
      if (existing) {
        existing.blocks.push(...projected.blocks);
        continue;
      }
      prompts.set(event.record, projected);
    }
    const tool = projected.blocks.find(block=>block.kind === "tool");
    if (tool?.kind === "tool" && tool.toolID) {
      const call = tools.get(tool.toolID);
      if (call) {
        if (event.type === "tool_result") { call.state = tool.state; call.output = tool.output; }
        continue;
      }
      tools.set(tool.toolID,tool);
    }
    messages.push(projected);
  }
  const codes = [...new Set(session.diagnostics.map(diagnostic => diagnostic.code))];
  if (codes.length) messages.push({id:"history:diagnostics",timestamp_unix_ms:null,role:"system",blocks:[{kind:"notice",text:`部分运行时记录未投影：${codes.join("、")}`}]});
  const userMessageByAssistantId = projectTurnUsage(session.records, prompts);
  if (readingUsage) {
    const promptId = userMessageByAssistantId[requiredString(request.anchorId)];
    const usage = messages.find(message => message.id === promptId)?.turn_usage ?? null;
    const userMessageId = promptId?.startsWith("deepseek-user:") ? promptId : null;
    return {contractVersion:1,nativeId,usage,userMessageId};
  }
  const overview = summary(session,session.events);
  const stable = before.revision === (await revision(matches[0])).revision;
  return {contractVersion:1,summary:overview,revision:stable ? before.revision : null,history:{...overview,messages:messages.map(message=>({...message,completed:true}))}};
}
try { process.stdout.write(JSON.stringify(await main())); }
catch (error) {
  const code = error instanceof RequestError ? error.code : "provider_read";
  const detail = error instanceof Error ? `${error.name}: ${error.message}\n${error.stack ?? ""}` : String(error);
  process.stdout.write(JSON.stringify({contractVersion:1,error:{code,detail}}));
}
