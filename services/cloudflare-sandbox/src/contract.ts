import type { VeluneSandboxRegistry } from "./registry";
import type { VeluneSandbox } from "./sandbox";
import type { ComputeProfile } from "./settings";

export interface Env {
  VELUNE_SANDBOX_TOKEN?: string;
  VELUNE_SANDBOX: DurableObjectNamespace<VeluneSandbox>;
  VELUNE_SANDBOX_REGISTRY: DurableObjectNamespace<VeluneSandboxRegistry>;
}

export type State = "running" | "starting" | "stopping" | "stopped";

export type SandboxStatus = {
  state: State;
  compute_profile: ComputeProfile | null;
  bootstrap_ready: boolean;
  resources_ready: boolean;
  backend: "do_container";
  capabilities: { interactive_stdio: true; detached_sessions: true };
};

export function error(status: number, code: string): Response {
  return Response.json({ error: code }, { status });
}
