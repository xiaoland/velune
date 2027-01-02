import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { ClaudeWakeups } from "./claude-wakeups.mjs";
import { claudePolicy } from "./protocol.mjs";

const policy = JSON.parse(readFileSync(new URL(
  "../../../packages/agent-runtime/resources/remote_bootstrap/claude_wakeup_policy.json",
  import.meta.url,
)));
const init = (w, work = {}) => w.output({
  type: "control_response", response: { subtype: "success", response: {
    claude_code_version: "2.1.358", session_state: "idle", ...work,
  } },
});
const expired = (w) => w.lastActivity + policy.idle_seconds * 1000 + 1;

test("Cloudflare uses the shared policy and lets user limits take precedence", () => {
  const env = { CLAUDE_CODE_SDK_READS_SESSION_STATE: "1" };
  assert.equal(claudePolicy({ claude_wakeup_policy: policy }, env), policy);
  assert.equal(env.BASH_DEFAULT_BACKGROUND_TIMEOUT_MS, policy.background_timeout_ms);
  env.BASH_DEFAULT_BACKGROUND_TIMEOUT_MS = "30000";
  claudePolicy({ claude_wakeup_policy: policy }, env);
  assert.equal(env.BASH_DEFAULT_BACKGROUND_TIMEOUT_MS, "30000");
});

for (const status of ["completed", "failed", "killed"]) {
  test(`Cloudflare retains a disconnected ${status} callback until its result`, () => {
    const w = new ClaudeWakeups(policy, "/nonexistent", "session");
    init(w);
    w.system({ subtype: "task_started", task_id: "task", run_id: "run", is_backgrounded: true });
    w.system({ subtype: "task_notification", task_id: "task", run_id: "run", status });
    assert.equal(w.tick(expired(w), 1), null);
    w.system({ subtype: "session_state_changed", state: "running" });
    w.system({ subtype: "session_state_changed", state: "idle" });
    assert.equal(w.tick(expired(w), 1), null);
    w.output({ type: "result", origin: { kind: "task-notification", runId: "run" } });
    assert.deepEqual(w.tick(expired(w), 1), { reason: "idle" });
  });
}

test("Cloudflare preserves scheduled work and probes after native activity", () => {
  const w = new ClaudeWakeups(policy, "/nonexistent", "session");
  init(w, { work_in_flight: { session_crons: 1, background_tasks: 0 } });
  assert.equal(w.tick(expired(w), 1), null);
  w.system({ subtype: "session_state_changed", state: "running" });
  w.system({ subtype: "session_state_changed", state: "idle" });
  assert.equal(JSON.parse(w.tick(expired(w), 1).frame).request.subtype, "initialize");
  init(w, { work_in_flight: { session_crons: 0, background_tasks: 0 } });
  assert.deepEqual(w.tick(expired(w), 1), { reason: "idle" });
});
