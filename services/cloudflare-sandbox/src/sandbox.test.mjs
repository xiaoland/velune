import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "cloudflare:workers") {
      const source = "export class DurableObject { constructor(ctx, env) { this.ctx = ctx; this.env = env; } }";
      return { url: "data:text/javascript," + encodeURIComponent(source), shortCircuit: true };
    }
    if (specifier.startsWith("./") && !specifier.endsWith(".ts")) {
      return nextResolve(specifier + ".ts", context);
    }
    return nextResolve(specifier, context);
  },
});
const { VeluneSandbox } = await import("./sandbox.ts");
hooks.deregister();

function sandboxFixture(t) {
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  const work = new Set();
  const alarms = [];
  let fail;
  let starts = 0;
  const native = {
    running: false,
    healthy: false,
    start() {
      starts++;
      this.running = true;
    },
    setInactivityTimeout: () => Promise.resolve(),
    monitor: () => new Promise((_, reject) => { fail = reject; }),
    getTcpPort: () => ({
      fetch: async () => native.healthy
        ? Response.json({ ok: true, python3: true, git: true })
        : new Response(null, { status: 503 }),
    }),
  };
  const ctx = {
    container: native,
    id: { name: "test-sandbox" },
    storage: {
      sql: {
        exec(query, ...args) {
          const rows = db.prepare(query).all(...args);
          return { toArray: () => rows };
        },
      },
      setAlarm: async (at) => { alarms.push(at); },
    },
    blockConcurrencyWhile: async (action) => action(),
    waitUntil(promise) {
      work.add(promise);
      void promise.finally(() => work.delete(promise));
    },
  };
  const env = { VELUNE_SANDBOX_REGISTRY: { getByName: () => ({ upsert() {} }) } };
  const sandbox = new VeluneSandbox(ctx, env);
  return {
    native, sandbox, alarms,
    starts: () => starts,
    request: (operation, method = "POST") => sandbox.fetch(new Request("https://fixture/" + operation, { method })),
    async refuseAllocation() {
      native.running = false;
      fail(new Error("There is no container instance that can be provided to this Durable Object, try again later"));
      await Promise.all([...work]);
    },
  };
}

test("cold Start stays starting while retrying unavailable capacity", async (t) => {
  const fixture = sandboxFixture(t);
  const first = await fixture.request("start");
  assert.equal(first.status, 202);
  assert.equal((await first.json()).state, "starting");
  await fixture.refuseAllocation();
  assert.equal(fixture.alarms.length, 1);
  assert.equal((await (await fixture.request("status", "GET")).json()).state, "starting");
  assert.equal((await fixture.request("start")).status, 202);
  assert.equal(fixture.starts(), 1);

  await fixture.sandbox.alarm();
  assert.equal(fixture.starts(), 2);
  fixture.native.healthy = true;
  const status = await (await fixture.request("status", "GET")).json();
  assert.equal(status.state, "running");
  assert.equal(status.bootstrap_ready, true);
});

test("Stop cancels a pending allocation retry", async (t) => {
  const fixture = sandboxFixture(t);
  await fixture.request("start");
  await fixture.refuseAllocation();
  const stopped = await fixture.request("stop");
  assert.equal(stopped.status, 200);
  assert.equal((await stopped.json()).state, "stopped");
  await fixture.sandbox.alarm();
  assert.equal(fixture.starts(), 1);
});
