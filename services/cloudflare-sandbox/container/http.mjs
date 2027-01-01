import { accessSync, constants } from "node:fs";
import { delimiter, join } from "node:path";
import { body, command, CONTROL_LIMIT, decode, EXEC_LIMIT, identity, ProtocolError } from "./protocol.mjs";

const MAX_OUTPUT = (EXEC_LIMIT - 256) / 4 * 3;
const MAX_ACTIVE_EXECS = 4;

function json(response, status, payload) {
  if (response.destroyed) return;
  response.writeHead(status, { "Content-Type": "application/json", "Cache-Control": "no-store" });
  response.end(JSON.stringify(payload));
}

function executable(name) {
  return (process.env.PATH ?? "").split(delimiter).some((path) => {
    try {
      accessSync(join(path, name), constants.X_OK);
      return true;
    } catch {
      return false;
    }
  });
}

async function exec(request, response, childUser) {
  const requestBody = await body(request, EXEC_LIMIT);
  const launch = command(requestBody, childUser);
  const stdin = requestBody.stdin_base64 == null ? null : decode(requestBody.stdin_base64, EXEC_LIMIT);
  const timeout = requestBody.timeout_ms;
  if (!Number.isInteger(timeout) || timeout < 1 || timeout > 0x7fff_ffff) {
    throw new ProtocolError("invalid_timeout");
  }
  const process = launch();
  process.child.stderr.resume();
  let timedOut = false;
  let size = 0;
  let outputTooLarge = false;
  const output = [];
  process.child.stdout.on("data", (data) => {
    size += data.length;
    if (size <= MAX_OUTPUT) output.push(data);
    else {
      outputTooLarge = true;
      void process.stop();
    }
  });
  const cancel = () => { void process.stop(); };
  const timer = setTimeout(() => {
    timedOut = true;
    cancel();
  }, timeout);
  response.once("close", cancel);
  try {
    await process.started.catch(() => { throw new ProtocolError("spawn_failed", 422); });
    process.child.stdin.end(stdin ?? undefined);
    const result = await process.finished;
    if (outputTooLarge) throw new ProtocolError("stdout_too_large", 413);
    json(response, 200, {
      exit_code: timedOut ? 124 : (result.exitCode ?? 128),
      stdout_base64: Buffer.concat(output, size).toString("base64"),
    });
  } finally {
    clearTimeout(timer);
    response.off("close", cancel);
  }
}

export function createHttpHandler({ authenticated, sessions, childUser }) {
  let activeExecs = 0;

  async function http(request, response) {
    if (!authenticated(request)) {
      return json(response, 401, { error: "unauthorized" });
    }
    if (request.method === "GET" && request.url === "/health") {
      return json(response, 200, {
        ok: true, python3: executable("python3"), git: executable("git"),
        node: executable("node"), claude: executable("claude"),
      });
    }
    if (request.method === "POST" && request.url === "/exec") {
      if (activeExecs >= MAX_ACTIVE_EXECS) throw new ProtocolError("exec_busy", 503);
      activeExecs++;
      try {
        return await exec(request, response, childUser);
      } finally {
        activeExecs--;
      }
    }
    if (request.method === "POST" && ["/detached/inspect", "/detached/terminate"].includes(request.url)) {
      const found = sessions.get(identity(await body(request, CONTROL_LIMIT)));
      const status = found.session && request.url === "/detached/terminate"
        ? await found.session.terminate()
        : found.status;
      return json(response, 200, status);
    }
    return json(response, 404, { error: "route_not_found" });
  }

  return (request, response) => {
    void http(request, response).catch((error) => {
      const known = error instanceof ProtocolError;
      json(response, known ? error.httpStatus : 500, { error: known ? error.message : "daemon_error" });
    });
  };
}
