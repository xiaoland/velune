import { DurableObject } from "cloudflare:workers";
import type { Env, SandboxStatus, State } from "./contract";
import type { ComputeProfile } from "./settings";

export function registry(env: Env) {
  return env.VELUNE_SANDBOX_REGISTRY.getByName("registry");
}

export class VeluneSandboxRegistry extends DurableObject<Env> {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS sandboxes (
      id TEXT PRIMARY KEY, state TEXT NOT NULL, updated_at_unix_ms INTEGER NOT NULL,
      compute_profile TEXT, backend TEXT NOT NULL
    )`);
  }

  upsert(id: string, status: SandboxStatus): void {
    this.ctx.storage.sql.exec(
      `INSERT INTO sandboxes VALUES (?, ?, ?, ?, ?)
       ON CONFLICT(id) DO UPDATE SET state = excluded.state,
         updated_at_unix_ms = excluded.updated_at_unix_ms,
         compute_profile = excluded.compute_profile, backend = excluded.backend`,
      id, status.state, Date.now(),
      status.compute_profile === null ? null : JSON.stringify(status.compute_profile), status.backend,
    );
  }

  list() {
    return this.ctx.storage.sql.exec<{
      id: string; state: State; updated_at_unix_ms: number; compute_profile: string | null; backend: string;
    }>("SELECT * FROM sandboxes ORDER BY id").toArray().map((row) => ({
      ...row,
      compute_profile: row.compute_profile === null ? null : JSON.parse(row.compute_profile) as ComputeProfile,
    }));
  }
}
