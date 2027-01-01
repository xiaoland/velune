import { error } from "./contract";
import type { Env } from "./contract";
import { registry } from "./registry";

const API = "/v1/sandboxes";
const SANDBOX_ROUTE = /^\/v1\/sandboxes\/([a-zA-Z0-9_-]{1,128})\/(status|start|stop|restart|configure|exec|stream|detached\/(?:inspect|terminate))$/;
const encoder = new TextEncoder();

async function authenticated(request: Request, secret: string): Promise<boolean> {
  const token = /^Bearer ([!-~]+)$/i.exec(request.headers.get("Authorization") ?? "")?.[1];
  if (token === undefined) return false;
  const [given, expected] = await Promise.all(
    [token, secret].map((value) => crypto.subtle.digest("SHA-256", encoder.encode(value))),
  );
  return crypto.subtle.timingSafeEqual(given, expected);
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    try {
      const secret = env.VELUNE_SANDBOX_TOKEN;
      if (!secret) return error(503, "sandbox_token_unconfigured");
      if (!await authenticated(request, secret)) {
        return new Response(null, { status: 401, headers: { "WWW-Authenticate": "Bearer" } });
      }
      const { pathname } = new URL(request.url);
      if (pathname === API) {
        if (request.method !== "GET") return error(405, "method_not_allowed");
        return Response.json({ sandboxes: await registry(env).list() });
      }
      const route = SANDBOX_ROUTE.exec(pathname);
      if (!route) return error(404, "sandbox_route_not_found");
      const [, id, operation] = route;
      if (request.method !== (operation === "status" || operation === "stream" ? "GET" : "POST")) {
        return error(405, "method_not_allowed");
      }
      if (operation === "stream" && request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
        return error(426, "websocket_upgrade_required");
      }
      const forwarded = new Request(`https://sandbox/${operation}`, request);
      forwarded.headers.delete("Authorization");
      return await env.VELUNE_SANDBOX.getByName(id).fetch(forwarded);
    } catch {
      return error(502, "sandbox_unavailable");
    }
  },
} satisfies ExportedHandler<Env>;
