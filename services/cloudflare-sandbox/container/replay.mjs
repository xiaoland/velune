import { randomUUID } from "node:crypto";
import {
  appendFileSync, closeSync, createReadStream, mkdirSync, openSync, rmSync,
  writeSync,
} from "node:fs";
import { join } from "node:path";
import { chunks, exitReason, ProtocolError } from "./protocol.mjs";
import { ClaudeWakeups } from "./claude-wakeups.mjs";

const RECORD_LIMIT = 128 * 1024 * 1024;
const REPLAY_LIMIT = 192 * 1024 * 1024;
const RETENTION_MS = 120_000;
const SESSION_LIMIT = 4;

export function missing(status = "missing") {
  return { status, owned: false, guest_id: null, cursor: 0, head: 0, exit_code: null };
}

export class Sessions {
  records = new Map();

  constructor(root) {
    this.root = root;
    mkdirSync(root, { mode: 0o700, recursive: true });
    this.pruner = setInterval(() => this.prune(), 10_000).unref();
  }

  get(id) {
    const session = this.records.get(id.handle_id);
    if (!session) return { status: missing() };
    for (const key of ["generation", "session_id", "guest_id"]) {
      if (id[key] !== undefined && session.identity[key] !== id[key]) return { status: missing("stale") };
    }
    return { session, status: session.status() };
  }

  spawn(id, launch) {
    const previous = this.get(id);
    if (previous.session) return previous.session;
    if (previous.status.status === "stale") throw new ProtocolError("stale");
    this.prune();
    if (this.records.size >= SESSION_LIMIT) throw new ProtocolError("detached_capacity", 503);
    const session = new Session(join(this.root, id.handle_id), id, launch);
    this.records.set(id.handle_id, session);
    void session.finished.catch(() => this.delete(session));
    return session;
  }

  delete(session) {
    this.records.delete(session.identity.handle_id);
    rmSync(session.directory, { recursive: true, force: true });
  }

  prune() {
    for (const session of this.records.values()) {
      if (session.expired) this.delete(session);
    }
  }

  async stop() {
    clearInterval(this.pruner);
    await Promise.allSettled([...this.records.values()].map((session) => session.terminate()));
    for (const session of this.records.values()) this.delete(session);
  }
}

class Session {
  bytes = 0;
  head = 0;
  terminal = null;
  peer = null;
  writing = Promise.resolve();
  reason = null;
  accepting = true;
  #notify;
  #change;

  constructor(directory, id, launch) {
    this.directory = directory;
    this.path = join(directory, "replay.jsonl");
    this.identity = { ...id, guest_id: randomUUID() };
    mkdirSync(directory, { mode: 0o700 });
    try {
      this.fd = openSync(this.path, "wx", 0o600);
      this.process = launch();
    } catch (error) {
      if (this.fd !== undefined) closeSync(this.fd);
      rmSync(directory, { recursive: true, force: true });
      throw error;
    }
    this.started = this.process.started;
    if (this.process.claudeWakeupPolicy) {
      this.wakeups = new ClaudeWakeups(this.process.claudeWakeupPolicy,
        this.process.claudeConfig, this.identity.session_id);
      this.idleTimer = setInterval(() => this.checkIdle(), 1000).unref();
    }
    this.wake();
    this.finished = this.run();
  }

  get expired() {
    return this.finishedAt !== undefined && this.peer === null && Date.now() - this.finishedAt >= RETENTION_MS;
  }

  status(cursor = this.head) {
    return {
      ...this.identity, owned: true, status: this.terminal?.status ?? "running",
      cursor, head: this.head, exit_code: this.terminal?.exit_code ?? null,
      ...this.terminal?.reason,
    };
  }

  wake() {
    this.#notify?.();
    this.#change = new Promise((resolve) => { this.#notify = resolve; });
  }

  append(stream, data) {
    if (this.reason === "replay_limit" || this.reason === "replay_unavailable" || this.terminal) return false;
    const line = JSON.stringify({
      type: "event", cursor: this.head + 1, stream, data: data.toString("base64"),
    }) + "\n";
    if (this.bytes + line.length > REPLAY_LIMIT) {
      this.reason = "replay_limit";
    } else {
      try {
        appendFileSync(this.fd, line);
        this.bytes += line.length;
        this.head++;
        if (stream !== "stderr") this.wakeups?.observe(stream, data);
        this.wake();
        return true;
      } catch {
        this.reason = "replay_unavailable";
      }
    }
    void this.process.stop();
    return false;
  }

  async run() {
    try {
      const outputs = ["stdout", "stderr"].map(async (stream) => {
        for await (const data of this.process.child[stream]) {
          for (const chunk of chunks(data)) this.append(stream, chunk);
        }
      });
      await this.started;
      await Promise.all(outputs).catch(async () => {
        this.reason ??= "process_io";
        await this.process.stop();
      });
      const result = await this.process.finished;
      await this.writing;
      if (!this.reason && this.accepting && this.wakeups?.pending.size) this.reason = "pending_task_notification";
      this.terminal = {
        status: "finished", exit_code: result.exitCode,
        reason: this.reason ? { terminal_reason: this.reason } : exitReason(result.signal),
      };
      this.finishedAt = Date.now();
    } finally {
      clearInterval(this.idleTimer);
      closeSync(this.fd);
      this.wake();
    }
  }

  checkIdle() {
    if (this.peer || this.terminal || !this.accepting) return;
    const action = this.wakeups.tick(Date.now(), this.process.child.pid);
    if (action?.reason) {
      this.accepting = false;
      if (action.reason !== "idle") this.reason = action.reason;
      this.process.child.stdin.end();
      setTimeout(() => void this.process.stop(), 1000).unref();
    } else if (action?.frame) {
      this.writing = this.writing.then(async () => {
        if (this.append("stdin", action.frame)) await this.process.write(action.frame);
      }).catch(() => { this.reason ??= "process_io"; void this.process.stop(); });
    }
  }

  async terminate() {
    if (!this.terminal) {
      this.accepting = false;
      await this.process.stop();
      await this.finished;
    }
    this.terminated = true;
    return { ...this.status(), status: "terminated" };
  }

  attach(peer, cursor, replay) {
    if (cursor > this.head) return peer.fail("gap", { ...this.status(), status: "gap" });
    if (this.terminated) return peer.fail("terminated", { ...this.status(), status: "terminated" });
    this.peer?.disconnect();
    this.peer = peer;
    const input = new DetachedInput(this, peer);
    peer.onClose = () => {
      input.close();
      if (this.peer === peer) this.peer = null;
      this.wake();
    };
    peer.onInput = (frame) => input.receive(frame);
    void this.stream(peer, Number(cursor), replay).catch(() => peer.fail("replay_unavailable"));
  }

  async stream(peer, requested, replay) {
    const snapshot = this.status(requested);
    if (!await peer.send({ type: "ready", status: snapshot })) return;
    if (replay && requested === snapshot.head
      && !await peer.send({ type: "replay_complete", cursor: snapshot.head })) return;
    let offset = 0;
    let delivered = 0;
    while (peer.open) {
      const end = this.bytes;
      if (offset < end) {
        for await (const line of frames(this.path, offset, end)) {
          delivered++;
          if (delivered <= requested) continue;
          if (!await peer.sendText(line)) return;
          if (replay && delivered === snapshot.head
            && !await peer.send({ type: "replay_complete", cursor: snapshot.head })) return;
        }
        offset = end;
      } else if (this.terminal) {
        await peer.send({ type: "exit", status: this.status() });
        return peer.disconnect();
      } else {
        await this.#change;
      }
    }
  }
}

async function* frames(path, start, end) {
  let tail = "";
  const read = createReadStream(path, { start, end: end - 1, encoding: "utf8" });
  for await (const chunk of read) {
    const lines = (tail + chunk).split("\n");
    tail = lines.pop();
    yield* lines;
  }
  if (tail) throw new Error("Incomplete journal frame");
}

class DetachedInput {
  size = 0;
  fd = null;

  constructor(session, peer) {
    this.session = session;
    this.peer = peer;
    this.path = join(session.directory, `input-${randomUUID()}`);
  }

  close() {
    if (this.fd === null) return;
    closeSync(this.fd);
    rmSync(this.path, { force: true });
    this.fd = null;
  }

  async commit() {
    if (this.size === 0) return;
    const session = this.session;
    const incoming = createReadStream(this.path, { start: 0, end: this.size - 1 });
    session.writing = session.writing.then(async () => {
      try {
        for await (const chunk of incoming) {
          if (!session.append("stdin", chunk)) break;
          await session.process.write(chunk);
        }
      } catch (error) {
        if (error.code !== "EPIPE" && error.code !== "ERR_STREAM_DESTROYED" && error.code !== "ERR_STREAM_WRITE_AFTER_END") throw error;
      } finally {
        incoming.destroy();
      }
    }).catch(() => {
      session.reason ??= "process_io";
      void session.process.stop();
    });
    const fd = this.fd;
    this.fd = null;
    this.size = 0;
    try {
      await session.writing;
    } finally {
      closeSync(fd);
      rmSync(this.path, { force: true });
    }
  }

  async receive(frame) {
    const session = this.session;
    if (session.peer !== this.peer || session.terminal || !session.accepting || session.reason) return;
    switch (frame.type) {
      case "stdin": {
        const bytes = frame.bytes;
        for (let offset = 0; offset < bytes.length && this.peer.open;) {
          const newline = bytes.indexOf(10, offset);
          const end = newline < 0 ? bytes.length : newline + 1;
          if (this.size + end - offset > RECORD_LIMIT) throw new ProtocolError("stdin_record_too_large");
          this.fd ??= openSync(this.path, "wx+", 0o600);
          let written = offset;
          while (written < end) written += writeSync(this.fd, bytes, written, end - written);
          this.size += end - offset;
          if (newline >= 0) await this.commit();
          offset = end;
        }
        return;
      }
      case "stdin_eof":
        await this.commit();
        await session.writing;
        session.process.eof();
        return;
      case "signal":
        session.process.signal(frame.signal);
        return;
    }
  }
}
