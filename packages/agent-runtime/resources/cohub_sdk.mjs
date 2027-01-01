import { createHash } from "node:crypto";
import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";

const DEFAULT_API_BASE_URL = "https://api.cohub.live";
const DEFAULT_WS_URL = "wss://gateway.cohub.live/ws";
const DEFAULT_ISSUER = "https://auth.neta.art";
const DEFAULT_CLIENT_ID = "f8d26cdlwx85b0e5l3om2";
const DEFAULT_RESOURCE = "https://api.talesofai";
const DEFAULT_SCOPE = "openid profile email offline_access";

function fail(code, context, cause) {
  const detail = cause ? `${context}\nCaused by: ${cause.message ?? String(cause)}` : context;
  const error = new Error(detail, { cause });
  error.code = code;
  throw error;
}

export function assertNodeVersion(minimumMajor = 24) {
  const major = Number.parseInt((process.versions?.node ?? "0").split(".")[0], 10);
  if (!Number.isFinite(major) || major < minimumMajor) {
    fail(
      "node_version_unsupported",
      `Cohub 需要 Node.js ${minimumMajor}+（当前为 ${process.versions?.node ?? "unknown"}）`,
    );
  }
}

export function loadCohubSdk() {
  assertNodeVersion();
  return import("./node_modules/@neta-art/cohub/dist/index.js");
}

function normalizeUrl(value, fallback) {
  const raw = typeof value === "string" ? value.trim() : "";
  return (raw || fallback).replace(/\/+$/, "");
}

function nonEmpty(value, fallback) {
  const raw = typeof value === "string" ? value.trim() : "";
  return raw || fallback;
}

export function resolveCohubConfig(options = {}) {
  const configDir = nonEmpty(options.configDir,
    nonEmpty(process.env.COHUB_CONFIG_DIR, join(homedir(), ".config", "cohub")));
  if (!isAbsolute(configDir) || configDir.includes("\0")) {
    fail("invalid_configuration", `Cohub 配置目录无效: ${configDir}`);
  }
  const apiBaseUrl = normalizeUrl(options.apiBaseUrl, DEFAULT_API_BASE_URL);
  const wsUrl = normalizeUrl(options.wsUrl, DEFAULT_WS_URL);
  const issuer = normalizeUrl(options.authIssuer, DEFAULT_ISSUER);
  const clientId = nonEmpty(options.authClientId, DEFAULT_CLIENT_ID);
  const resource = nonEmpty(options.authResource, DEFAULT_RESOURCE);
  const scope = nonEmpty(options.authScope, DEFAULT_SCOPE);

  const normalizedDefault = DEFAULT_API_BASE_URL.replace(/\/+$/, "");
  const suffix = apiBaseUrl === normalizedDefault
    ? ""
    : `.${createHash("sha256").update(apiBaseUrl).digest("hex")}`;

  return {
    configDir,
    apiBaseUrl,
    wsUrl,
    issuer,
    clientId,
    resource,
    scope,
    authFilePath: join(configDir, `auth${suffix}.json`),
    deviceCodePath: join(configDir, `device-code${suffix}.json`),
  };
}
