import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {mkdtemp, mkdir, rm, writeFile} from "node:fs/promises";
import {tmpdir} from "node:os";
import {isAbsolute, join, resolve} from "node:path";
import {createInterface} from "node:readline";

const cli = process.argv[2];
assert(cli && isAbsolute(cli), "Pass the absolute Pi CLI path");
const home = await mkdtemp(join(tmpdir(), "velune-pi-dialogs-"));
const agent = join(home,"agent");
const resources = resolve("packages/agent-runtime/resources");
try {
  await mkdir(join(agent,"extensions"),{recursive:true});
  await writeFile(join(agent,"extensions","questions.ts"), `export default function(pi) {
    pi.registerCommand("synthetic-questions", { handler: async (_, ctx) => {
      const controllers = [new AbortController(),new AbortController(),new AbortController()];
      const pending = controllers.map(c => ctx.ui.input("same","",{signal:c.signal}));
      controllers[1].abort();
      ctx.ui.setStatus("synthetic.answers",JSON.stringify(await Promise.all(pending)));
    }});
  }`);
  const child = spawn(process.execPath,[
    join(resources,"pi_rpc.mjs"),"--cli",cli,"--runtime-type","pi-1.0",
    "--agent-dir",agent,"--extension",join(resources,"pi_virtual_model.mjs"),
  ],{cwd:home,env:{PATH:process.env.PATH, HOME:home,USERPROFILE:home,TMPDIR:home,
    PI_CODING_AGENT_DIR:agent,PI_SKIP_VERSION_CHECK:"1",PI_TELEMETRY_DISABLED:"1"},stdio:["pipe","pipe","inherit"]});
  const exited = once(child,"exit");
  const timer = setTimeout(() => child.kill("SIGKILL"), 20000);
  try {
    const send = frame => child.stdin.write(JSON.stringify(frame)+"\n");
    const scopes = new Map(), ids = [];
    let scope, answers;
    send({type:"prompt",id:"ask",message:"/synthetic-questions"});
    for await (const line of createInterface({input:child.stdout})) {
      const event = JSON.parse(line);
      if (event.type === "response") assert.equal(event.success,true,event.error);
      if (event.statusKey === "velune.dialog-scope") scope = event.statusText;
      if (event.method === "input") {
        assert(scope && !scopes.has(scope));
        scopes.set(scope,event.id);
        ids.push(event.id);
        scope = undefined;
      }
      if (event.statusKey === "velune.dialog-end") {
        assert.equal(ids.length,3);
        if (scopes.size === 3) {
          assert.equal(scopes.get(event.statusText), ids[1]);
          for (const i of [2,0]) send({type:"extension_ui_response",id:ids[i],value:String(i)});
        }
        assert(scopes.delete(event.statusText));
      }
      if (event.statusKey === "synthetic.answers") {
        answers = JSON.parse(event.statusText);
        child.stdin.end();
      }
    }
    assert.deepEqual(await exited,[0,null]);
    assert.equal(scopes.size,0);
    assert.deepEqual(answers,["0",null,"2"]);
    console.log("PASS Pi SDK · independent withdrawal and out-of-order replies for identical questions");
  } finally {
    clearTimeout(timer);
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    await exited;
  }
} finally {
  await rm(home,{recursive:true,force:true});
}
