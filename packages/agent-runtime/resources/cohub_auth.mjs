import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { mkdir, readdir, rm, rmdir, stat, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { assertNodeVersion, loadCohubSdk, resolveCohubConfig } from "./cohub_sdk.mjs";

const EXPIRY_SKEW_MS = 5 * 60 * 1000;

function readJson(path) {
  if (!existsSync(path)) return null;
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch {
    return null;
  }
}

function writePrivateJson(path, value) {
  mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
  const temporary = `${path}.${randomUUID()}.tmp`;
  try {
    writeFileSync(temporary, `${JSON.stringify(value, null, 2)}\n`, {
      encoding: "utf8",
      mode: 0o600,
      flag: "wx",
    });
    renameSync(temporary, path);
  } finally {
    rmSync(temporary, { force: true });
  }
}

function removeIfExists(path) {
  if (existsSync(path)) rmSync(path, { force: true });
}

async function formPost(url, params, cancellation) {
  const timeout = AbortSignal.timeout(15_000);
  const response = await fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: params,
    signal: cancellation ? AbortSignal.any([timeout, cancellation]) : timeout,
  });
  const contentType = response.headers.get("content-type") ?? "";
  const data = contentType.includes("application/json")
    ? await response.json().catch(() => null)
    : await response.text().catch(() => null);
  return { response, data };
}

function authErrorCode(data) {
  if (typeof data !== "object" || data === null) return null;
  return typeof data.error === "string" ? data.error : null;
}

function isUnrecoverableRefreshError(data) {
  const code = authErrorCode(data);
  return code === "invalid_grant" || code === "invalid_token";
}

function toSession(token, config, previous) {
  if (typeof token?.access_token !== "string" || !token.access_token.trim()) {
    throw new Error("无效的认证响应：缺少 access_token");
  }
  const expiresIn = Number(token.expires_in);
  if (!Number.isFinite(expiresIn) || expiresIn <= 0) {
    throw new Error("无效的认证响应：expires_in 无效");
  }
  if (token.token_type && token.token_type !== "Bearer") {
    throw new Error(`不支持的令牌类型: ${token.token_type}`);
  }
  const refreshToken =
    typeof token.refresh_token === "string" && token.refresh_token.trim()
      ? token.refresh_token
      : previous?.refreshToken;
  if (!refreshToken) {
    throw new Error("OIDC 服务未返回 refresh_token");
  }
  const now = Date.now();
  return {
    schemaVersion: 1,
    env: "prod",
    baseUrl: config.apiBaseUrl,
    issuer: config.issuer,
    clientId: config.clientId,
    resource: config.resource,
    scope: token.scope ?? config.scope,
    tokenType: "Bearer",
    accessToken: token.access_token,
    refreshToken,
    idToken: token.id_token ?? previous?.idToken,
    accessTokenExpiresAt: now + expiresIn * 1000,
    createdAt: previous?.createdAt ?? now,
    updatedAt: now,
  };
}

async function withSessionLock(config, action) {
  const lock = `${config.authFilePath}.refresh.lock`;
  const owner = `${lock}/${randomUUID()}`;
  await mkdir(config.configDir, { recursive: true, mode: 0o700 });
  const deadline = Date.now() + 20_000;
  while (true) {
    try {
      await mkdir(lock, { mode: 0o700 });
      break;
    } catch (error) {
      if (error.code !== "EEXIST") throw error;
      if (Date.now() >= deadline) throw new Error("等待 Cohub 凭据锁超时");
      try {
        const entries = await readdir(lock);
        if (entries.length === 1) {
          const previousOwner = `${lock}/${entries[0]}`;
          if (Date.now() - (await stat(previousOwner)).mtimeMs > 300_000) {
            await rm(previousOwner);
            await rmdir(lock);
            continue;
          }
        }
      } catch (error) {
        if (!["ENOENT", "ENOTEMPTY", "EEXIST"].includes(error.code)) throw error;
      }
      await delay(100);
    }
  }
  try {
    await writeFile(owner, "", { mode: 0o600, flag: "wx" });
    return await action();
  } finally {
    await rm(owner, { force: true });
    await rmdir(lock);
  }
}

async function performRefresh(config, session) {
  const params = new URLSearchParams({
    grant_type: "refresh_token",
    client_id: session.clientId || config.clientId,
    refresh_token: session.refreshToken,
  });
  const resource = session.resource || config.resource;
  if (resource) params.set("resource", resource);
  params.set("scope", session.scope || config.scope);
  const issuer = (session.issuer || config.issuer).replace(/\/+$/, "");
  const { response, data } = await formPost(`${issuer}/oidc/token`, params);
  const current = readJson(config.authFilePath);
  if (current?.refreshToken !== session.refreshToken || current.updatedAt !== session.updatedAt) {
    return current?.accessToken || null;
  }
  if (!response.ok) {
    if (isUnrecoverableRefreshError(data)) {
      removeIfExists(config.authFilePath);
      const err = new Error("Cohub 登录已失效，请重新登录");
      err.code = "auth_expired";
      throw err;
    }
    const err = new Error(`刷新 Cohub 令牌失败（HTTP ${response.status}）`);
    err.code = "auth_refresh_failed";
    throw err;
  }
  const updated = toSession(data, {
    ...config,
    issuer,
    clientId: params.get("client_id"),
    resource,
    scope: params.get("scope"),
  }, session);
  writePrivateJson(config.authFilePath, updated);
  return updated.accessToken;
}

export async function refreshAccessToken(config, previous) {
  if (!previous?.refreshToken) return null;
  return withSessionLock(config, async () => {
    const session = readJson(config.authFilePath);
    if (!session?.refreshToken) return null;
    if (session.refreshToken !== previous.refreshToken || session.updatedAt !== previous.updatedAt) {
      return session.accessToken || null;
    }
    return performRefresh(config, session);
  });
}

export async function resolveAccessToken(config, { forceRefresh = false } = {}) {
  const session = readJson(config.authFilePath);
  if (!session || typeof session.accessToken !== "string") return null;
  const expiresAt = Number(session.accessTokenExpiresAt ?? 0);
  if (!forceRefresh && session.accessToken && expiresAt - Date.now() > EXPIRY_SKEW_MS) {
    return session.accessToken;
  }
  if (!session.refreshToken) {
    return forceRefresh ? null : session.accessToken || null;
  }
  return refreshAccessToken(config, session);
}

export async function createAuthedCohubClient(request) {
  const sdk = await loadCohubSdk();
  const config = resolveCohubConfig(request);
  const client = sdk.createCohubClient({
    baseUrl: config.apiBaseUrl,
    websocket: { url: config.wsUrl },
    getAccessToken: async (options) => {
      const token = await resolveAccessToken(config, {
        forceRefresh: options?.forceRefresh === true,
      });
      if (!token) {
        const err = new Error("Cohub 尚未登录，请在运行时设置中完成登录");
        err.code = "not_authenticated";
        throw err;
      }
      return token;
    },
  });
  return { client, sdk, config };
}

function formatAccountLabel(me) {
  const profile = me?.profile ?? {};
  const displayName = typeof profile.displayName === "string" ? profile.displayName.trim() : "";
  const username = typeof profile.username === "string" ? profile.username.trim() : "";
  const email = typeof me?.email === "string" ? me.email.trim() : "";
  if (displayName && username) return `${displayName} (@${username})`;
  return displayName || (username ? `@${username}` : "") || email || me?.uuid || null;
}

export async function inspectAuth(request) {
  const config = resolveCohubConfig(request);
  assertNodeVersion();
  const session = readJson(config.authFilePath);
  if (!session || typeof session.accessToken !== "string") {
    return {
      configured: false,
      accountLabel: null,
      username: null,
      endpoint: config.apiBaseUrl,
      canLogin: true,
      canLogout: false,
      detail: null,
    };
  }
  try {
    const { client } = await createAuthedCohubClient(request);
    const me = await client.user.getMe();
    return {
      configured: true,
      accountLabel: formatAccountLabel(me),
      username: me?.profile?.username ?? null,
      endpoint: config.apiBaseUrl,
      canLogin: true,
      canLogout: true,
      detail: null,
    };
  } catch (error) {
    const status = error?.status ?? error?.statusCode;
    if (status === 401 || status === 403 ||
        ["auth_expired", "auth_refresh_failed", "not_authenticated"].includes(error?.code)) {
      return {
        configured: false,
        accountLabel: null,
        username: null,
        endpoint: config.apiBaseUrl,
        canLogin: true,
        canLogout: existsSync(config.authFilePath),
        detail: status === 401 || status === 403
          ? "Cohub 会话凭据已失效，请重新登录"
          : error.message,
      };
    }
    return {
      configured: true,
      accountLabel: null,
      username: null,
      endpoint: config.apiBaseUrl,
      canLogin: true,
      canLogout: true,
      detail: `已保存登录凭据，但无法连接 ${config.apiBaseUrl}：${error?.message ?? String(error)}`,
    };
  }
}

export async function logoutAuth(request) {
  const config = resolveCohubConfig(request);
  assertNodeVersion();
  if (existsSync(config.configDir)) {
    await withSessionLock(config, async () => {
      const session = readJson(config.authFilePath);
      if (session?.refreshToken) {
        const issuer = (session.issuer || config.issuer).replace(/\/+$/, "");
        const params = new URLSearchParams({
          token: session.refreshToken,
          token_type_hint: "refresh_token",
          client_id: session.clientId || config.clientId,
        });
        await formPost(`${issuer}/oidc/token/revocation`, params).catch(() => null);
      }
      removeIfExists(config.authFilePath);
      removeIfExists(config.deviceCodePath);
    });
  }
  return {
    configured: false,
    accountLabel: null,
    username: null,
    endpoint: config.apiBaseUrl,
    canLogin: true,
    canLogout: false,
    detail: null,
  };
}

function emitEvent(event) {
  process.stdout.write(`${JSON.stringify(event)}\n`);
}

async function runDeviceLogin(request) {
  const config = resolveCohubConfig(request);
  assertNodeVersion();
  const controller = new AbortController();
  const { signal } = controller;
  const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
  rl.on("line", (line) => {
    try {
      const message = JSON.parse(line);
      if (message?.type === "cancel") controller.abort();
    } catch {
    }
  });
  rl.on("close", () => controller.abort());

  try {
    const reqParams = new URLSearchParams({
      client_id: config.clientId,
      scope: config.scope,
    });
    if (config.resource) reqParams.set("resource", config.resource);
    const { response, data } = await formPost(`${config.issuer}/oidc/device/auth`, reqParams, signal);
    signal.throwIfAborted();
    if (!response.ok || typeof data !== "object" || !data) {
      const desc = data?.error_description || data?.error || `HTTP ${response.status}`;
      emitEvent({ type: "result", ok: false, error: `无法发起 Cohub 登录：${desc}`, cancelled: false });
      return;
    }
    const deviceCode = data.device_code;
    const userCode = data.user_code;
    const verificationUri = data.verification_uri;
    const verificationUriComplete = data.verification_uri_complete || verificationUri;
    const expiresIn = Number(data.expires_in);
    let intervalSeconds = Math.ceil(Number(data.interval ?? 5));
    const expiresAt = Date.now() + expiresIn * 1000;

    if (![deviceCode, userCode, verificationUri, verificationUriComplete]
      .every((value) => typeof value === "string" && value.trim()) ||
      !Number.isSafeInteger(expiresAt) || expiresIn <= 0 ||
      !Number.isSafeInteger(intervalSeconds) || intervalSeconds < 1 || intervalSeconds > 2_147_483) {
      emitEvent({ type: "result", ok: false, error: "Cohub 登录服务未返回有效的设备授权码", cancelled: false });
      return;
    }

    emitEvent({
      type: "notify",
      notification: {
        kind: "device_code",
        id: null,
        text: `请在浏览器完成 Cohub 登录授权（设备码：${userCode}）`,
        url: verificationUriComplete,
        instructions: `请在浏览器中打开链接并输入或确认授权码：${userCode}`,
        userCode,
        verificationUri,
        pollIntervalSeconds: intervalSeconds,
        expiresAtUnixMs: expiresAt,
      },
    });

    while (Date.now() < expiresAt) {
      await delay(Math.min(intervalSeconds * 1000, expiresAt - Date.now()), undefined, { signal });
      if (Date.now() >= expiresAt) break;
      const pollParams = new URLSearchParams({
        grant_type: "urn:ietf:params:oauth:grant-type:device_code",
        client_id: config.clientId,
        device_code: deviceCode,
      });
      if (config.resource) pollParams.set("resource", config.resource);
      const polled = await formPost(`${config.issuer}/oidc/token`, pollParams, signal);
      signal.throwIfAborted();
      if (polled.response.ok) {
        const saved = toSession(polled.data, config, undefined);
        await withSessionLock(config, () => {
          signal.throwIfAborted();
          writePrivateJson(config.authFilePath, saved);
          removeIfExists(config.deviceCodePath);
        });
        emitEvent({ type: "result", ok: true, error: null, cancelled: false });
        return;
      }
      const code = authErrorCode(polled.data);
      if (code === "authorization_pending") continue;
      if (code === "slow_down") {
        intervalSeconds += 5;
        continue;
      }
      if (code === "expired_token") {
        emitEvent({ type: "result", ok: false, error: "设备授权码已过期，请重试", cancelled: false });
        return;
      }
      if (code === "access_denied") {
        emitEvent({ type: "result", ok: false, error: "已拒绝授权", cancelled: true });
        return;
      }
      const desc = polled.data?.error_description || code || `HTTP ${polled.response.status}`;
      emitEvent({ type: "result", ok: false, error: `Cohub 登录失败：${desc}`, cancelled: false });
      return;
    }
    emitEvent({ type: "result", ok: false, error: "Cohub 登录超时，请重试", cancelled: false });
  } catch (error) {
    if (!signal.aborted) throw error;
    emitEvent({ type: "result", ok: false, error: null, cancelled: true });
  } finally {
    rl.close();
  }
}

async function main() {
  const args = process.argv.slice(2);
  const requestArgIndex = args.indexOf("--request-json");
  let request;
  if (requestArgIndex >= 0 && args[requestArgIndex + 1]) {
    request = JSON.parse(args[requestArgIndex + 1]);
  } else {
    let raw = "";
    for await (const chunk of process.stdin) raw += chunk;
    request = JSON.parse(raw);
  }
  if (request.operation === "login" || request.operation === "start") {
    await runDeviceLogin(request);
    return;
  }
  if (request.operation === "inspect") {
    process.stdout.write(JSON.stringify(await inspectAuth(request)));
    return;
  }
  if (request.operation === "logout") {
    process.stdout.write(JSON.stringify(await logoutAuth(request)));
    return;
  }
  throw new Error(`Unsupported auth operation: ${request.operation}`);
}

const isEntrypoint = process.argv[1]?.endsWith("cohub_auth.mjs");
if (isEntrypoint) {
  main().catch((error) => {
    const code = error?.code ?? "auth_failed";
    const message = error?.message ?? String(error);
    if (process.argv.includes("--stream-events")) {
      emitEvent({ type: "result", ok: false, error: message, cancelled: false });
    } else {
      process.stderr.write(`${code}: ${message}\n`);
    }
    process.exitCode = 1;
  });
}
