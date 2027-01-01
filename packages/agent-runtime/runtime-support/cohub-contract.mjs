import assert from "node:assert/strict";
import { readFile, realpath } from "node:fs/promises";
import { isAbsolute, join, relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [resources, sources] = process.argv.slice(2);
assert(resources && sources, "usage: cohub-contract.mjs <resources> <runtime-support-source>");
assert.equal(process.versions.node.split(".")[0], "24", "Cohub contract requires Node 24");

const readJson = async (path) => JSON.parse(await readFile(path, "utf8"));
const name = "@neta-art/cohub";
const lock = await readJson(join(sources, "package-lock.json"));
const dependency = lock.packages[`node_modules/${name}`];
assert(dependency, "E5 runtime-support lock has no bundled Cohub SDK");
assert.equal(lock.packages[""].dependencies[name], dependency.version, "E5 SDK pin must be exact");
const sdkDirectory = join(resources, "node_modules", name);
const manifest = await readJson(join(sdkDirectory, "package.json"));
assert.equal(manifest.name, name);
assert.equal(manifest.version, dependency.version, "E5 installed SDK version differs from lock");
assert.equal(manifest.license, "Apache-2.0");
for (const license of ["LICENSE", "NOTICE"]) {
  const original = await readFile(join(sdkDirectory, license), "utf8");
  assert(original.trim(), `E5 empty SDK ${license}`);
  assert.equal(await readFile(join(sources, "licenses", `cohub-${license}.txt`), "utf8"), original);
}
for (const peer of ["@napi-rs/canvas", "pixi.js", "@pixi/3d"]) {
  await assert.rejects(readFile(join(resources, "node_modules", peer, "package.json")), { code: "ENOENT" });
}

const sdkRoot = await realpath(sdkDirectory);
const entry = await realpath(resolve(sdkRoot, manifest.exports["."].import));
const entryRelative = relative(sdkRoot, entry);
assert(entryRelative && !entryRelative.startsWith("..") && !isAbsolute(entryRelative),
  "E5 SDK entry must be inside the bundled package");

function denyNetwork() { throw new Error("E5 contract probe attempted network or credentials"); }
globalThis.fetch = denyNetwork;
globalThis.WebSocket = class { constructor() { denyNetwork(); } };
const sdk = await import(pathToFileURL(entry).href);
const helper = await import(pathToFileURL(resolve(resources, "cohub_sdk.mjs")).href);
assert.equal(await helper.loadCohubSdk(), sdk, "E5 runtime helper must load the same staged entry");
const { createCohubClient, supportedThinkingLevels } = sdk;
assert.equal(typeof createCohubClient, "function", "E5 createCohubClient");
assert.equal(typeof supportedThinkingLevels, "function", "E5 supportedThinkingLevels");
const client = createCohubClient({
  baseUrl: "http://127.0.0.1:1",
  websocket: { url: "ws://127.0.0.1:1" },
  getAccessToken: denyNetwork,
});
const space = client.space("contract-space");
const session = space.session("contract-session");
let methodsChecked = 0;
for (const [object, methods] of [
  [client, ["space", "onConnection", "disconnect"]],
  [client.user, ["getMe", "getSession", "listSessions"]],
  [client.spaces, ["list", "getDefault", "getOwnedBySlug", "ensureHome"]],
  [client.references, ["query"]],
  [client.models, ["list"]],
  [space, ["session", "getRuntime", "prompt"]],
  [space.sessions, ["list"]],
  [space.files, ["createUpload", "completeUpload"]],
  [client.publicAssets, ["uploadChatAttachment"]],
  [session, ["get", "turn", "rename", "archive", "unarchive", "steerTurn", "cancelTurn", "abort", "subscribeGeneration", "on"]],
  [session.turns, ["get", "listPaginated"]],
  [session.turns.intermediate, ["get", "listToolCalls"]],
  [session.turn("contract-turn"), ["fork"]],
]) {
  for (const method of methods) {
    assert.equal(typeof object?.[method], "function", `E5 SDK method ${method}`);
    methodsChecked += 1;
  }
}

const writes = [];
const mockClient = createCohubClient({
  baseUrl: "http://127.0.0.1:1",
  getAccessToken: async () => "synthetic-account",
  fetch: async (url, init) => {
    const headers = new Headers(init.headers);
    assert.equal(headers.get("Authorization"), "Bearer synthetic-account");
    assert.equal(headers.has("X-Cohub-Source-Via"), false);
    const body = JSON.parse(init.body);
    writes.push([new URL(url).pathname, body]);
    const source = body.source ?? "public_api";
    return Response.json({ session: { source, meta: {} }, turn: { meta: { source } } });
  },
});
const promptSpace = mockClient.space("contract-space");
const content = [{ type: "text", text: "synthetic prompt" }];
for (const [input, initiator] of [
  [{ content, source: "desktop" }, "human"],
  [{ content, sessionId: "contract-session", source: "desktop" }, "human"],
  [{ content }, "automation"],
]) {
  const { session, turn } = await promptSpace.prompt(input);
  assert.equal(sdk.readSessionInitiator(session), initiator);
  assert.equal(sdk.readTurnInitiator(turn.meta), initiator);
  assert.deepEqual(writes.at(-1), ["/api/spaces/contract-space/prompt", input]);
}
console.log(`PASS E5 bundled Cohub SDK ${dependency.version}, two root exports, ${methodsChecked} client methods and license notices`);
