import { DurableObject } from "cloudflare:workers";
import { error } from "./contract";
import type { Env, SandboxStatus } from "./contract";
import { registry } from "./registry";
import { containerEnvironment, validSettings } from "./settings";
import type { EnvironmentSettings } from "./settings";

type StopRequest = { action: "stop" | "restart"; signaledAt?: number };

const DAEMON_PORT = 8080;
const INACTIVITY_MS = 30 * 60_000;
const HEALTH_TIMEOUT_MS = 1_000;
const READY_WAIT_MS = 5_000;
const START_WINDOW_MS = 60_000;
const START_RETRY_MS = 2_000;
const NO_CONTAINER_INSTANCE = "there is no container instance that can be provided to this durable object";
const STOP_GRACE_MS = 5_000;
const SETTINGS_LIMIT = 64 * 1024;

function instanceUnavailable(failure: unknown): boolean {
  const message = failure instanceof Error ? failure.message : String(failure);
  return message.toLowerCase().includes(NO_CONTAINER_INSTANCE);
}

export class VeluneSandbox extends DurableObject<Env> {
  private readonly container: Container;
  private readonly id: string;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    if (!ctx.container || !ctx.id.name) throw new Error("Container binding requires a named sandbox");
    this.container = ctx.container;
    this.id = ctx.id.name;
    ctx.storage.sql.exec("CREATE TABLE IF NOT EXISTS config (key TEXT PRIMARY KEY, value TEXT NOT NULL)");
    if (this.container.running) {
      void ctx.blockConcurrencyWhile(async () => this.observeContainer());
    }
  }

  private load(key: string): string | undefined {
    return this.ctx.storage.sql.exec<{ value: string }>("SELECT value FROM config WHERE key = ?", key)
      .toArray()[0]?.value;
  }

  private save(key: string, value: string): void {
    this.ctx.storage.sql.exec("INSERT OR REPLACE INTO config VALUES (?, ?)", key, value);
  }

  private settings(): EnvironmentSettings {
    return JSON.parse(this.load("environment_settings") ?? "{}") as EnvironmentSettings;
  }

  private start(): boolean {
    if (this.container.running || this.startDeadline() > Date.now()) return false;
    this.save("start_deadline", String(Date.now() + START_WINDOW_MS));
    this.launchContainer();
    return true;
  }

  private startDeadline(): number {
    return Number(this.load("start_deadline") ?? 0);
  }

  private clearStart(): void {
    this.ctx.storage.sql.exec("DELETE FROM config WHERE key = 'start_deadline'");
  }

  private launchContainer(): void {
    const token = crypto.randomUUID() + crypto.randomUUID();
    this.save("daemon_token", token);
    try {
      this.container.start({
        enableInternet: true,
        env: { ...containerEnvironment(this.settings()), VELUNE_DAEMON_TOKEN: token },
      });
    } catch (failure) {
      this.clearStart();
      throw failure;
    }
    this.observeContainer();
  }

  private observeContainer(): void {
    const token = this.load("daemon_token");
    this.ctx.waitUntil(this.container.setInactivityTimeout(INACTIVITY_MS).catch((failure: unknown) => {
      if (!instanceUnavailable(failure)) console.error("sandbox_inactivity_timeout_failed", failure);
    }));
    this.ctx.waitUntil(this.container.monitor().then(
      () => this.containerExited(token),
      (failure: unknown) => this.containerExited(token, failure),
    ));
  }

  private async containerExited(token: string | undefined, failure?: unknown): Promise<void> {
    await this.ctx.blockConcurrencyWhile(async () => {
      if (token !== this.load("daemon_token")) return;
      const retryAt = Date.now() + START_RETRY_MS;
      if (retryAt < this.startDeadline() && instanceUnavailable(failure)) {
        await this.ctx.storage.setAlarm(retryAt);
        return;
      }
      this.clearStart();
      if (failure !== undefined) console.error("sandbox_container_failed", failure);
    });
  }

  private pendingStop(): StopRequest | undefined {
    const stored = this.load("pending_stop");
    return stored ? JSON.parse(stored) as StopRequest : undefined;
  }

  private async requestStop(action: StopRequest["action"]): Promise<SandboxStatus> {
    this.clearStart();
    const pending = { ...this.pendingStop(), action };
    this.save("pending_stop", JSON.stringify(pending));
    if (!this.container.running) return this.finishStop();
    await this.ctx.storage.setAlarm(Date.now() + 500);
    this.signalStop(pending);
    return this.register();
  }

  private async finishStop(): Promise<SandboxStatus> {
    const started = this.pendingStop()?.action === "restart" && this.start();
    this.ctx.storage.sql.exec("DELETE FROM config WHERE key = 'pending_stop'");
    return this.register(started);
  }

  private signalStop(pending: StopRequest): void {
    if (pending.signaledAt === undefined) {
      this.container.signal(15);
      this.save("pending_stop", JSON.stringify({ ...pending, signaledAt: Date.now() }));
    } else if (Date.now() - pending.signaledAt >= STOP_GRACE_MS) {
      this.container.signal(9);
    }
  }

  async alarm(): Promise<void> {
    await this.ctx.blockConcurrencyWhile(async () => {
      const pending = this.pendingStop();
      if (!pending) {
        const deadline = this.startDeadline();
        if (!this.container.running && deadline > Date.now()) {
          this.launchContainer();
        } else if (deadline <= Date.now()) {
          this.clearStart();
        }
        return;
      }
      if (!this.container.running) {
        await this.finishStop();
        return;
      }
      this.signalStop(pending);
      await this.ctx.storage.setAlarm(Date.now() + 500);
    });
  }

  private daemon(path: string, request?: Request): Promise<Response> {
    const forwarded = new Request(`http://container:${DAEMON_PORT}${path}`, request ?? {
      signal: AbortSignal.timeout(HEALTH_TIMEOUT_MS),
    });
    forwarded.headers.delete("Host");
    forwarded.headers.set("X-Velune-Daemon-Token", this.load("daemon_token") ?? "");
    return this.container.getTcpPort(DAEMON_PORT).fetch(forwarded);
  }

  private async health() {
    if (this.container.running) {
      try {
        const response = await this.daemon("/health");
        if (response.ok) {
          const health = await response.json<{ ok?: boolean; python3?: boolean; git?: boolean }>();
          if (health.ok === true) return health;
        } else {
          await response.body?.cancel();
        }
      } catch {
      }
    }
    return null;
  }

  private async register(started = false): Promise<SandboxStatus> {
    const stopping = this.pendingStop() !== undefined;
    const health = started || stopping ? null : await this.health();
    if (health && this.startDeadline() > 0) this.clearStart();
    const state = stopping ? "stopping"
      : health ? "running"
      : started || this.container.running || this.startDeadline() > Date.now() ? "starting" : "stopped";
    const status: SandboxStatus = {
      state,
      compute_profile: this.settings().computeProfile ?? null,
      bootstrap_ready: health?.python3 === true,
      resources_ready: health?.python3 === true && health.git === true,
      backend: "do_container",
      capabilities: { interactive_stdio: true, detached_sessions: true },
    };
    await registry(this.env).upsert(this.id, status);
    return status;
  }

  private async ready(): Promise<boolean> {
    const deadline = Date.now() + READY_WAIT_MS;
    while (this.container.running || this.startDeadline() > Date.now()) {
      if (await this.health()) return true;
      if (Date.now() >= deadline) break;
      await new Promise((resolve) => setTimeout(resolve, 200));
    }
    return false;
  }

  private async configure(request: Request): Promise<Response> {
    let settings: unknown;
    try {
      const reader = request.body?.getReader();
      if (!reader) return error(400, "invalid_environment_settings");
      const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: false });
      let body = "";
      let bytes = 0;
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        bytes += value.byteLength;
        if (bytes > SETTINGS_LIMIT) {
          await reader.cancel();
          return error(413, "environment_settings_too_large");
        }
        body += decoder.decode(value, { stream: true });
      }
      settings = JSON.parse(body + decoder.decode());
    } catch {
      return error(400, "invalid_environment_settings");
    }
    if (!validSettings(settings)) return error(400, "invalid_environment_settings");
    const encoded = JSON.stringify(settings);
    return this.ctx.blockConcurrencyWhile(async () => {
      this.save("environment_settings", encoded);
      await this.register();
      return new Response(null, { status: 204 });
    });
  }

  async fetch(request: Request): Promise<Response> {
    const { pathname } = new URL(request.url);
    switch (pathname) {
      case "/configure":
        return this.configure(request);
      case "/status":
        return this.ctx.blockConcurrencyWhile(async () => Response.json(await this.register()));
      case "/start":
        return this.ctx.blockConcurrencyWhile(async () => {
          if (this.pendingStop()) return error(409, "container_stopping");
          const status = await this.register(this.start());
          return Response.json(status, { status: status.state === "starting" ? 202 : 200 });
        });
      case "/stop":
      case "/restart":
        return this.ctx.blockConcurrencyWhile(async () => {
          const status = await this.requestStop(pathname === "/stop" ? "stop" : "restart");
          return Response.json(status, { status: status.state === "stopped" ? 200 : 202 });
        });
      case "/exec":
      case "/stream":
        const mayRun = await this.ctx.blockConcurrencyWhile(async () => {
          if (this.pendingStop()) return false;
          if (this.start()) await this.register(true);
          return true;
        });
        if (!mayRun) return error(409, "container_stopping");
        if (!await this.ready()) return error(503, "container_not_ready");
        return this.daemon(pathname === "/exec" ? "/exec" : "/ws/stream", request);
      case "/detached/inspect":
      case "/detached/terminate":
        if (this.container.running) return this.daemon(pathname, request);
        const reader = request.body?.getReader();
        if (reader) {
          let remaining = SETTINGS_LIMIT;
          for (let read = await reader.read(); !read.done; read = await reader.read()) {
            remaining -= read.value.byteLength;
            if (remaining < 0) {
              await reader.cancel();
              return error(413, "detached_request_too_large");
            }
          }
        }
        return Response.json({
          status: "missing", owned: false, guest_id: null, cursor: 0, head: 0,
          exit_code: null, terminal_reason: null,
        });
      default:
        return error(404, "sandbox_route_not_found");
    }
  }
}
