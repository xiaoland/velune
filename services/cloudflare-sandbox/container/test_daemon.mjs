import assert from "node:assert/strict";
import { once } from "node:events";
import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { WebSocket } from "ws";
import { createDaemon } from "./daemon.mjs";
import { CHUNK_LIMIT, FRAME_LIMIT } from "./protocol.mjs";

const token = "fixture-daemon-token";
const headers = { "X-Velune-Daemon-Token": token, "Content-Type": "application/json" };
const nativeLimit = 128 * 1024 * 1024;
const sockets = new Set();
let daemon, directory, base;

before(async () => {
  directory = await mkdtemp(join(tmpdir(), "velune-daemon-test-"));
  process.env.VELUNE_FIXTURE_OVERRIDE = "before";
  process.env.VELUNE_FIXTURE_DELETE = "remove";
  daemon = createDaemon({ token, journalRoot: join(directory, "journals") });
  daemon.server.listen(0, "127.0.0.1");
  await once(daemon.server, "listening");
  base = `http://127.0.0.1:${daemon.server.address().port}`;
});

after(async () => {
  for (const socket of sockets) socket.terminate();
  await daemon?.close();
  if (directory) await rm(directory, { recursive: true, force: true });
  delete process.env.VELUNE_FIXTURE_OVERRIDE;
  delete process.env.VELUNE_FIXTURE_DELETE;
});

async function post(path, request) {
  const response = await fetch(base + path, { method: "POST", headers, body: JSON.stringify(request) });
  assert.equal(response.status, 200);
  return response.json();
}

function node(source) {
  return [process.execPath, "-e", source];
}

const data = (value) => Buffer.from(value).toString("base64");

async function connect() {
  const socket = new WebSocket(base.replace("http:", "ws:") + "/ws/stream", { headers });
  sockets.add(socket);
  const queue = [];
  let notify;
  const wake = () => notify?.();
  socket.on("message", (bytes, binary) => {
    assert.equal(binary, false);
    assert.ok(bytes.length < FRAME_LIMIT, `oversized frame ${bytes.length}`);
    queue.push(JSON.parse(bytes.toString()));
    wake();
  });
  socket.once("close", () => { sockets.delete(socket); wake(); });
  await once(socket, "open");
  return {
    socket,
    send(frame) { socket.send(JSON.stringify(frame)); },
    async next() {
      while (!queue.length) {
        assert.equal(socket.readyState, WebSocket.OPEN, "socket closed before the next frame");
        await new Promise((resolve) => { notify = resolve; });
      }
      return queue.shift();
    },
    async close() {
      if (socket.readyState === WebSocket.CLOSED) return;
      const closed = once(socket, "close");
      socket.close();
      await closed;
    },
  };
}

test("health, private daemon authentication and structured exec", { timeout: 10_000 }, async () => {
  const unauthorized = await fetch(base + "/health");
  assert.equal(unauthorized.status, 401);
  const health = await fetch(base + "/health", { headers }).then((response) => response.json());
  assert.deepEqual({ ...health, claude: typeof health.claude }, {
    ok: true, python3: true, git: true, node: true, claude: "boolean",
  });
  const result = await post("/exec", {
    argv: node(`const fs = require("node:fs");
      console.log(JSON.stringify({
        add: process.env.VELUNE_FIXTURE_ADD, override: process.env.VELUNE_FIXTURE_OVERRIDE,
        deleted: "VELUNE_FIXTURE_DELETE" in process.env, cwd: process.cwd(),
        stdin: fs.readFileSync(0).toString("hex")
      }));
      process.exitCode = 17;`),
    environment: { VELUNE_FIXTURE_ADD: "new", VELUNE_FIXTURE_OVERRIDE: "after", VELUNE_FIXTURE_DELETE: null },
    cwd: directory,
    stdin_base64: data(Buffer.from([0, 255, 10])),
    timeout_ms: 5_000,
  });
  assert.equal(result.exit_code, 17);
  const output = JSON.parse(Buffer.from(result.stdout_base64, "base64"));
  const expectedCwd = await import("node:fs/promises").then(({ realpath }) => realpath(directory));
  assert.deepEqual(output, { add: "new", override: "after", deleted: false, cwd: expectedCwd, stdin: "00ff0a" });
});

test("exec timeout kills a descendant that ignores SIGTERM", { timeout: 10_000 }, async () => {
  const marker = join(directory, "escaped-descendant");
  const startChild = `process.on("SIGTERM", () => {});
    console.log("descendant ready");
    setTimeout(() => require("node:fs").writeFileSync(${JSON.stringify(marker)}, "escaped"), 1900);`;
  const result = await post("/exec", {
    argv: node(`require("node:child_process").spawn(process.execPath, ["-e", ${JSON.stringify(startChild)}],
      { stdio: ["ignore", "inherit", "inherit"] });
      setInterval(() => {}, 1000);`),
    timeout_ms: 900,
  });
  assert.equal(result.exit_code, 124);
  assert.match(Buffer.from(result.stdout_base64, "base64").toString(), /descendant ready/);
  await delay(700);
  await assert.rejects(stat(marker), { code: "ENOENT" });
});

test("direct interactive fragmented frames, ping/pong, both output pipes and stdin EOF", { timeout: 10_000 }, async () => {
  const peer = await connect();
  const raw = JSON.stringify({ op: "spawn", argv: node(`
    process.stdin.on("data", (chunk) => {
      process.stdout.write(chunk);
      process.stderr.write(chunk.toString().toUpperCase());
    });
    process.stdin.on("end", () => process.exitCode = 7);
  `) });
  peer.socket.send(raw.slice(0, 8), { fin: false });
  const pong = once(peer.socket, "pong");
  peer.socket.ping("keepalive");
  peer.socket.send(raw.slice(8), { fin: true });
  assert.equal((await pong)[0].toString(), "keepalive");
  const ready = await peer.next();
  assert.equal(ready.type, "ready");
  assert.ok(ready.pid > 0);
  peer.send({ type: "stdin", data: data("hello") });
  peer.send({ type: "stdin_eof" });
  const output = { stdout: "", stderr: "" };
  let frame;
  while ((frame = await peer.next()).type !== "exit") {
    assert.ok(frame.type in output);
    output[frame.type] += Buffer.from(frame.data, "base64").toString();
  }
  assert.deepEqual(output, { stdout: "hello", stderr: "HELLO" });
  assert.equal(frame.exit_code, 7);
});

test("direct SIGTERM cancellation uses SIGKILL after the grace period", { timeout: 10_000 }, async () => {
  const peer = await connect();
  peer.send({ op: "spawn", argv: node(`
    process.on("SIGTERM", () => {});
    console.log("armed");
    setInterval(() => {}, 1000);
  `) });
  assert.equal((await peer.next()).type, "ready");
  assert.equal(Buffer.from((await peer.next()).data, "base64").toString(), "armed\n");
  peer.send({ type: "signal", signal: "SIGTERM" });
  assert.deepEqual(await peer.next(), { type: "exit", exit_code: null, terminal_reason: "SIGKILL" });
});

test("detached identity, disk replay, replacement, live input and termination", { timeout: 15_000 }, async () => {
  const identity = { handle_id: "resume-test", generation: "g1", session_id: "session-1" };
  const marker = join(directory, "disconnected");
  const first = await connect();
  for (const data of ["private-", "startup\n"]) {
    first.send({ op: "stdin_prefix", data: Buffer.from(data).toString("base64") });
    assert.equal((await first.next()).type, "prefix_accepted");
  }
  first.send({ op: "spawn", detach: identity, argv: node(`
    const fs = require("node:fs");
    const prelude = Buffer.alloc(16);
    let offset = 0;
    while (offset < prelude.length) offset += fs.readSync(0, prelude, offset, prelude.length - offset);
    if (prelude.toString() !== "private-startup\\n") process.exit(8);
    const readline = require("node:readline");
    console.log("online");
    const timer = setInterval(() => {
      if (!fs.existsSync(${JSON.stringify(marker)})) return;
      clearInterval(timer);
      process.stderr.write("offline\\n");
    }, 10);
    readline.createInterface({ input: process.stdin }).on("line", (line) => console.log("echo:" + line));
  `) });
  const initial = await first.next();
  assert.equal(initial.type, "ready");
  assert.equal(initial.status.status, "running");
  assert.equal(initial.status.owned, true);
  assert.equal(initial.status.cursor, 0);
  const owned = { ...identity, guest_id: initial.status.guest_id };
  const online = await first.next();
  assert.equal(online.cursor, 1);
  assert.equal(online.stream, "stdout");
  first.send({ type: "stdin", data: data("abandoned partial") });
  await first.close();
  await post("/exec", { argv: node(`require("node:fs").writeFileSync(${JSON.stringify(marker)}, "")`), timeout_ms: 3000 });

  let status;
  do {
    status = await post("/detached/inspect", owned);
    if (status.head === online.cursor) await delay(10);
  } while (status.head === online.cursor);
  assert.equal(status.status, "running");
  assert.equal(status.head, 2);
  const journal = await readFile(join(directory, "journals", identity.handle_id, "replay.jsonl"), "utf8");
  assert.deepEqual(journal.trim().split("\n").map((line) => JSON.parse(line).stream), ["stdout", "stderr"]);

  for (const mismatch of [{ generation: "g2" }, { session_id: "other" }, { guest_id: "other" }]) {
    const incorrect = { ...owned, ...mismatch };
    assert.equal((await post("/detached/terminate", incorrect)).status, "stale");
    const rejected = await connect();
    rejected.send({ op: "attach", ...incorrect, cursor: 0 });
    assert.equal((await rejected.next()).error, "stale");
  }
  const gap = await connect();
  gap.socket.send(JSON.stringify({ op: "attach", ...owned }).replace(/}$/, ',"cursor":18446744073709551615}'));
  assert.equal((await gap.next()).error, "gap");

  const resumed = await connect();
  resumed.send({ op: "attach", ...owned, cursor: online.cursor });
  assert.deepEqual((await resumed.next()).status, { ...status, cursor: 1 });
  assert.deepEqual(await resumed.next(), { type: "event", cursor: 2, stream: "stderr", data: data("offline\n") });
  assert.deepEqual(await resumed.next(), { type: "replay_complete", cursor: 2 });

  const replacement = await connect();
  const replaced = once(resumed.socket, "close");
  replacement.send({ op: "attach", ...owned, cursor: 2 });
  assert.equal((await replacement.next()).type, "ready");
  assert.deepEqual(await replacement.next(), { type: "replay_complete", cursor: 2 });
  await replaced;
  replacement.send({ type: "stdin", data: data("on") });
  replacement.send({ type: "stdin", data: data("line\n") });
  assert.deepEqual(await replacement.next(), { type: "event", cursor: 3, stream: "stdin", data: data("online\n") });
  assert.deepEqual(await replacement.next(), { type: "event", cursor: 4, stream: "stdout", data: data("echo:online\n") });
  const terminated = await post("/detached/terminate", owned);
  assert.equal(terminated.status, "terminated");
  assert.equal(terminated.owned, true);
  const terminal = await replacement.next();
  assert.equal(terminal.type, "exit");
  assert.deepEqual(terminal.status, { ...terminated, status: "finished" });
  assert.equal((await post("/detached/terminate", owned)).status, "terminated");
  assert.equal((await post("/detached/inspect", { ...owned, handle_id: "unknown" })).status, "missing");
});

test("a 128 MiB native record replays from a finished session as bounded, ordered frames", { timeout: 45_000 }, async () => {
  const identity = { handle_id: "large-record", generation: "g1", session_id: "large" };
  const first = await connect();
  first.send({ op: "spawn", detach: identity, argv: node(`
    const block = Buffer.alloc(${CHUNK_LIMIT}, 120);
    function write() {
      while (written < ${nativeLimit}) {
        if (written + block.length === ${nativeLimit}) block[block.length - 1] = 10;
        written += block.length;
        if (!process.stdout.write(block)) return process.stdout.once("drain", write);
      }
    }
    let written = 0;
    setTimeout(write, 150);
  `) });
  const initial = await first.next();
  assert.equal(initial.type, "ready");
  await first.close();
  let status;
  do {
    status = await post("/detached/inspect", identity);
    if (status.status === "running") await delay(40);
  } while (status.status === "running");
  assert.equal(status.status, "finished");
  assert.equal(status.exit_code, 0);
  assert.equal(status.terminal_reason, undefined);
  const peer = await connect();
  peer.send({ op: "attach", ...identity, guest_id: initial.status.guest_id, cursor: 0 });
  assert.equal((await peer.next()).status.head, status.head);
  let bytes = 0;
  for (let cursor = 1; cursor <= status.head; cursor++) {
    const event = await peer.next();
    assert.equal(event.cursor, cursor);
    assert.equal(event.stream, "stdout");
    const chunk = Buffer.from(event.data, "base64");
    assert.ok(chunk.length <= CHUNK_LIMIT);
    bytes += chunk.length;
    assert.equal(chunk[chunk.length - 1], bytes === nativeLimit ? 10 : 120);
  }
  assert.equal(bytes, nativeLimit);
  assert.deepEqual(await peer.next(), { type: "replay_complete", cursor: status.head });
  assert.deepEqual(await peer.next(), { type: "exit", status });
});
