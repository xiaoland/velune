import { WebSocket, WebSocketServer } from "ws";
import { EXEC_LIMIT, CHUNK_LIMIT, chunks, command, cursor, decode, exitReason, FRAME_LIMIT, identity, parse, ProtocolError } from "./protocol.mjs";

const MAX_QUEUED_INPUT = 1024 * 1024;

function input(frame) {
  switch (frame.type) {
    case "stdin":
      return { type: "stdin", bytes: decode(frame.data, CHUNK_LIMIT) };
    case "stdin_eof":
    case "signal":
      return frame;
    default:
      throw new ProtocolError("unexpected_frame");
  }
}

class Peer {
  queue = Promise.resolve();
  queued = 0;
  onInput = null;
  onClose = null;
  ending = false;
  alive = true;

  constructor(socket, handshake) {
    this.socket = socket;
    const deadline = setTimeout(() => this.fail("handshake_timeout"), 10_000);
    socket.on("pong", () => { this.alive = true; });
    socket.on("error", () => socket.terminate());
    socket.once("close", () => {
      clearTimeout(deadline);
      this.cleanup();
    });
    let first = true;
    let prefix = [];
    let prefixSize = 0;
    socket.on("message", (data, binary) => {
      if (this.ending) return;
      if (binary) return void this.fail("text_frame_required");
      this.queued += data.length;
      if (this.queued > MAX_QUEUED_INPUT) return void this.fail("input_backpressure");
      socket.pause();
      this.queue = this.queue.then(async () => {
        if (!this.open || this.ending) return;
        const frame = parse(data.toString("utf8"));
        if (first) {
          if (frame.op === "stdin_prefix") {
            const chunk = decode(frame.data, CHUNK_LIMIT);
            prefixSize += chunk.length;
            if (!chunk.length || prefixSize > EXEC_LIMIT) throw new ProtocolError("invalid_prefix");
            prefix.push(chunk);
            deadline.refresh();
            await this.send({ type: "prefix_accepted" });
            return;
          }
          first = false;
          clearTimeout(deadline);
          const startup = prefix;
          prefix = null;
          await handshake(this, frame, startup);
        } else if (this.onInput) {
          await this.onInput(input(frame));
        }
      }).catch((error) => {
        void this.fail(error instanceof ProtocolError ? error.message : "process_io");
      }).finally(() => {
        this.queued -= data.length;
        if (this.queued === 0 && this.open) socket.resume();
      });
    });
  }

  get open() {
    return this.socket.readyState === WebSocket.OPEN;
  }

  sendText(text) {
    if (!this.open) return Promise.resolve(false);
    return new Promise((resolve) => this.socket.send(text, (error) => resolve(!error)));
  }

  send(frame) {
    return this.sendText(JSON.stringify(frame));
  }

  async fail(error, status) {
    if (this.ending) return;
    this.ending = true;
    await this.send({ type: "error", error, ...(status ? { status } : {}) });
    this.disconnect(1008);
  }

  cleanup() {
    const close = this.onClose;
    this.onClose = null;
    close?.();
  }

  disconnect(code = 1000) {
    this.socket.close(code);
    this.cleanup();
  }
}

async function direct(peer, process) {
  peer.onClose = () => { void process.stop(); };
  await process.started.catch(() => { throw new ProtocolError("spawn_failed"); });
  if (!await peer.send({ type: "ready", pid: process.child.pid })) return peer.disconnect();
  peer.onInput = async (frame) => {
    if (frame.type === "stdin") await process.write(frame.bytes);
    if (frame.type === "stdin_eof") process.eof();
    if (frame.type === "signal") process.signal(frame.signal);
  };
  const streams = ["stdout", "stderr"].map(async (type) => {
    for await (const bytes of process.child[type]) {
      for (const chunk of chunks(bytes)) {
        if (!await peer.send({ type, data: chunk.toString("base64") })) return;
      }
    }
  });
  void (async () => {
    await Promise.all(streams);
    const result = await process.finished;
    await peer.send({ type: "exit", exit_code: result.exitCode, ...exitReason(result.signal) });
    peer.disconnect();
  })().catch(() => peer.fail("process_io"));
}

export function attachStreams(server, { authenticated, childUser, sessions }) {
  const sockets = new WebSocketServer({ noServer: true, maxPayload: FRAME_LIMIT, perMessageDeflate: false });

  async function handshake(peer, frame, startup) {
    if (startup.length && (frame.op !== "spawn" || !frame.detach)) throw new ProtocolError("invalid_prefix");
    if (frame.op === "attach") {
      const found = sessions.get(identity(frame));
      if (!found.session) return peer.fail(found.status.status, found.status);
      await found.session.started.catch(() => { throw new ProtocolError("spawn_failed"); });
      if (peer.open) found.session.attach(peer, cursor(frame.cursor), true);
      return;
    }
    if (frame.op !== "spawn") throw new ProtocolError("invalid_operation");
    const launch = command(frame, childUser);
    if (frame.detach == null) return direct(peer, launch());
    const session = sessions.spawn(identity(frame.detach), () => {
      const process = launch();
      if (startup.length) {
        process.started = process.started.then(async () => {
          for (const bytes of startup) await process.write(bytes);
        }).catch((error) => { void process.stop(); throw error; });
      }
      return process;
    });
    await session.started.catch(() => { throw new ProtocolError("spawn_failed"); });
    if (peer.open) session.attach(peer, 0, false);
  }

  const peers = new WeakMap();
  server.on("upgrade", (request, socket, head) => {
    if (request.url !== "/ws/stream" || !authenticated(request)) {
      socket.end("HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
      return;
    }
    sockets.handleUpgrade(request, socket, head, (ws) => {
      peers.set(ws, new Peer(ws, handshake));
    });
  });

  const heartbeat = setInterval(() => {
    for (const socket of sockets.clients) {
      if (socket.isPaused) continue;
      const peer = peers.get(socket);
      if (!peer?.alive) socket.terminate();
      else {
        peer.alive = false;
        socket.ping();
      }
    }
  }, 30_000).unref();

  return () => {
    clearInterval(heartbeat);
    for (const socket of sockets.clients) socket.terminate();
  };
}
