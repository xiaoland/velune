// Exercise the actual RPC bridge, journal reader and fork, with a loopback
// model. The next request tells us which inputs Pi actually consumed.
import assert from "node:assert/strict";
import {execFileSync, spawn} from "node:child_process";
import {on, once} from "node:events";
import {mkdir, mkdtemp, readFile, rm, writeFile} from "node:fs/promises";
import {createServer} from "node:http";
import {tmpdir} from "node:os";
import {isAbsolute, join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {test} from "node:test";

const cli = process.argv[2];
assert(cli && isAbsolute(cli), "Pass the absolute Pi CLI path");
const resources = resolve("packages/agent-runtime/resources");

function answer(response, text) {
  const tool = text === "tool";
  const delta = tool ? {role:"assistant",tool_calls:[{
    index:0,id:"read-note",type:"function",function:{name:"read",arguments:JSON.stringify({path:"note.txt"})},
  }]} : {role:"assistant",content:text};
  const chunk = (delta, finish_reason = null) => "data: " + JSON.stringify({
    id:"synthetic",object:"chat.completion.chunk",created:1,model:"alpha",
    choices:[{index:0,delta,finish_reason}],
  }) + "\n\n";
  response.writeHead(200, {"Content-Type":"text/event-stream"});
  response.end(chunk(delta) + chunk({}, tool ? "tool_calls" : "stop") + "data: [DONE]\n\n");
}

async function fixture(t) {
  const home = await mkdtemp(join(tmpdir(), "velune-pi-execution-"));
  const agent = join(home,"agent");
  const sessions = join(agent,"sessions");
  const server = createServer();
  t.after(async () => {
    server.close();
    server.closeAllConnections();
    await rm(home,{recursive:true,force:true});
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const requests = on(server,"request",{signal:t.signal});
  await mkdir(sessions,{recursive:true});
  await writeFile(join(home,"note.txt"),"from note");
  await writeFile(join(agent,"models.json"), JSON.stringify({providers:{synthetic:{
    baseUrl:`http://127.0.0.1:${server.address().port}/v1`,api:"openai-completions",apiKey:"synthetic",
    models:[{id:"alpha",name:"Synthetic",reasoning:false,input:["text"],contextWindow:100000,maxTokens:4096,
      cost:{input:0,output:0,cacheRead:0,cacheWrite:0}}],
  }}}));
  await writeFile(join(agent,"settings.json"),JSON.stringify({
    retry:{enabled:true,maxRetries:1,baseDelayMs:1000,maxDelayMs:8000},compaction:{enabled:false,keepRecentTokens:1},
  }));
  const options = {cwd:home,env:{PATH:process.env.PATH,HOME:home,TMPDIR:home,PI_CODING_AGENT_DIR:agent,
    PI_SKIP_VERSION_CHECK:"1",PI_TELEMETRY_DISABLED:"1",CI:"true"}};
  const args = ["--cli",cli,"--runtime-type","pi-1.0","--agent-dir",agent,"--session-dir",sessions];

  async function run(session, perform) {
    const child = spawn(process.execPath, [join(resources,"pi_rpc.mjs"),...args,
      "--extension",join(resources,"pi_virtual_model.mjs"),"--provider","synthetic","--model","alpha",
      ...(session ? ["--session",session] : [])], {...options,stdio:["pipe","pipe","inherit"]});
    const exited = once(child,"exit");
    const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
    const send = (type, message, fields = {}) => child.stdin.write(JSON.stringify({type,id:type,message,...fields})+"\n");
    async function wait(type, matches = () => true, success = true) {
      for (;;) {
        const line = await lines.next();
        assert(!line.done, `Pi exited before ${type}`);
        const event = JSON.parse(line.value);
        if (event.type === type && matches(event)) {
          if (type === "response") assert.equal(event.success, success, event.error);
          return event;
        }
        if (event.type === "response") assert(event.success, event.error);
      }
    }
    const timer = setTimeout(() => child.kill("SIGKILL"), 20000);
    try {
      const result = await perform({send,wait});
      child.stdin.end();
      assert.deepEqual(await exited,[0,null]);
      return result;
    } finally {
      clearTimeout(timer);
      if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
      await exited;
    }
  }

  async function request(expected) {
    const {value:[req,res]} = await requests.next();
    assert.equal(req.url,"/v1/chat/completions");
    let raw = "";
    for await (const chunk of req) raw += chunk;
    const actual = JSON.parse(raw).messages.filter(m => m.role !== "system").map(m => {
      if (m.tool_calls) {
        return [m.role, ...m.tool_calls.map(call =>
          [call.id,call.function.name,JSON.parse(call.function.arguments)])];
      }
      const text = Array.isArray(m.content) ? m.content.map(b => b.text).join("") : m.content;
      return m.role === "tool" ? [m.role,m.tool_call_id,text] : [m.role,text];
    });
    if (expected) assert.deepEqual(actual, expected);
    return res;
  }

  function read(operation, source, input) {
    return JSON.parse(execFileSync(process.execPath,[join(resources,"pi_sessions.mjs"),...args,
      "--"+operation,source],{...options,timeout:15000,input:JSON.stringify(input)}));
  }
  return {run,request,read,server};
}

const a = ["user","A"], b = ["user","B"], c = ["user","C"];
const finalA = ["assistant","answer A"], finalB = ["assistant","answer B"];
const toolRound = [a, ["assistant",["read-note","read",{path:"note.txt"}]], ["tool","read-note","from note"], b];

// Keep the observed request and the expected fork prefix independent of the
// adapter's own grouping. In the second case B belongs to the next execution.
const scenarios = [
  {
    name:"a tool round keeps B with A", reply:"tool", next:toolRound,
    reasons:["stop"], purposes:[undefined,"steer"], prefix:[...toolRound,finalB],
  },
  {
    name:"a final reply closes A before B", reply:"answer A", next:[a,finalA,b],
    reasons:["stop","stop"], purposes:[undefined,undefined], prefix:[a,finalA],
  },
  {
    name:"B joins A during retry backoff", retry:"steer", next:[a,b],
    reasons:["stop"], purposes:[undefined,"steer"], prefix:[a,b,finalB],
  },
  {
    name:"cancelling a retry preserves A without leaking the failed attempt", retry:"abort",
    reasons:["aborted"], purposes:[undefined], prefix:[a],
  },
];

for (const scenario of scenarios) {
  test(scenario.name, {timeout:45000}, async t => {
    const {run,request,read} = await fixture(t);
    const live = await run(null, async ({send,wait}) => {
      send("prompt","A");
      const first = await request([a]);
      if (scenario.retry) {
        first.writeHead(500,{"Content-Type":"application/json"});
        first.end(JSON.stringify({error:{message:"synthetic error",type:"invalid_request_error"}}));
        await wait("auto_retry_start");
        if (scenario.retry === "abort") send("abort");
        else send("steer","B");
      } else {
        // Hold A's response until B is queued. Only the stop reason differs.
        send("steer","B");
        await wait("response", e => e.command === "steer");
        answer(first,scenario.reply);
      }
      if (scenario.next) answer(await request(scenario.next),"answer B");
      await wait("agent_settled");
      send("prompt","/velune-projection-sync check");
      const metadata = await wait("extension_ui_request", e => e.statusKey === "velune.session-metadata");
      return JSON.parse(metadata.statusText);
    });

    const source = live.sessionFile;
    const original = await readFile(source);
    const cold = read("inspect-session", source);
    for (const key of ["messages","executionRanges","retainedReplyIds"]) {
      assert.deepEqual(cold[key], live[key], key);
    }
    const groups = cold.executionRanges.filter(r => r.kind === "UserTurn");
    assert.deepEqual(groups.map(g => g.reason), scenario.reasons);
    const inputs = read("export-context",source).messages.filter(m => m.source_message_id);
    assert.deepEqual(inputs.map(m => m.purpose), scenario.purposes);
    const fork = input => read("fork-session",source,{
      position:"turn",entryId:input.source_message_id,throughEntryId:groups[0].through,
    });
    const journal = original.toString("utf8").trim().split("\n").map(line => JSON.parse(line));
    const userEntries = journal.filter(e => e.type === "message" && e.message.role === "user");
    assert.deepEqual(inputs.map(m => m.source_message_id), userEntries.map(e => e.id));
    const shared = scenario.purposes.includes("steer");
    if (shared) assert.equal(fork(inputs[0]).code,"fork_rejected");
    const target = fork(shared ? inputs[1] : inputs[0]);
    assert(target.path, target.error);
    await run(target.path,async ({send,wait}) => {
      send("prompt","C");
      answer(await request([...scenario.prefix,c]), "answer C");
      await wait("agent_settled");
    });
    assert.deepEqual(await readFile(source), original);
  });
}

test("manual compaction confirms its own native entry", {timeout:45000}, async t => {
  const {run,read,server} = await fixture(t);
  const {live,operations} = await run(null, async ({send,wait}) => {
    const operations = [];
    const prompt = async text => {
      server.once("request",(req,res) => {req.resume(); answer(res,"answer "+text);});
      send("prompt",text);
      await wait("agent_settled");
    };
    async function compact(mode) {
      const respond = (req,res) => {
        req.resume();
        if (mode === "cancelled") send("abort");
        else answer(res,"same summary");
      };
      server.on("request",respond);
      try {
        send("compact");
        const start = await wait("compaction_start");
        const end = await wait("compaction_end");
        assert.equal(Boolean(end.result),mode === "success",JSON.stringify(end));
        assert.equal(Boolean(end.aborted),mode === "cancelled");
        await wait("response", e => e.command === "compact", mode === "success");
        operations.push({start,end});
      } finally {
        server.off("request",respond);
      }
    }
    await prompt("first input");
    await prompt("second input");
    await compact("success");
    await prompt("third input");
    await prompt("fourth input");
    await compact("success");
    await compact("failed");
    await prompt("fifth input");
    await prompt("sixth input");
    await compact("cancelled");
    send("prompt","/velune-projection-sync check");
    const metadata = await wait("extension_ui_request", e => e.statusKey === "velune.session-metadata");
    return {live:JSON.parse(metadata.statusText),operations};
  });
  const cold = read("inspect-session",live.sessionFile);
  const checkpoints = cold.messages.filter(m => ["compactionSummary","compactionStatus"].includes(m.role));
  assert.equal(checkpoints.length,4);
  assert.equal(checkpoints[0].summary,checkpoints[1].summary,"same summary fixture");
  assert.equal(checkpoints[2].status,"failed");
  assert.match(checkpoints[2].errorMessage,/Already compacted/);
  assert.equal(checkpoints[3].status,"cancelled");
  assert.deepEqual(live.messages,cold.messages);
  assert.deepEqual(live.executionRanges,cold.executionRanges);
  assert.deepEqual(cold.executionRanges.filter(r => r.kind === "ContextMaintenance").map(r => r.reason),
    ["stop","stop","error","aborted"]);
  assert.equal(new Set(operations.map(({start}) => start.veluneCompactionId)).size,4);
  const reopened = await run(live.sessionFile, async ({send,wait}) => {
    send("prompt","/velune-projection-sync reopen");
    const metadata = await wait("extension_ui_request", e => e.statusKey === "velune.session-metadata");
    return JSON.parse(metadata.statusText);
  });
  assert.deepEqual(reopened.messages,cold.messages);
  assert.deepEqual(reopened.executionRanges,cold.executionRanges);
  for (const [i,{start,end}] of operations.entries()) {
    const confirmation = live.identityConfirmations.find(c => c.currentId === checkpoints[i].id);
    assert.ok(confirmation, "the live compaction operation must confirm the native checkpoint identity");
    assert.equal(confirmation.previousId,start.veluneCompactionId);
    assert.equal(end.veluneCompactionId,start.veluneCompactionId);
    assert.deepEqual(end.veluneCompactionMessage,checkpoints[i]);
  }
});

test("overflow compaction belongs to the retried execution", {timeout:45000}, async t => {
  const {run,request,read,server} = await fixture(t);
  const {live,start,end} = await run(null, async ({send,wait}) => {
    send("prompt","A");
    answer(await request([a]),"answer A");
    await wait("agent_settled");
    send("set_auto_compaction",undefined,{enabled:true});
    await wait("response", e => e.command === "set_auto_compaction");
    send("prompt","B");
    const failed = await request([a,finalA,b]);
    failed.writeHead(400,{"Content-Type":"application/json"});
    failed.end(JSON.stringify({error:{message:"maximum context length exceeded",type:"invalid_request_error",code:"context_length_exceeded"}}));
    const start = await wait("compaction_start");
    const respond = (req,res) => {req.resume(); answer(res,"same summary");};
    server.on("request",respond);
    const end = await wait("compaction_end");
    assert.equal(end.willRetry,true);
    await wait("agent_settled");
    server.off("request",respond);
    send("prompt","/velune-projection-sync check");
    const metadata = await wait("extension_ui_request", e => e.statusKey === "velune.session-metadata");
    return {live:JSON.parse(metadata.statusText),start,end};
  });
  const cold = read("inspect-session",live.sessionFile);
  assert.deepEqual(live.messages,cold.messages);
  assert.deepEqual(live.executionRanges,cold.executionRanges);
  const index = live.messages.findIndex(m => m.role === "compactionSummary");
  assert(index >= 0);
  assert.equal(live.executionRanges.filter(r => r.kind === "UserTurn").length,2);
  assert.equal(live.executionRanges.filter(r => r.kind === "ContextMaintenance").length,0);
  const execution = live.executionRanges.find(r => r.start <= index && index < r.end);
  assert.equal(execution.kind,"UserTurn");
  assert.equal(execution.reason,"stop");
  assert.deepEqual(live.messages[execution.start].content,[{type:"text",text:"B"}]);
  assert.equal(end.veluneCompactionInExecution,true);
  assert.deepEqual(live.identityConfirmations.find(c => c.currentId === live.messages[index].id),
    {previousId:start.veluneCompactionId,currentId:live.messages[index].id});
});
