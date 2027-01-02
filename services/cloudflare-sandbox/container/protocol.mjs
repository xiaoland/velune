import { spawn } from "node:child_process";
import { timingSafeEqual } from "node:crypto";
import { once } from "node:events";
import { isAbsolute } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

export const FRAME_LIMIT = 128 * 1024;
export const CHUNK_LIMIT = 64 * 1024;
export const EXEC_LIMIT = 64 * 1024 * 1024;
export const CONTROL_LIMIT = 64 * 1024;

export class ProtocolError extends Error {
  constructor(code, httpStatus = 400) {
    super(code);
    this.httpStatus = httpStatus;
  }
}

export function object(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new ProtocolError("invalid_request");
  }
  return value;
}

export async function body(request, limit) {
  const chunks = [];
  let size = 0;
  for await (const chunk of request.iterator({ destroyOnReturn: false })) {
    size += chunk.length;
    if (size > limit) {
      request.resume();
      throw new ProtocolError("request_too_large", 413);
    }
    chunks.push(chunk);
  }
  return parse(Buffer.concat(chunks, size).toString("utf8"));
}

export function parse(text) {
  try {
    return object(JSON.parse(text, (key, value, context) => {
      if (key === "cursor" && typeof value === "number" && !Number.isSafeInteger(value)
        && /^\d+$/.test(context.source)) return BigInt(context.source);
      return value;
    }));
  } catch {
    throw new ProtocolError("invalid_json");
  }
}

export function authorized(secret, value) {
  if (!secret) return false;
  if (typeof value !== "string") return false;
  const given = Buffer.from(value);
  return given.length === secret.length && timingSafeEqual(given, secret);
}

export function decode(value, limit) {
  if (typeof value !== "string" || value.length > 4 * Math.ceil(limit / 3)) {
    throw new ProtocolError("invalid_base64");
  }
  const decoded = Buffer.from(value, "base64");
  if (decoded.length > limit || decoded.toString("base64") !== value) {
    throw new ProtocolError("invalid_base64");
  }
  return decoded;
}

export function* chunks(bytes) {
  for (let offset = 0; offset < bytes.length; offset += CHUNK_LIMIT) {
    yield bytes.subarray(offset, offset + CHUNK_LIMIT);
  }
}

export function identity(value) {
  const { handle_id, generation, session_id, guest_id } = object(value);
  const safe = (text) => typeof text === "string" && text.length > 0
    && [...text].length <= 512 && !/\p{Cc}/u.test(text);
  if (typeof handle_id !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/.test(handle_id)
    || !safe(generation) || !safe(session_id) || (guest_id != null && !safe(guest_id))) {
    throw new ProtocolError("invalid_identity");
  }
  return { handle_id, generation, session_id, ...(guest_id == null ? {} : { guest_id }) };
}

export function cursor(value = 0) {
  if (typeof value === "bigint" && value <= 0xffff_ffff_ffff_ffffn) return value;
  if (!Number.isSafeInteger(value) || value < 0) throw new ProtocolError("invalid_cursor");
  return value;
}

export function claudePolicy(request, env) {
  const policy = request.claude_wakeup_policy;
  if (env.CLAUDE_CODE_SDK_READS_SESSION_STATE !== "1" || policy == null) return null;
  if (!Number.isInteger(policy.idle_seconds) || policy.idle_seconds < 1 || policy.idle_seconds > 86400
    || !Array.isArray(policy.terminal_statuses) || policy.terminal_statuses.length > 16
    || policy.terminal_statuses.some((status) => typeof status !== "string" || status.length > 32)
    || typeof policy.background_timeout_ms !== "string" || !/^\d{1,8}$/.test(policy.background_timeout_ms)) {
    throw new ProtocolError("invalid_claude_wakeup_policy");
  }
  env.BASH_DEFAULT_BACKGROUND_TIMEOUT_MS ??= policy.background_timeout_ms;
  return policy;
}

export function command(request, childUser) {
  const { argv, cwd, environment } = request;
  if (!Array.isArray(argv) || !argv[0]
    || argv.some((arg) => typeof arg !== "string" || arg.includes("\0"))) {
    throw new ProtocolError("invalid_argv");
  }
  if (cwd != null && (typeof cwd !== "string" || !isAbsolute(cwd) || cwd.includes("\0"))) {
    throw new ProtocolError("invalid_cwd");
  }
  const env = Object.assign(Object.create(null), process.env);
  for (const [name, value] of Object.entries(object(environment ?? {}))) {
    if (!name || /[=\0]/.test(name) || (value !== null && (typeof value !== "string" || value.includes("\0")))) {
      throw new ProtocolError("invalid_environment");
    }
    if (value === null) delete env[name];
    else env[name] = value;
  }
  const policy = claudePolicy(request, env);
  return () => ({ ...launch(argv, { ...childUser, cwd: cwd ?? undefined, env }),
    claudeWakeupPolicy: policy, claudeConfig: env.CLAUDE_CONFIG_DIR ?? (env.HOME + "/.claude") });
}

function launch([program, ...args], options) {
  const child = spawn(program, args, { ...options, detached: true, stdio: ["pipe", "pipe", "pipe"] });
  child.stdin.on("error", () => {});
  child.on("error", () => {});
  const started = once(child, "spawn");
  const closed = new Promise((resolve) => child.once("close", (exitCode, signal) => resolve({ exitCode, signal })));
  let stopping;
  function signalGroup(signal) {
    if (!child.pid) return false;
    try {
      process.kill(-child.pid, signal);
      return true;
    } catch (error) {
      if (error.code !== "ESRCH") throw error;
      return false;
    }
  }
  function stop() {
    stopping ??= (async () => {
      if (signalGroup("SIGTERM")) {
        await delay(500);
        signalGroup("SIGKILL");
      }
    })();
    return stopping;
  }
  child.once("exit", stop);
  const finished = closed.then(async (result) => {
    await stopping;
    return result;
  });

  return {
    child, started, finished, stop,
    write(data) {
      return new Promise((resolve, reject) => {
        child.stdin.write(data, (error) => error ? reject(error) : resolve());
      });
    },
    eof() {
      child.stdin.end();
    },
    signal(signal) {
      if (signal !== "SIGTERM" && signal !== "SIGINT") throw new ProtocolError("invalid_signal");
      if (signal === "SIGTERM") void stop();
      else signalGroup(signal);
    },
  };
}

export function exitReason(signal) {
  return signal ? { terminal_reason: signal } : {};
}
