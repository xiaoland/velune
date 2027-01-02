import { readFileSync } from "node:fs";
import { randomUUID } from "node:crypto";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import installPiBackgroundWork from "./pi_background_work.mjs";
import { piContentVersion, piDisplaySnapshot, projectPiDisplayHistory } from "./pi_transcript.mjs";

const sdkPackageRoot = process.env.VELUNE_PI_SDK_PACKAGE_ROOT;
const sessionManagerSdk = sdkPackageRoot
  ? await import(pathToFileURL(join(sdkPackageRoot, "dist/core/session-manager.js")).href)
  : undefined;

const selectionPath = process.env.VELUNE_PI_SELECTION_FILE;

function selection() {
  if (!selectionPath) throw new Error("Velune Pi selection file is missing");
  const value = JSON.parse(readFileSync(selectionPath, "utf8"));
  if (!value.modelRecordKey || !value.physicalModelId) throw new Error("Velune Pi selection model is missing");
  return value;
}

export default function (pi) {
  installPiBackgroundWork(pi);
  const liveMessages = new WeakMap();
  let activeMessageIdentity;
  pi.on("message_start", (_event, ctx) => {
    activeMessageIdentity = `pi-live:${randomUUID()}`;
    ctx.ui.setStatus("velune.message-identity", activeMessageIdentity);
  });
  pi.on("message_end", (event) => {
    if (activeMessageIdentity) liveMessages.set(event.message, activeMessageIdentity);
    activeMessageIdentity = undefined;
  });
  pi.registerCommand("velune-projection-sync", {
    description: "Project current native session metadata",
    handler: (_args, ctx) => {
      const manager = ctx.sessionManager;
      if (!sessionManagerSdk?.sessionEntryToContextMessages) {
        throw new Error("Validated Pi SDK entry converter is unavailable");
      }
      const history = projectPiDisplayHistory(manager, sessionManagerSdk.sessionEntryToContextMessages);
      const snapshot = piDisplaySnapshot(manager, history, liveMessages);
      ctx.ui.setStatus("velune.session-metadata", JSON.stringify({
        sessionFile:manager.getSessionFile() ?? null, sessionId:manager.getSessionId(),
        cwd:manager.getCwd(), name:manager.getSessionName() ?? null,
        createdUnixMs:Date.parse(manager.getHeader()?.timestamp ?? ""), requestId:_args.trim(),
        snapshotVersion:1, contentVersion:piContentVersion(manager, history), ...snapshot, messageIds:snapshot.messages.map(message => message.id),
      }));
    },
  });
  pi.registerCommand("velune-rewind", {
    description: "Move the session leaf to before a user message",
    handler: async (args, ctx) => {
      const entryId = args.trim();
      let outcome;
      try {
        const entry = ctx.sessionManager.getEntry(entryId);
        if (entry?.type !== "message" || entry.message.role !== "user") throw new Error("not a user message");
        const branch = ctx.sessionManager.getBranch();
        const boundary = branch.findIndex(item => item.id === entryId);
        if (boundary < 0) throw new Error("user message is not on the active branch");
        const prefix = new Set(branch.slice(0, boundary).map(item => item.id));
        if (ctx.sessionManager.getLeafId() === entryId
            || branch.slice(boundary + 1).some(item => item.type === "context_edit" && prefix.has(item.targetId))) {
          outcome = {entryId, fallback:"Pi tree navigation cannot preserve this edit boundary",
            unmodified:true, reason:ctx.sessionManager.getLeafId() === entryId ? "user_leaf" : "prefix_context_edit"};
        } else {
          const result = await ctx.navigateTree(entryId, {summarize:false});
          if (result.cancelled) outcome = {error:"cancelled"};
          else if (ctx.sessionManager.getLeafId() !== entry.parentId) outcome = {error:"Pi did not move to the requested parent"};
          else outcome = {entryId};
        }
      } catch (error) {
        outcome = {error: error instanceof Error ? error.message : "rewind failed"};
      }
      ctx.ui.setStatus("velune.rewind", JSON.stringify(outcome));
    },
  });
  if (!selectionPath) return;
  let chosen = selection();
  const appendSelection = () => {
    pi.appendEntry("pi.virtual-model-state", {
      provider: "velune-gateway",
      modelId: chosen.physicalModelId,
      state: {
        modelRecordKey: chosen.modelRecordKey,
        physicalModelId: chosen.physicalModelId,
        modelId: chosen.physicalModelId,
        thinkingLevel: pi.getThinkingLevel(),
      },
    });
  };
  pi.registerCommand("velune-sync-selection", {
    description: "Persist the Velune physical model selection on this branch",
    handler: () => { chosen = selection(); appendSelection(); },
  });
  pi.on("model_select", (event) => {
    if (event.model?.provider === "velune" && event.model.id === "auto") appendSelection();
  });
  const catalog = JSON.parse(readFileSync(process.env.VELUNE_PI_MODELS_PATH, "utf8"));
  pi.registerProvider("velune-gateway", catalog.providers["velune-gateway"]);
  const physical = catalog.providers["velune-gateway"].models.find(model => model.id === chosen.physicalModelId);
  if (!physical) throw new Error("Velune Pi selected model is absent from its catalog");
  pi.registerVirtualModel({
    provider: "velune",
    id: "auto",
    name: "Velune Auto",
    contextWindow: physical.contextWindow,
    maxTokens: physical.maxTokens,
    thinkingLevels: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
    input: ["text", "image"],
    route(request, ctx) {
      const physicalModelId = chosen.physicalModelId;
      const model = ctx.modelRegistry.find("velune-gateway", physicalModelId);
      if (!model) throw new Error(`Velune gateway model is unavailable: ${physicalModelId}`);
      const thinkingLevel = request.thinkingLevel ?? "off";
      return {
        model,
        thinkingLevel,
        state: {
          provider: "velune-gateway",
          modelRecordKey: chosen.modelRecordKey,
          physicalModelId,
          modelId: physicalModelId,
          thinkingLevel,
        },
      };
    },
  });
}
