import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { refreshAccessToken } from "../../resources/cohub_auth.mjs";
import { resolveCohubConfig } from "../../resources/cohub_sdk.mjs";

test("explicit config directory overrides discovery environment and preserves CLI auth filenames", (t) => {
  const saved = process.env.COHUB_CONFIG_DIR;
  t.after(() => {
    if (saved === undefined) delete process.env.COHUB_CONFIG_DIR;
    else process.env.COHUB_CONFIG_DIR = saved;
  });
  const configDir = join(tmpdir(), "cohub-discovered");
  const explicit = join(tmpdir(), "cohub-explicit");
  process.env.COHUB_CONFIG_DIR = configDir;
  assert.equal(resolveCohubConfig().authFilePath, join(configDir, "auth.json"));
  assert.equal(resolveCohubConfig({ configDir: explicit }).authFilePath, join(explicit, "auth.json"));
});

test("concurrent refreshes exchange a rotating token once and preserve its OAuth binding", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "velune-cohub-auth-test-"));
  t.after(() => rm(directory, { recursive: true }));
  const config = resolveCohubConfig({ configDir: directory, apiBaseUrl: "https://custom.example/" });
  assert.equal(config.authFilePath, join(directory,
    `auth.${createHash("sha256").update("https://custom.example").digest("hex")}.json`));
  const previous = {
    accessToken: "test-access",
    refreshToken: "test-refresh",
    issuer: "https://issuer.example",
    clientId: "original-client",
    resource: "https://resource.example",
    scope: "openid profile offline_access",
    updatedAt: 1,
  };
  await writeFile(config.authFilePath, JSON.stringify(previous));
  const exchange = t.mock.method(globalThis, "fetch", async (url, { body }) => {
    assert.equal(url, "https://issuer.example/oidc/token");
    for (const [field, value] of Object.entries({
      client_id: previous.clientId,
      resource: previous.resource,
      scope: previous.scope,
    })) assert.equal(body.get(field), value);
    return Response.json({ access_token: "new-access", refresh_token: "new-refresh",
      token_type: "Bearer", expires_in: 3600 });
  });
  assert.deepEqual(await Promise.all([
    refreshAccessToken(config, previous), refreshAccessToken(config, previous),
  ]), ["new-access", "new-access"]);
  assert.equal(exchange.mock.callCount(), 1);
  const saved = JSON.parse(await readFile(config.authFilePath));
  assert.equal(saved.issuer, previous.issuer);
  assert.equal(saved.clientId, previous.clientId);
  assert.equal(saved.scope, previous.scope);
  assert.equal(saved.resource, previous.resource);
});
