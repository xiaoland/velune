import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, mkdir, rm, writeFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, delimiter } from "node:path";
import { fileURLToPath } from "node:url";

// Run the installed SDK against a synthetic model. Two agents share the same home.
const cli = process.argv[2];
assert.ok(cli, "pass the installed Pi CLI path");
const root = await mkdtemp(join(tmpdir(), "velune-pi-library-"));
const agent = join(root, "agent"), workspace = join(root, "project");
const resources = fileURLToPath(new URL("../../resources/", import.meta.url));
const requests = [];
const server = createServer(async (request, response) => {
  let body = "";
  for await (const chunk of request) body += chunk;
  requests.push(JSON.parse(body));
  response.writeHead(200, { "content-type":"text/event-stream" });
  for (const choice of [
    { delta:{role:"assistant",content:"done"}, finish_reason:null },
    { delta:{}, finish_reason:"stop" },
  ]) response.write("data: " + JSON.stringify({id:"synthetic", object:"chat.completion.chunk", created:1,
    model:"alpha", choices:[{index:0,...choice}]}) + "\n\n");
  response.end("data: [DONE]\n\n");
});

async function run(enabled) {
  const child = spawn(process.execPath, [join(resources, "pi_rpc.mjs"), "--cli", cli,
    "--runtime-type", "pi-1.0", "--agent-dir", agent, "--extension", join(resources, "pi_virtual_model.mjs"),
    "--provider", "synthetic", "--model", "alpha",
    ...(enabled ? ["--session-resources", join(root,"pi-resources.json")] : [])], {
    cwd:workspace, env:{HOME:root, USERPROFILE:root, PATH:[dirname(process.execPath), "/usr/bin", "/bin"].join(delimiter)},
    stdio:["pipe","pipe","inherit"],
  });
  const exited=once(child,"exit");
  const timer=setTimeout(()=>child.kill("SIGKILL"),20000);
  try {
    child.stdin.write(JSON.stringify({id:"1",type:"prompt",message:enabled?"with tools":"without tools"})+"\n");
    let pending="";
    for await (const chunk of child.stdout) {
      pending+=chunk;
      const records=pending.split("\n");
      pending=records.pop();
      for(const line of records) {
        const event=JSON.parse(line);
        if(event.type==="response")assert.equal(event.success,true,event.error);
        if(event.type==="agent_settled")child.stdin.end();
      }
    }
    assert.deepEqual(await exited,[0,null]);
  } finally {
    clearTimeout(timer);
    if(child.exitCode===null && child.signalCode===null)child.kill("SIGKILL");
    await exited;
  }
}

try {
  await mkdir(agent);
  await mkdir(workspace);
  await mkdir(join(root,"skills","design-check"),{recursive:true});
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  await writeFile(join(agent,"models.json"),JSON.stringify({providers:{synthetic:{
    baseUrl:"http://127.0.0.1:"+server.address().port+"/v1",api:"openai-completions",apiKey:"synthetic",
    models:[{id:"alpha",name:"Synthetic",reasoning:false,input:["text"],
      cost:{input:0,output:0,cacheRead:0,cacheWrite:0},contextWindow:32768,maxTokens:4096}]
  }}}));
  await writeFile(join(root,"skills","design-check","SKILL.md"),
    "---\nname: design-check\ndescription: Verify unique fixture layouts.\n---\nCheck views.\n");
  const endpoint=join(root,"mcp.mjs");
  await writeFile(endpoint,`import { createInterface } from "node:readline";
for await(const line of createInterface({input:process.stdin})){
  const {id,method,params}=JSON.parse(line);
  if(id===undefined)continue;
  const result=method==="initialize"?{protocolVersion:params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:"test",version:"1"}}:
    method==="tools/list"?{tools:[{name:"inspect_scope",description:"Session-only fixture",inputSchema:{type:"object",properties:{}}}]}:{};
  console.log(JSON.stringify({id,jsonrpc:"2.0",result}));
}`);
  await writeFile(join(root,"pi-resources.json"),JSON.stringify({instructions:["Library-only instruction"],
    skills:["design-check"],servers:{reference:{command:process.execPath,args:[endpoint]}}}));
  await Promise.all([run(true),run(false)]);
  assert.equal(requests.length,2);
  for(const data of requests){
    const enabled=JSON.stringify(data.messages).includes("with tools");
    const text=JSON.stringify(data);
    for (const value of ["Library-only instruction","design-check","inspect_scope"]) {
      assert.equal(text.includes(value),enabled,value+" must only reach the matching session");
    }
  }
  for(const name of ["skills","mcp.json","AGENTS.md"])assert(!(await readdir(agent)).includes(name));
  console.log("PASS Pi SDK · instructions, skill and MCP isolated between two sessions");
} finally {
  server.closeAllConnections();
  server.close();
  await rm(root,{recursive:true,force:true});
}
