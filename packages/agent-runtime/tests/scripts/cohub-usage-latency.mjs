import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { LiveBridge } from "../../resources/cohub_rpc.mjs";

async function measure(missing) {
  const archived = Array.from({ length: 60 }, (_, index) => ({
    id: `old-${index}`, sequence: index, status: "completed", userText: "old prompt", assistantText: "old reply",
    totalUsage: missing === "all" ? null : { input: 10, output: 4 },
  }));
  const running = { id: "current", sequence: 60, status: "running", userText: "current prompt" };
  const completed = { ...running, status: "completed", assistantText: "final reply" };
  let turns = [...archived, running];
  let activeTurn = running;
  let historyReads = 0;
  const session = {
    async get() { return { session: { id: "session", spaceId: "space", activeTurn } }; },
    turns: {
      async listPaginated() {
        historyReads++;
        return { turns, hasMore: false };
      },
      async get(id) {
        await delay(20);
        return { turn: { ...(id === "current" ? completed : archived.find((turn) => turn.id === id)), totalUsage: { input: 10, output: 4 } } };
      },
    },
  };
  const bridge = new LiveBridge({ runtimeId: "synthetic" });
  bridge.client = { space: () => ({ session: () => session, sessions: { async list() { return { forks: [] }; } } }) };
  bridge.spaceId = "space";
  bridge.sessionId = "session";
  bridge.emitSnapshot = () => {};
  await bridge.reloadHistory();
  try {
    turns = [...archived, completed];
    activeTurn = null;
    const start = performance.now();
    const elapsed = await new Promise((resolve, reject) => {
      bridge.emitSnapshot = () => {
        const snapshot = bridge.snapshot();
        if (snapshot.turnRunning) return;
        try {
          assert.equal(snapshot.messages.at(-1).blocks[0].text, "final reply");
          assert.equal(snapshot.executions.records.at(-1).outcome, "completed");
          assert.equal(historyReads, 1);
          assert.equal(snapshot.messages.find(({ id }) => id === "cohub-user:current").turn_usage, null);
          resolve(performance.now() - start);
        } catch (error) { reject(error); }
      };
      bridge.receiveTerminalTurn(completed, true);
    });
    return elapsed;
  } finally {
    await bridge.shutdown();
  }
}

for (const missing of ["current", "all"]) {
  const samples = [];
  for (let run = 0; run < 8; run++) {
    const elapsed = await measure(missing);
    if (run !== 0) samples.push(elapsed);
  }
  samples.sort((a,b) => a-b);
  console.log(`usage_latency,Cohub,${missing}:60,${samples[3].toFixed(3)},${samples[6].toFixed(3)},${JSON.stringify(samples)}`);
}
