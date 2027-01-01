import { randomUUID } from "node:crypto";
import { openAsBlob } from "node:fs";
import { readFile } from "node:fs/promises";
import { basename, extname } from "node:path";
import { createInterface } from "node:readline";
import { createAuthedCohubClient } from "./cohub_auth.mjs";
import {
  cohubFileReferenceBlock,
  controlTurn,
  decodeCohubModelKey,
  formatCohubNativeId,
  LIVE_TURN_STATUSES as liveTurnStatuses,
  parseCohubNativeId,
  projectCohubError,
  projectContentBlocks,
  splitLiveTurns,
} from "./cohub_history.mjs";
import { LiveProjection } from "./cohub_live.mjs";

function sendFrame(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

function respondOk(id, data = null) {
  sendFrame({ type: "response", id, ok: true, data });
}

function respondErr(id, error, code = "rpc_failed") {
  const message = error instanceof Error ? error.message : String(error);
  const billing = error?.body?.billing;
  sendFrame({
    type: "response",
    id,
    ok: false,
    code,
    error: billing ? projectCohubError({ message, billing }).detail : message,
  });
}

function rejectedPrompt(error) {
  const status = error?.status;
  return Number.isInteger(status) && status >= 400 && status < 500 && status !== 408 && status !== 409;
}

function mimeTypeForPath(path) {
  switch (extname(path).toLowerCase()) {
    case ".png":
      return "image/png";
    case ".jpg":
    case ".jpeg":
      return "image/jpeg";
    case ".webp":
      return "image/webp";
    case ".gif":
      return "image/gif";
    default:
      return "application/octet-stream";
  }
}

const SPACE_MENTION_RE = /@\[((?:\\.|[^\]\n])+)\]\(cohub:\/\/spaces\/([0-9a-fA-F-]+)\)/g;

export function extractSpaceMentions(text) {
  if (typeof text !== "string" || !text.includes("@[")) return [];
  const mentions = [];
  const seen = new Set();
  for (const match of text.matchAll(SPACE_MENTION_RE)) {
    const spaceId = match[2];
    if (seen.has(spaceId)) continue;
    seen.add(spaceId);
    const label = match[1].replace(/\\(.)/g, "$1");
    mentions.push({
      uri: `cohub://spaces/${spaceId}`,
      href: `/spaces/${spaceId}`,
      type: "space",
      label,
      spaceId,
    });
  }
  return mentions;
}

export class LiveBridge extends LiveProjection {
  constructor(config, createClient = createAuthedCohubClient, emit = sendFrame) {
    super(config, createClient, emit);
  }

  async init(params) {
    const authed = await this.createClient(this.config);
    this.compactStream = params.streamUpdates === true;
    this.client = authed.client;

    let spaceId = params.spaceId || null;
    let sessionId = params.sessionId || null;
    if (params.nativeId) {
      const parsed = parseCohubNativeId(params.nativeId);
      spaceId = parsed.spaceId ?? spaceId;
      sessionId = parsed.sessionId;
    }

    if (sessionId && !spaceId) {
      const info = await this.client.user.getSession(sessionId);
      spaceId = info.session.spaceId;
      this.title = info.session.title ?? null;
    }
    if (!spaceId) {
      const home = await this.client.spaces.ensureHome();
      spaceId = home.id;
    }

    this.spaceId = spaceId;
    this.sessionId = sessionId;

    if (this.sessionId) {
      const seed = params.seed;
      if (seed) {
        this.title = seed.title ?? this.title;
        this.resumeBasis = seed;
        this.costBeforeRecent = seed.sessionCostMicroUsd ?? null;
        this.accountedCosts = new Map(Object.entries(seed.accountedCosts ?? {}));
        this.spaceRuntimeId = seed.spaceRuntimeId ?? null;
        this.headSequence = seed.headSequence ?? null;
        this.settledTurnIds = new Set(seed.settledTurnIds ?? []);
        this.seedHeadPending = true;
        for (const entry of seed.queuedMessages ?? []) {
          const id = entry.id.slice("cohub-queued:".length);
          this.queuedTurns.set(id, {
            id, status: "queued", userText: entry.text, meta: { clientMessageId: entry.submissionId },
            intent: entry.pendingSteer ? "steer" : undefined,
            attachments: entry.attachments,
          });
        }
        if (seed.activeTurnId) this.setCurrentTurn({ id: seed.activeTurnId, status: seed.activeTurnStatus ?? "running" });
        else if (seed.activeTurnStatus) {
          this.turnRunning = true;
          this.streamingTurnStatus = seed.activeTurnStatus;
        }
      } else {
        await this.reloadHistory();
      }
      this.subscribeSession();
    } else {
      this.headSequence = 0;
    }
    this.emitSnapshot();
    if (this.seedHeadPending && this.turnRunning && !this.historyRefresh) {
      this.reconcile();
    }
    return {
      spaceId: this.spaceId,
      sessionId: this.sessionId,
      nativeId: this.sessionId ? formatCohubNativeId(this.spaceId, this.sessionId) : null,
      title: this.title,
    };
  }

  subscribeSession() {
    if (this.unsubscribe) {
      this.unsubscribe();
      this.unsubscribe = null;
    }
    if (!this.client || !this.spaceId || !this.sessionId) return;
    const sessionClient = this.client.space(this.spaceId).session(this.sessionId);
    let opened = false;
    this.connectionOpen = false;
    const offConnection = this.client.onConnection(({ state }) => {
      this.connectionOpen = state === "open";
      if (!this.connectionOpen) return;
      if (opened || (this.seedHeadPending && !this.historyRefresh)) this.reconcile();
      else if (this.turnRunning) void this.pollTurn();
      else if (this.headSequence === null) this.reconcile();
      opened = true;
    });
    const offGeneration = sessionClient.subscribeGeneration({
      state: ({ state, intermediateMessages = [] }) => {
        if (!state.turnId || this.isSettled(state.turnId) || !["pending", "streaming"].includes(state.status)) return;
        const newTurn = this.streamingTurnId !== state.turnId;
        if (newTurn || this.streamingTurnStatus === "queued") {
          this.generationVersion++;
          this.activateTurn({ id: state.turnId, status: "running" });
        }
        this.streamingBlocks = [
          ...intermediateMessages.flatMap((message) => projectContentBlocks(message.content)),
          ...projectContentBlocks(state.contentBlocks, { running: true }),
        ];
        const firstChunk = this.emittedGenerationTurn !== state.turnId;
        this.emittedGenerationTurn = state.turnId;
        this.emitStreamUpdate(!firstChunk);
        if (newTurn) void this.pollTurn();
      },
      turnUpdated: ({ turn }) => {
        if (!turn.id) return;
        if (!turn.status && (turn.totalUsage || turn.finalUsage || turn.summary || turn.errorMessage ||
            turn.stopReason === "error")) {
          this.receiveTerminalTurn(turn);
        }
        if (!turn.status) {
          const known = this.streamingTurnId === turn.id ? this.streamingTurn : this.queuedTurns.get(turn.id);
          if (known) turn = { ...known, ...turn };
        }
        if (!turn.status) return;
        if (liveTurnStatuses.has(turn.status)) {
          const newTurn = this.streamingTurnId !== turn.id;
          this.receiveLiveTurn(turn);
          if (newTurn && this.streamingTurnId === turn.id && !this.streamingUserMessage) void this.pollTurn();
        } else {
          this.receiveTerminalTurn(turn);
        }
      },
      finalized: ({ turn }) => this.receiveTerminalTurn(turn, true),
      error: (event) => this.receiveGenerationError(event),
    }, { recover: true });
    const offQueueCreation = sessionClient.on?.("turn.created", ({ payload }) => {
      const turn = payload?.turn;
      if (turn?.id && turn.status === "queued") this.receiveLiveTurn(turn);
    });
    this.unsubscribe = () => {
      offQueueCreation?.();
      offGeneration();
      offConnection();
    };
  }

  async stageFiles(paths) {
    if (!this.client || !this.spaceId) throw new Error("Cohub 会话尚未初始化");
    const files = this.client.space(this.spaceId).files;
    const sources = await Promise.all(paths.map(async (path) => {
      const name = basename(path);
      const id = randomUUID();
      try {
        if (name.trim() !== name || /[<>:"/\\|?*`\x00-\x1f]/.test(name)) {
          throw new Error("文件名不能用作 Cohub 附件");
        }
        const blob = await openAsBlob(path, { type: "application/octet-stream" });
        return { blob, entry: { id, name, relativePath: `${id}/${name}`, size: blob.size, mimeType: blob.type } };
      } catch (error) {
        throw new Error(`无法读取附件「${name}」：${error.code ?? error.message}`);
      }
    }));

    const entries = sources.map(({ entry }) => entry);
    const plan = await files.createUpload({
      destination: { kind: "sandbox_tmp", ...(this.sessionId && { sessionId: this.sessionId }) },
      entries,
    });
    const uploads = new Map(plan.entries?.map((entry) => [entry.id, entry]));
    for (const { blob, entry } of sources) {
      const upload = uploads.get(entry.id);
      if (typeof upload?.uploadUrl !== "string") throw new Error(`Cohub 未提供「${entry.name}」的上传地址`);
      try {
        const response = await fetch(upload.uploadUrl, {
          method: "PUT", headers: upload.headers, body: blob, redirect: "error",
        });
        await response.body?.cancel();
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
      } catch (error) {
        throw new Error(`Cohub 附件「${entry.name}」上传失败：${error.message}`);
      }
    }
    const result = await files.completeUpload(plan.uploadId, { entries: entries.map(({ id }) => ({ id })) });
    if (result.ok !== true || result.uploaded?.length !== entries.length) {
      throw new Error("Cohub 未确认全部附件已落盘");
    }
    return entries.map(({ name, relativePath, size }) => {
      const file = result.uploaded.find((file) =>
        typeof file.path === "string" && file.path.endsWith(`/${relativePath}`) && file.size === size);
      if (!file) throw new Error(`Cohub 未确认附件「${name}」已落盘`);
      return { path: file.path, size };
    });
  }

  async buildContent(params) {
    const content = [];
    if (typeof params.text === "string" && params.text.length > 0) {
      const mentions = extractSpaceMentions(params.text);
      content.push(
        mentions.length > 0
          ? { type: "text", text: params.text, _meta: { mentions } }
          : { type: "text", text: params.text },
      );
    }
    if (params.stagedFiles?.length) content.push(cohubFileReferenceBlock(params.stagedFiles));
    if (Array.isArray(params.images)) {
      for (const img of params.images) {
        if (img.path) {
          const bytes = await readFile(img.path);
          const mimeType = img.mediaType || mimeTypeForPath(img.path);
          const uploaded = await this.client.publicAssets.uploadChatAttachment({
            spaceId: this.spaceId,
            sessionId: this.sessionId ?? undefined,
            file: new Blob([bytes], { type: mimeType }),
            mimeType,
            filename: `attachment${extname(img.path) || ".png"}`,
          });
          content.push({ type: "image", source: { type: "url", url: uploaded.publicUrl } });
        } else if (img.data) {
          content.push({
            type: "image",
            source: { type: "base64", media_type: img.mediaType || "image/png", data: img.data },
          });
        }
      }
    }
    return content;
  }

  currentModelKey() {
    const latest = this.baseMessages.findLast(({ role }) => role === "user");
    return latest ? (latest.turn_settings?.modelSelection?.native?.model_id ?? null) : (this.resumeBasis?.currentModelKey ?? null);
  }

  async submitPrompt(params, intent = "followup", onAccepted) {
    let content, decodedModel;
    try {
      if (!this.client || !this.spaceId) throw new Error("Cohub 会话尚未初始化");
      decodedModel = decodeCohubModelKey(params.model);
      if (params.model && !decodedModel) throw new Error("Cohub 模型标识无效");
      if (params.harness && decodedModel && decodedModel.harness !== params.harness) {
        throw new Error("所选模型不属于此代理");
      }
      if (params.expectedSpaceId && this.spaceId !== params.expectedSpaceId) {
        throw new Error(`Cohub 会话当前位于 Space「${this.spaceId}」，请求选择的是「${params.expectedSpaceId}」。请重新选择代理。`);
      }
      if (params.model && params.model === this.currentModelKey()) decodedModel = null;
      content = await this.buildContent(params);
      if (content.length === 0) throw new Error("发送内容不能为空");
      if (params.expectedRuntimeId) {
        const space = this.client.space(this.spaceId);
        const runtime = await space.getRuntime?.().catch(() => null);
        if (runtime?.runtimeId && runtime.runtimeId !== params.expectedRuntimeId) {
          throw new Error(`Cohub Space「${this.spaceId}」当前使用注册「${runtime.runtimeId}」，请求选择的是「${params.expectedRuntimeId}」。请重新选择代理。`);
        }
        if (runtime?.kind === "cloud" ||
            (Array.isArray(runtime?.capabilities?.harnesses) &&
              !runtime.capabilities.harnesses.includes(params.harness))) {
          throw new Error(`Cohub Space「${this.spaceId}」的注册「${params.expectedRuntimeId}」已不提供代理 ${params.harness}。请刷新目录并重新选择代理。`);
        }
        const modes = runtime?.capabilities?.approvalModes?.[params.harness];
        if (params.approvalMode && Array.isArray(modes) && !modes.includes(params.approvalMode)) {
          throw new Error(`Cohub Space「${this.spaceId}」未提供所选权限模式，请刷新目录并重新选择权限。`);
        }
      }
    } catch (error) {
      throw Object.assign(new Error(String(error)), { code: "prompt_not_sent" });
    }

    const harness = params.harness || decodedModel?.harness;
    const clientMessageId = params.clientMessageId ?? randomUUID();

    const payload = {
      sessionId: this.sessionId ?? undefined,
      content,
      clientMessageId,
      intent,
      source: params.source ?? undefined,
      ...(decodedModel?.modelId ? { model: decodedModel.modelId } : {}),
      ...(decodedModel?.provider ? { provider: decodedModel.provider } : {}),
      ...(params.effort ? { thinkingLevel: params.effort } : {}),
      ...(harness ? { harness } : {}),
      ...(params.approvalMode ? { approvalMode: params.approvalMode } : {}),
      ...(params.serviceTier ? { serviceTier: params.serviceTier } : {}),
    };

    let res;
    try {
      res = await this.client.space(this.spaceId).prompt(payload);
    } catch (error) {
      if (!rejectedPrompt(error)) throw error;
      const message = decodedModel
        ? `Cohub 拒绝了 Space「${this.spaceId}」的发送请求（代理 ${harness}，模型 ${decodedModel.provider}/${decodedModel.modelId}）。${error.message}。如果模型已变更，请刷新目录并重新选择模型。`
        : error.message;
      throw Object.assign(new Error(message, { cause: error }), { code: "prompt_not_sent", body: error.body });
    }
    const createdSessionId = res.session.id;
    const turn = res.turn;
    const turnId = turn.id;
    this.session = { ...res.session, spaceId: this.spaceId };
    this.title = res.session.title ?? this.title;
    const sessionId = createdSessionId || this.sessionId;
    const accepted = {
      spaceId: this.spaceId,
      sessionId,
      nativeId: sessionId ? formatCohubNativeId(this.spaceId, sessionId) : null,
      turnId,
      turnRunning: liveTurnStatuses.has(turn.status),
    };
    let projectionFailure = null;
    try {
      if (!this.settledTurnIds.has(turnId)) this.ownedTurnIds.add(turnId);
      if (createdSessionId && createdSessionId !== this.sessionId) {
        this.sessionId = createdSessionId;
        this.subscribeSession();
      }
      if (liveTurnStatuses.has(turn.status)) {
        const { head } = splitLiveTurns([turn], res.session);
        if (!this.streamingTurnId && head && head.id !== turnId && !this.isSettled(head.id)) {
          this.activateTurn(head);
        }
        this.receiveLiveTurn({
          ...turn, userContent: turn.userContent ?? content, userText: turn.userText ?? params.text,
          intent: turn.intent ?? intent,
          meta: { ...turn.meta, clientMessageId },
        });
      }
      if (!liveTurnStatuses.has(turn.status)) this.receiveTerminalTurn(turn, true);
      else if (!this.connectionOpen) void this.pollTurn();
    } catch (error) {
      projectionFailure = error;
    }
    onAccepted?.(accepted);
    if (projectionFailure) throw projectionFailure;
    return accepted;
  }

  async cancel(expectedTurnId) {
    if (this.seedHeadPending) {
      if (!this.historyRefresh) this.reconcile();
      await this.historyRefresh;
    }
    const turnId = this.streamingTurnId;
    if (expectedTurnId && (turnId !== expectedTurnId || !this.turnRunning || this.isSettled(turnId))) {
      throw Object.assign(new Error("The selected Cohub turn has ended or changed"), { code: "stop_target_changed" });
    }
    if (!turnId || !this.turnRunning || this.isSettled(turnId) ||
        this.streamingTurnStatus === "abort_requested") return { ok: true };
    const sessionClient = this.client.space(this.spaceId).session(this.sessionId);
    if (this.streamingTurnStatus === "queued") {
      try {
        await this.editQueuedTurn("cancel_turn", turnId);
        return { ok: true };
      } catch (error) {
        if (error.status !== 409) throw error;
        const { turn } = await sessionClient.turns.get(turnId);
        if (!liveTurnStatuses.has(turn.status)) {
          this.reconcile(turn, turn.id, null, true);
          return { ok: true };
        }
        if (turn.status === "queued") throw error;
      }
    }
    return this.abort(turnId);
  }

  async abort(turnId) {
    const sessionClient = this.client.space(this.spaceId).session(this.sessionId);
    await controlTurn(sessionClient, "abort", turnId);
    if (this.streamingTurnId === turnId && !this.isSettled(turnId)) {
      this.activateTurn({ id: turnId, status: "abort_requested" });
      this.emitStreamUpdate();
    }
    this.reconcile(null, turnId);
    return { ok: true };
  }

  async editQueuedTurn(operation, turnId) {
    const sessionClient = this.client.space(this.spaceId).session(this.sessionId);
    const result = await controlTurn(sessionClient, operation, turnId);
    for (const turn of [...(result?.affectedTurns ?? []), result?.turn].filter(Boolean)) {
      if (operation === "steer_turn" && turn.id === turnId && turn.status === "queued") {
        this.receiveLiveTurn({ ...turn, intent: "steer" });
      } else if (liveTurnStatuses.has(turn.status)) this.receiveLiveTurn(turn);
      else this.receiveTerminalTurn(turn, true);
    }
    return result;
  }

  async rename(title) {
    if (!this.client || !this.spaceId || !this.sessionId) {
      throw new Error("Cohub 会话尚未创建，无法重命名");
    }
    const res = await this.client.space(this.spaceId).session(this.sessionId).rename(title);
    this.title = res?.session?.title ?? title;
    this.emitStreamUpdate();
    return { title: this.title };
  }

  async replyInteraction(params) {
    const pending = this.pendingInteractions.find((item) => item.id === params.interactionId);
    if (!pending) {
      throw new Error("当前 Cohub 云端轮次没有待回复的审批交互");
    }
    throw new Error("此 Cohub 交互类型暂不支持回复");
  }

  async shutdown() {
    this.flushStreamUpdate();
    this.shuttingDown = true;
    if (this.unsubscribe) {
      this.unsubscribe();
      this.unsubscribe = null;
    }
    if (this.client?.disconnect) {
      await this.client.disconnect().catch(() => null);
    }
  }
}

async function main() {
  let bridge = null;
  const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
  for await (const line of rl) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    let cmd;
    try {
      cmd = JSON.parse(trimmed);
    } catch (error) {
      sendFrame({ type: "response", id: null, ok: false, code: "invalid_json", error: String(error) });
      continue;
    }
    const id = cmd.id ?? null;
    let promptAccepted = false;
    try {
      switch (cmd.type) {
        case "init": {
          bridge = new LiveBridge(cmd.config);
          respondOk(id, await bridge.init(cmd));
          break;
        }
        case "send":
        case "steer":
          if (!bridge) throw Object.assign(new Error("bridge not initialized"), { code: "prompt_not_sent" });
          await bridge.submitPrompt(cmd, cmd.type === "steer" ? "steer" : "followup", (data) => {
            respondOk(id, data);
            promptAccepted = true;
          });
          break;
        case "stage_files":
          if (!bridge) throw new Error("bridge not initialized");
          respondOk(id, await bridge.stageFiles(cmd.files));
          break;
        case "cancel":
          if (!bridge) throw new Error("bridge not initialized");
          respondOk(id, await bridge.cancel(cmd.turnId));
          break;
        case "abort":
          if (!bridge) throw new Error("bridge not initialized");
          respondOk(id, await bridge.abort(cmd.turnId));
          break;
        case "cancel_turn":
        case "steer_turn":
          if (!bridge) throw new Error("bridge not initialized");
          await bridge.editQueuedTurn(cmd.type, cmd.turnId);
          respondOk(id);
          break;
        case "rename":
          if (!bridge) throw new Error("bridge not initialized");
          respondOk(id, await bridge.rename(cmd.title));
          break;
        case "reply_interaction":
          if (!bridge) throw new Error("bridge not initialized");
          respondOk(id, await bridge.replyInteraction(cmd));
          break;
        case "shutdown":
          if (bridge) await bridge.shutdown();
          respondOk(id, { ok: true });
          rl.close();
          return;
        default:
          respondErr(id, `未知 Cohub RPC 命令: ${cmd.type}`, "unsupported_command");
      }
    } catch (error) {
      if (promptAccepted) throw error;
      respondErr(id, error, error?.code ?? "rpc_failed");
    }
  }
  if (bridge && !bridge.shuttingDown) {
    await bridge.shutdown();
  }
}

if (process.argv[1]?.endsWith("cohub_rpc.mjs")) {
  main().catch((error) => {
    process.stderr.write(`${error?.stack ?? error?.message ?? String(error)}\n`);
    process.exitCode = 1;
  });
}
