type ProxySettings = Partial<Record<"httpProxy" | "httpsProxy" | "allProxy" | "noProxy", string | null>>;
export type ComputeProfile = Partial<{
  instanceType: "lite" | "basic" | "standard-1" | null;
  cpuCores: number | null;
  memoryMib: number | null;
  diskGib: number | null;
}>;
export type EnvironmentSettings = Partial<{
  proxy: ProxySettings | null;
  timezone: string | null;
  locale: string | null;
  computeProfile: ComputeProfile | null;
}>;

const PROXY_NAMES = {
  httpProxy: "HTTP_PROXY",
  httpsProxy: "HTTPS_PROXY",
  allProxy: "ALL_PROXY",
  noProxy: "NO_PROXY",
} as const;
const CONTROL = /\p{Cc}/u;
const TOKEN = /^[^\s\p{Cc}]+$/u;

function objectWithKeys(value: unknown, keys: readonly string[]): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    && Object.keys(value).every((key) => keys.includes(key));
}

function optional<T>(value: unknown, valid: (value: unknown) => value is T): value is T | null | undefined {
  return value == null || valid(value);
}

function token(value: unknown): value is string {
  return typeof value === "string" && TOKEN.test(value);
}

function proxyUrl(value: unknown): value is string {
  if (!token(value) || !value.includes("://")) return false;
  try {
    const url = new URL(value);
    return url.hostname !== "" && /^(http|https|socks4|socks4a|socks5|socks5h):$/.test(url.protocol);
  } catch {
    return false;
  }
}

function proxy(value: unknown): value is ProxySettings {
  return objectWithKeys(value, Object.keys(PROXY_NAMES))
    && optional(value.httpProxy, proxyUrl)
    && optional(value.httpsProxy, proxyUrl)
    && optional(value.allProxy, proxyUrl)
    && optional(value.noProxy, (v): v is string => typeof v === "string" && !CONTROL.test(v));
}

function profile(value: unknown): value is ComputeProfile {
  return objectWithKeys(value, ["instanceType", "cpuCores", "memoryMib", "diskGib"])
    && (value.instanceType == null || ["lite", "basic", "standard-1"].some((type) => type === value.instanceType))
    && [value.cpuCores, value.memoryMib, value.diskGib].every((v) =>
      v == null || (typeof v === "number" && Number.isInteger(v) && v > 0 && v <= 0xffff_ffff));
}

export function validSettings(value: unknown): value is EnvironmentSettings {
  return objectWithKeys(value, ["proxy", "timezone", "locale", "computeProfile"])
    && optional(value.proxy, proxy)
    && optional(value.timezone, token)
    && optional(value.locale, (v): v is string => typeof v === "string" && /^[a-zA-Z0-9_.@-]+$/.test(v))
    && optional(value.computeProfile, profile);
}

export function containerEnvironment(settings: EnvironmentSettings): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [key, name] of Object.entries(PROXY_NAMES) as [keyof ProxySettings, string][]) {
    const value = settings.proxy?.[key];
    if (value != null) env[name] = env[name.toLowerCase()] = value;
  }
  if (settings.timezone != null) env.TZ = settings.timezone;
  if (settings.locale != null) env.LANG = env.LC_ALL = settings.locale;
  return env;
}
