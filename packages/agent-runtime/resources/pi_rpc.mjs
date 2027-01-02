import { readFileSync } from "node:fs";
import { dirname, isAbsolute, join } from "node:path";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { observePiCompactions } from "./pi_transcript.mjs";
import { resolvePiSdk } from "./pi_sdk.mjs";
import { attachBackgroundNotificationCancellation } from "./pi_background_work.mjs";
const args = process.argv.slice(2);
const value = (key) => { const index = args.indexOf(key); return index < 0 ? undefined : args[index + 1]; };
const fail = (message) => { throw new Error(message); };
async function childExtensionRegistration(resourceLoader) {
  for (const loaded of resourceLoader.getExtensions().extensions) {
    if (typeof loaded.resolvedPath !== "string" || !isAbsolute(loaded.resolvedPath)) continue;
    let directory = dirname(loaded.resolvedPath);
    for (;;) {
      let manifest;
      try { manifest = JSON.parse(readFileSync(join(directory, "package.json"), "utf8")); }
      catch (error) { if (error.code !== "ENOENT") break; }
      if (manifest) {
        if (manifest.name !== "pi-subagents") break;
        try {
          const require = createRequire(join(directory, "package.json"));
          const api = await import(pathToFileURL(require.resolve("pi-subagents/required-child-extensions")).href);
          if (typeof api.registerRequiredChildExtensions === "function") return api.registerRequiredChildExtensions;
        } catch {   }
        return undefined;
      }
      const parent = dirname(directory);
      if (parent === directory) break;
      directory = parent;
    }
  }
}
// Pi omits failed attempts from model context. Record only facts the remaining
// journal can't express, as custom entries (never custom *messages*).
function observeRecovery(session, isAborting) {
  const manager = session.sessionManager;
  let lastMessage;
  session.subscribe(event => {
    if (event.type === "message_end" && ["user", "assistant", "toolResult"].includes(event.message.role)) {
      lastMessage = event.message;
    }
    const retry = event.type === "auto_retry_start";
    const recovery = event.type === "compaction_end" && event.willRetry && event.result;
    const message = lastMessage;
    if (event.type === "agent_settled") {
      // Pi 1.0.x omits aborted. Normalize before the RPC subscriber runs.
      if (event.aborted === undefined && isAborting()) event.aborted = true;
      lastMessage = undefined;
    } else if (!retry && !recovery) return;
    if (!message || message.stopReason === "aborted" ||
        (!event.aborted && !["error", "length"].includes(message.stopReason))) return;

    const branch = manager.getBranch();
    const tail = branch.findLast(entry => entry.type === "message");
    if (tail?.message !== message) return;
    try {
      // Pi announces backoff *before* writing the edit that hides the attempt.
      // Steers queued during backoff are consumed by the same retry.
      if (retry) {
        manager.appendCustomEntry("velune.execution-retry", {entryId:tail.id});
        return;
      }
      const edit = branch.findLast(entry => entry.type === "context_edit" && entry.targetId === tail.id);
      if (!event.aborted && edit?.replacement !== null) return;
      if (recovery) {
        const compactionId = event.veluneCompactionEntryId;
        if (compactionId) manager.appendCustomEntry("velune.execution-retry", {
          entryId:tail.id, compactionId,
        });
      } else {
        manager.appendCustomEntry("velune.execution-settled", {
          entryId:tail.id, reason:event.aborted ? "aborted" : message.stopReason,
        });
      }
    } catch (error) {
      // A journal error must not swallow the native event for later subscribers.
      process.stderr.write(`Pi 无法记录重试结果：${error.message}\n`);
    }
  });
}

// RPC emits each dialog synchronously, but does not report when an
// extension withdraws it via AbortSignal. Pair only signal-bound requests
// with a scope, leaving request IDs and the actual responses to Pi.
function observeDialogSignals(session) {
  const bind = session.bindExtensions.bind(session);
  session.bindExtensions = bindings => {
    const ui = bindings.uiContext;
    if (!ui || bindings.mode !== "rpc") return bind(bindings);
    const wrapped = {...ui};
    for (const method of ["input", "select", "confirm"]) {
      wrapped[method] = (title, body, options) => {
        const signal = options?.signal;
        if (!signal || signal.aborted) return ui[method](title, body, options);
        const scope = crypto.randomUUID();
        ui.setStatus("velune.dialog-scope", scope);
        return ui[method](title, body, options).finally(() => ui.setStatus("velune.dialog-end", scope));
      };
    }
    return bind({...bindings, uiContext:wrapped});
  };
}

async function main() {
  const cli = value("--cli");
  if (!cli || !isAbsolute(cli)) fail("Pi CLI 必须是绝对路径");
  const installation = resolvePiSdk({binary:cli,runtimeTypeId:value("--runtime-type")});
  process.env.PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT = installation.packageDirectory;
  process.env.VELUNE_PI_SDK_PACKAGE_ROOT = installation.packageDirectory;
  if (args.includes("--validate")) return;
  const required = (key) => { const path = value(key); if (!path || !isAbsolute(path)) fail("Pi SDK 装配路径无效"); return path; };
  const agentDir = required("--agent-dir"), modelsPath = value("--models-path"), selectionFile = value("--selection-file"), extension = required("--extension");
  process.env.PI_CODING_AGENT_DIR = agentDir;
  if (selectionFile) process.env.VELUNE_PI_SELECTION_FILE = selectionFile;
  else delete process.env.VELUNE_PI_SELECTION_FILE;
  if (modelsPath) process.env.VELUNE_PI_MODELS_PATH = modelsPath;
  else delete process.env.VELUNE_PI_MODELS_PATH;
  const sdk = await installation.importSdk();
  const {sessionEntryToContextMessages} = await installation.importModule("dist/core/session-manager.js");
  const compactionReserves = new Map(Object.entries(JSON.parse(process.env.VELUNE_PI_COMPACTION_RESERVES ?? "{}")));
  delete process.env.VELUNE_PI_COMPACTION_RESERVES;
  const configuredReserve = model => model ? compactionReserves.get(`${model.provider}/${model.id}`) : undefined;
  const validateReserve = model => {
    const reserve = configuredReserve(model);
    const window = model?.contextWindow;
    if (reserve !== undefined && Number.isFinite(window) && window > 0 && reserve >= window) {
      fail(`Pi 自动压缩预留量 ${reserve} 必须小于所选模型的上下文窗口 ${window}`);
    }
  };
  const injectedMcp = JSON.parse(process.env.VELUNE_MCP_SERVERS ?? "{}");
  delete process.env.VELUNE_MCP_SERVERS;
  const manifestPath = value("--session-resources");
  const library = manifestPath ? JSON.parse(readFileSync(manifestPath, "utf8")) : undefined;
  const sessionPrompts = library?.prompts?.map(name => join(dirname(manifestPath), "prompts", name + ".md")) ?? [];
  const sessionSkills = library?.skills.map(name => join(dirname(manifestPath), "skills", name)) ?? [];
  for (const [name, server] of Object.entries(library?.servers ?? {})) {
    if (name === "velune_local" || Object.hasOwn(injectedMcp, name)) fail("会话 MCP 与内置服务重名");
    Object.defineProperty(injectedMcp, name, {value:server, enumerable:true});
  }
  const mcpNames = Object.keys(injectedMcp);
  const { resolveProjectTrusted } = await installation.importModule("dist/core/project-trust.js");
  const { createProjectTrustContext } = await installation.importModule("dist/cli/project-trust.js");
  const sourceModelsPath = join(agentDir,"models.json");
  const modelRuntime = await sdk.ModelRuntime.create({authPath:join(agentDir,"auth.json"),modelsPath:sourceModelsPath});
  const modelRuntimeError = modelRuntime.getError();
  if (modelRuntimeError) fail(`Pi 源模型目录无效（${sourceModelsPath}）：${modelRuntimeError}`);
  const gatewayCatalog = modelsPath ? JSON.parse(readFileSync(modelsPath,"utf8")) : {};
  for (const [providerId, provider] of Object.entries(gatewayCatalog.providers ?? {})) {
    modelRuntime.registerProvider(providerId, provider);
  }
  const sessionPath = value("--session"), sessionDir = value("--session-dir");
  const sessionManager = args.includes("--side")
    ? sdk.SessionManager.inMemory(process.cwd(), undefined, sessionPath ? sdk.parseSessionEntries(readFileSync(sessionPath, "utf8")) : undefined)
    : sessionPath ? sdk.SessionManager.open(sessionPath, sessionDir) : sdk.SessionManager.create(process.cwd(), sessionDir);
  const trustStore = new sdk.ProjectTrustStore(agentDir), trustByCwd = new Map();
  const factory = async ({cwd,agentDir,sessionManager,sessionStartEvent,projectTrustContext}) => {
    let registerChildExtensions;
    let childExtensions;
    const childExtensionHost = pi => {
      pi.on("session_start", (_event, ctx) => {
        childExtensions?.dispose(); childExtensions = undefined;
        if (!selectionFile) return;
        if (!registerChildExtensions) {
          ctx.ui.setStatus("velune.child-capabilities", JSON.stringify({requiredExtensions:"unavailable"}));
          return;
        }
        try {
          childExtensions = registerChildExtensions({sessionId:ctx.sessionManager.getSessionId(),
            extensions:[{id:"velune.virtual-model",path:extension}]});
          ctx.ui.setStatus("velune.child-capabilities", JSON.stringify({requiredExtensions:"supported"}));
        } catch (error) {
          ctx.ui.setStatus("velune.child-capabilities", JSON.stringify({requiredExtensions:"unavailable",
            detail:error instanceof Error ? error.message : "Required child extension registration failed"}));
        }
      });
      pi.on("session_shutdown", () => { childExtensions?.dispose(); childExtensions = undefined; });
    };
    const hasProjectResources = sdk.hasTrustRequiringProjectResources(cwd);
    const cached = trustByCwd.get(cwd);
    const shouldResolve = cached === undefined && hasProjectResources;
    const projectTrusted = shouldResolve ? false : (cached ?? (!hasProjectResources || trustStore.get(cwd) === true));
    const settingsManager = sdk.SettingsManager.create(cwd,agentDir,{projectTrusted});
    if (compactionReserves.size) {
      const reserveFor = settingsManager.getCompactionReserveTokens.bind(settingsManager);
      settingsManager.getCompactionReserveTokens = model => configuredReserve(model) ?? reserveFor(model);
    }
    const services = await sdk.createAgentSessionServices({cwd,agentDir,settingsManager,modelRuntime,
      resourceLoaderOptions:{
        additionalPromptTemplatePaths:sessionPrompts,
        additionalSkillPaths:sessionSkills,
        appendSystemPromptOverride:library?.instructions.length ? base => [...base, ...library.instructions] : undefined,
        additionalExtensionPaths:[extension],extensionFactories:[childExtensionHost,...(mcpNames.length ? [
        sdk.createMcpExtension(),
        pi => {
          for (const [name, config] of Object.entries(injectedMcp)) pi.registerMcpServer(name,{...config,exposure:"direct"});
        },
      ] : [])]},
      resourceLoaderReloadOptions:shouldResolve ? {resolveProjectTrust:async ({extensionsResult})=> {
        const trusted = await resolveProjectTrusted({cwd,trustStore,defaultProjectTrust:settingsManager.getDefaultProjectTrust(),extensionsResult,
          projectTrustContext:projectTrustContext ?? createProjectTrustContext({cwd,mode:"rpc",settingsManager,hasUI:false})});
        trustByCwd.set(cwd,trusted); return trusted;
      }} : undefined,
    });
    registerChildExtensions = selectionFile ? await childExtensionRegistration(services.resourceLoader) : undefined;
    const provider = value("--provider"), modelId = value("--model");
    const model = provider && modelId ? services.modelRuntime.getModel(provider,modelId) : undefined;
    if (provider && modelId && !model) fail("所选运行时模型未注册");
    validateReserve(model);
    const result = await sdk.createAgentSessionFromServices({services,sessionManager,model,thinkingLevel:"off",sessionStartEvent});
    const isAborting = attachBackgroundNotificationCancellation(result.session);
    observePiCompactions(result.session, sessionEntryToContextMessages);
    observeRecovery(result.session, isAborting);
    observeDialogSignals(result.session);
    if (result.session.model !== model) validateReserve(result.session.model);
    if (compactionReserves.size) {
      const setModel = result.session.setModel.bind(result.session);
      result.session.setModel = async (nextModel, options) => {
        validateReserve(nextModel);
        return setModel(nextModel, options);
      };
    }
    return {...result,services,diagnostics:services.diagnostics};
  };
  const host = await sdk.createAgentSessionRuntime(factory,{cwd:sessionManager.getCwd(),agentDir,sessionManager});
  await sdk.runRpcMode(host);
}
main().catch((error)=>{ process.stderr.write(`${error instanceof Error ? error.message : "Pi SDK 装配失败"}\n`); process.exitCode=1; });
