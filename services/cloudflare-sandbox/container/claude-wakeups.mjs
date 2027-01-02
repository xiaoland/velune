import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

export class ClaudeWakeups {
  state = "idle";
  background = new Map();
  pending = new Map();
  unscopedResult = false;
  requests = new Map();
  controls = new Set();
  inputs = new Set();
  partial = { stdout: Buffer.alloc(0), stdin: Buffer.alloc(0) };
  scheduled = false;
  unreported = false;
  capable = false;
  followups = false;
  fresh = false;
  lastActivity = Date.now();
  nextOwnerCheck = 0;
  sequence = 0;

  constructor(policy, config, sessionId) {
    this.policy = policy;
    this.config = config;
    this.sessionId = sessionId;
  }

  observe(stream, bytes) {
    this.lastActivity = Date.now();
    const buffer = Buffer.concat([this.partial[stream], bytes]);
    let start = 0;
    for (let end; (end = buffer.indexOf(10, start)) >= 0; start = end + 1) {
      try {
        const record = JSON.parse(buffer.subarray(start, end).toString());
        if (record && typeof record === "object") {
          if (stream === "stdin") this.input(record);
          else this.output(record);
        }
      } catch { /* Non-protocol diagnostic lines are still replayed. */ }
    }
    this.partial[stream] = buffer.subarray(start);
  }

  input(record) {
    if (record.type === "user") this.inputs.add(record.uuid ?? null);
    if (record.type === "control_response") this.controls.delete(record.response?.request_id);
    if (record.type === "control_request" && record.request_id) {
      const request = record.request ?? {};
      this.requests.set(record.request_id, {
        method: request.subtype, task: this.background.get(request.task_id)?.run_id,
      });
    }
  }

  output(record) {
    if (record.type === "result") {
      const callback = record.origin?.kind === "task-notification";
      if (record.origin?.runId) this.pending.delete(record.origin.runId);
      else this.unscopedResult = true;
      if (!callback) this.inputs.delete(null);
      for (const id of [record.user_message_uuid, ...(record.user_message_uuids ?? [])]) {
        if (typeof id === "string") this.inputs.delete(id);
      }
    } else if (record.type === "command_lifecycle" && ["completed", "cancelled"].includes(record.state)) {
      this.inputs.delete(record.command_uuid);
    } else if (record.type === "control_request") {
      this.controls.add(record.request_id);
    } else if (record.type === "control_cancel_request") {
      this.controls.delete(record.request_id);
    } else if (record.type === "control_response") {
      this.response(record.response);
    } else if (record.type === "system") {
      this.system(record);
    }
  }

  response(response) {
    const request = this.requests.get(response?.request_id);
    this.requests.delete(response?.request_id);
    if (response?.subtype !== "success") return;
    if (request?.method === "stop_task" && request.task) {
      this.pending.delete(request.task);
      for (const [id, task] of this.background) {
        if (task.run_id === request.task) this.background.delete(id);
      }
    }
    const payload = response.response ?? {};
    if (payload.claude_code_version) {
      const [major, minor, patch] = payload.claude_code_version.match(/\d+/g)?.map(Number) ?? [];
      this.followups = major > 2 || major === 2 && (minor > 1 || minor === 1 && patch >= 327);
    }
    this.state = payload.session_state ?? this.state;
    if (Number.isInteger(payload.work_in_flight?.session_crons)) {
      this.capable = true;
      this.fresh = true;
      this.scheduled = payload.work_in_flight.session_crons > 0;
      this.unreported = payload.work_in_flight.background_tasks > 0;
      this.probe = null;
    }
  }

  system(record) {
    if (record.subtype === "session_state_changed") {
      this.state = record.state;
      if (this.state === "running") {
        this.fresh = false;
        this.unscopedResult = false;
        for (const run of this.pending.keys()) this.pending.set(run, true);
      } else if (this.state === "idle") {
        if (this.unscopedResult) {
          for (const [run, ran] of this.pending) if (ran) this.pending.delete(run);
        }
        this.unscopedResult = false;
      }
      return;
    }
    if (record.subtype === "background_tasks_changed" && Array.isArray(record.tasks)) {
      this.background = new Map(record.tasks
        .filter((task) => task?.task_id && !task.ambient && !this.policy.terminal_statuses.includes(task.status))
        .map((task) => [task.task_id, task]));
      return;
    }
    if (!record.task_id || record.ambient) return;
    if (record.subtype === "task_started") {
      this.background.set(record.task_id, { ...record, is_backgrounded: record.is_backgrounded === true || record.task_type === "mcp_task" });
    } else if (["task_updated", "task_notification"].includes(record.subtype)
      && this.policy.terminal_statuses.includes(record.status ?? record.patch?.status)) {
      const task = this.background.get(record.task_id);
      if (!task || record.run_id && task.run_id !== record.run_id) return;
      this.background.delete(record.task_id);
      if (this.followups && task.run_id && task.is_backgrounded !== false) {
        this.pending.set(task.run_id, this.state === "running");
      }
    }
  }

  otherOwner(ownPid) {
    try {
      for (const file of readdirSync(join(this.config, "sessions"))) {
        if (!/^\d+\.json$/.test(file)) continue;
        const pid = Number(file.slice(0, -5));
        if (pid === ownPid) continue;
        try {
          const row = JSON.parse(readFileSync(join(this.config, "sessions", file)));
          if (row.pid !== pid || row.sessionId !== this.sessionId) continue;
          const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
          if (row.procStart === stat.slice(stat.lastIndexOf(")") + 1).trim().split(/\s+/)[19]) return true;
        } catch { /* Stale process registry entry. */ }
      }
    } catch { /* Registry may not exist for a new session. */ }
    return false;
  }

  tick(now, ownPid) {
    if (this.state !== "idle") return null;
    if (now >= this.nextOwnerCheck) {
      this.nextOwnerCheck = now + 5000;
      if (this.otherOwner(ownPid)) return { reason: "external_owner" };
    }
    if (this.background.size || this.pending.size || this.inputs.size || this.controls.size
      || [...this.requests.keys()].some((id) => id !== this.probe?.id)
      || now - this.lastActivity < this.policy.idle_seconds * 1000) return null;
    if (this.capable && !this.fresh) {
      if (this.probe && now < this.probe.deadline) return null;
      if (this.probe) this.requests.delete(this.probe.id);
      const id = `velune-cloud-work-${++this.sequence}`;
      this.probe = { id, deadline: now + 15000 };
      return { frame: Buffer.from(JSON.stringify({ type: "control_request", request_id: id,
        request: { subtype: "initialize" } }) + "\n") };
    }
    if (this.scheduled || this.unreported) return null;
    return { reason: "idle" };
  }
}
