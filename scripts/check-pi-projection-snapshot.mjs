import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {mkdtemp, readFile, rm} from "node:fs/promises";
import {tmpdir} from "node:os";
import {isAbsolute, join} from "node:path";
import {pathToFileURL} from "node:url";
import {resolvePiSdk} from "../packages/agent-runtime/resources/pi_sdk.mjs";

const cli = process.argv[2];
assert(cli && isAbsolute(cli), "Pass the absolute Pi CLI path");
const installation = resolvePiSdk({binary:cli,runtimeTypeId:"pi-1.0"});
process.env.VELUNE_PI_SDK_PACKAGE_ROOT = installation.packageDirectory;
delete process.env.VELUNE_PI_SELECTION_FILE;
const sdk = await installation.importModule("dist/core/session-manager.js");
const {SessionManager} = sdk;
const temp = await mkdtemp(join(tmpdir(), "velune-pi-display-history-"));
process.env.PI_CODING_AGENT_DIR = temp;
const stage = join(temp, "staged-resources");
const moduleUrl = pathToFileURL(join(stage,"pi_virtual_model.mjs"));
try {
  execFileSync("python3", ["scripts/build-support.py", "stage-runtime-scripts", stage]);
  const {projectPiDisplayHistory} = await import(pathToFileURL(join(stage, "pi_transcript.mjs")).href);
  const legacy = SessionManager.inMemory(temp);
  legacy.appendMessage({role:"user", content:"legacy input"});
  legacy.appendMessage({role:"assistant", content:[], stopReason:"error"});
  legacy.appendMessage({role:"assistant", content:[], provider:"synthetic", model:"legacy-model"});
  const legacySettings = projectPiDisplayHistory(legacy, sdk.sessionEntryToContextMessages).messages[0].turnSettings;
  assert.deepEqual(legacySettings.model, {provider:"synthetic", modelId:"legacy-model"});
  assert.equal(legacySettings.effort, undefined);

  const manager = SessionManager.create(temp, join(temp, "sessions"));
  manager.appendModelChange("synthetic", "first-model");
  manager.appendThinkingLevelChange("medium");
  manager.appendThinkingLevelChange("high");
  manager.appendMessage({role:"user",content:"synthetic history before checkpoint",timestamp:Date.now()});
  const deleted = manager.appendMessage({role:"user",content:"synthetic deleted prompt",timestamp:Date.now()});
  const liveUser = {role:"user",content:"synthetic retained prompt",timestamp:Date.now()};
  const kept = manager.appendMessage(liveUser);
  const assistant = manager.appendMessage({role:"assistant",content:[{type:"text",text:"original answer"}],
    api:"openai-completions",provider:"synthetic",model:"synthetic",usage:{input:0,output:0,cacheRead:0,cacheWrite:0,totalTokens:0,
      cost:{input:0,output:0,cacheRead:0,cacheWrite:0,total:0}},stopReason:"stop",timestamp:Date.now()});
  const branchSummary = manager.branchWithSummary(assistant,"synthetic branch summary");
  manager.appendMessage({role:"system",content:"synthetic system checkpoint",timestamp:Date.now()});
  const compaction = manager.appendCompaction("synthetic compaction summary",kept,12);
  manager.appendContextEdit(deleted,null);
  manager.appendContextEdit(assistant,{content:"superseded replacement"});
  manager.appendContextEdit(assistant,{content:"edited answer"});
  manager.appendModelChange("synthetic", "second-model");
  manager.appendThinkingLevelChange("off");
  const active = manager.appendMessage({role:"user",content:"active branch continuation",timestamp:Date.now()});
  manager.appendModelChange("synthetic", "discarded-model");
  manager.appendThinkingLevelChange("low");
  manager.appendMessage({role:"user",content:"discarded future must stay hidden",timestamp:Date.now()});
  manager.branch(active);
  manager.appendSessionInfo("synthetic");

  const modelContext = manager.buildSessionContext().messages;

  const statuses = [], handlers = new Map(), eventHandlers = new Map();
  const install = (await import(moduleUrl.href)).default;
  install({
    on(name, handler) { eventHandlers.set(name,[...(eventHandlers.get(name) ?? []),handler]); },
    registerCommand(name, command) { handlers.set(name,command); },
    events:{on(){return () => {};},emit(){}},
  });
  const ctx = {sessionManager:manager,ui:{setStatus(key,text){statuses.push({key,text});}}};
  eventHandlers.get("message_start").at(-1)({message:liveUser},ctx);
  const liveId = statuses.at(-1).text;
  eventHandlers.get("message_end").at(-1)({message:liveUser},ctx);
  handlers.get("velune-projection-sync").handler("synthetic",ctx);
  const live = JSON.parse(statuses.at(-1).text);

  const cold = JSON.parse(execFileSync(process.execPath,[
    join(stage,"pi_sessions.mjs"),"--inspect-session",manager.getSessionFile(),
    "--agent-dir",temp,"--runtime-type","pi-1.0","--cli",cli,
  ],{encoding:"utf8"}));
  assert.equal(live.snapshotVersion,1);
  assert.deepEqual(live.executionRanges, cold.executionRanges);
  assert.deepEqual(live.retainedReplyIds, cold.retainedReplyIds);
  assert.ok(live.messages.length > modelContext.length,
    `display history (${live.messages.length}) must retain pre-compaction branch messages (model context ${modelContext.length})`);
  assert.deepEqual(live.messages,cold.messages,"cold and live producers must share the same full display projection");
  const settings = cold.messages.filter(message => message.role === "user").map(message => message.turnSettings);
  assert.deepEqual(settings, [
    {effort:"high",model:{provider:"synthetic",modelId:"first-model"}},
    {effort:"high",model:{provider:"synthetic",modelId:"first-model"}},
    {effort:"off",model:{provider:"synthetic",modelId:"second-model"}},
  ], "each visible user retains its branch settings at the point of input");
  assert.ok(live.messages.every(message => message.id.startsWith(`pi:${manager.getSessionId()}:`)));
  assert.equal(live.messages.some(message => message.content === "synthetic deleted prompt"),false);
  assert.ok(live.messages.some(message => message.content === "synthetic history before checkpoint"));
  assert.equal(live.messages.some(message => JSON.stringify(message).includes("discarded future must stay hidden")),false);
  assert.ok(live.messages.some(message => JSON.stringify(message).includes("edited answer")));
  assert.equal(live.messages.some(message => JSON.stringify(message).includes("original answer")),false);
  assert.equal(live.messages.some(message => JSON.stringify(message).includes("superseded replacement")),false);
  assert.ok(live.messages.some(message => JSON.stringify(message).includes("synthetic branch summary")));
  assert.ok(live.messages.some(message => JSON.stringify(message).includes("synthetic compaction summary")));
  assert.ok(live.messages.some(message => message.id === `pi:${manager.getSessionId()}:${branchSummary}:0`));
  assert.ok(live.messages.some(message => message.id === `pi:${manager.getSessionId()}:${compaction}:1`));
  assert.deepEqual(live.identityConfirmations,[{previousId:liveId,currentId:`pi:${manager.getSessionId()}:${kept}:0`}]);
  assert.deepEqual(manager.buildSessionContext().messages,modelContext);
  const source = SessionManager.create(temp, join(temp,"sessions"));
  const append = (role, content, fields = {}) => source.appendMessage({role, content, timestamp:Date.now(), ...fields});
  const user = append("user", "initial");
  append("assistant", [{type:"toolCall",id:"call",name:"read",arguments:{}}], {stopReason:"length"});
  append("toolResult", [{type:"text",text:"body"}], {toolName:"read", toolCallId:"call", isError:false});
  const second = append("user", "same");
  const last = append("user", "same");
  const answer = append("assistant", [{type:"text", text:"final"}], {stopReason:"stop"});
  const through = source.appendCustomEntry("synthetic.metadata", {note:"hidden"});
  const removed = append("user", "deleted");
  append("assistant", [{type:"text",text:"independent"}], {stopReason:"stop"});
  source.appendContextEdit(removed, null);
  source.appendCompaction("later", second, 12);
  const path = source.getSessionFile();
  const original = await readFile(path);
  const run = (...args) => JSON.parse(execFileSync(process.execPath, [
    join(stage,"pi_sessions.mjs"),"--agent-dir",temp,"--runtime-type","pi-1.0","--cli",cli,...args,
  ],{encoding:"utf8",stdio:"pipe"}));
  const inspected = run("--inspect-session",path);
  const id = entry => `pi:${source.getSessionId()}:${entry}:0`;
  assert.deepEqual(inspected.executionRanges.map(group => group.kind), ["UserTurn","Independent","ContextMaintenance"]);
  assert.equal(inspected.executionRanges[0].through,through);
  const cut = (entry, end) => run("--export-context", path, "--through-turn-message-id",id(entry),"--through-entry-id",end);
  for (const [entry, end] of [[user,through],[second,through],[last,answer]]) {
    assert.throws(() => cut(entry,end), /last active input/);
  }
  const inputs = context => context.messages.filter(m => m.source_message_id).map(m => [m.source_message_id,m.purpose]);
  const selected = cut(last,through);
  assert.deepEqual(inputs(selected),[[user,undefined],[second,"steer"],[last,"steer"]]);
  assert.equal(selected.messages.at(-1).content[0].text, "final");
  assert.equal(selected.messages.filter(m => m.content[0].type === "tool_result").length, 1);
  assert.deepEqual(inputs(run("--export-context",path)), [[second,undefined],[last,"steer"]]);
  assert.deepEqual(await readFile(path), original);

  // A recovery checkpoint belongs to the interrupted execution. An unrelated
  // compaction after it cannot claim the reply or extend the fork boundary.
  const recovery = SessionManager.create(temp,join(temp,"sessions"));
  const question = recovery.appendMessage({role:"user", content:"question"});
  const failed = recovery.appendMessage({role:"assistant",content:[],stopReason:"error"});
  recovery.appendContextEdit(failed,null);
  const checkpoint = recovery.appendCompaction("automatic",question,123);
  recovery.appendCustomEntry("velune.execution-retry",{entryId:failed,compactionId:checkpoint});
  const success = recovery.appendMessage({role:"assistant",content:[{type:"text",text:"done"}],stopReason:"stop"});
  recovery.appendCompaction("manual",question,123);
  const recovered = run("--inspect-session", recovery.getSessionFile());
  assert.deepEqual(recovered.executionRanges.map(x => [x.kind,x.reason,x.through]),
    [["UserTurn","stop",success],["ContextMaintenance",undefined,undefined]]);

  const titles = SessionManager.create(temp,join(temp,"sessions"));
  const root = titles.appendModelChange("synthetic","first");
  titles.appendMessage({role:"user",content:"discarded future", timestamp:9000});
  titles.branch(root);
  const old = titles.appendMessage({role:"user",content:"deleted",timestamp:1000});
  const edited = titles.appendMessage({role:"user",content:"old title",timestamp:2000});
  titles.appendMessage({role:"assistant",content:[{type:"text",text:"answer"}],stopReason:"stop",timestamp:3000});
  titles.appendContextEdit(old,null);
  titles.appendContextEdit(edited,{content:"new title"});
  const titleFile = titles.getSessionFile();
  const before = await readFile(titleFile);
  const summary = run("--session-dir",join(temp,"sessions"),"--inspect-session",titleFile,"--with-summary").summary;
  const list = JSON.parse(execFileSync(process.execPath, [
    join(stage,"pi_sessions.mjs"),"--agent-dir",temp,"--runtime-type","pi-1.0","--cli",cli,
    "--session-dir",join(temp,"sessions"),
  ],{encoding:"utf8",input:JSON.stringify({want:[titleFile]})}));
  for (const head of [summary, list.sessions.find(s => s.path === titleFile)]) {
    assert.equal(head.firstMessage,"new title");
    assert.equal(head.modifiedUnixMs,3000);
  }
  assert.deepEqual(await readFile(titleFile),before);
  console.log("PASS staged Pi helpers: cold/live display history, edited branches, stable message IDs and preserved model context");
} finally {
  await rm(temp,{recursive:true,force:true});
  delete process.env.VELUNE_PI_SDK_PACKAGE_ROOT;
}
