import assert from "node:assert/strict";
import test from "node:test";
import { cohubContentVersion, listSpacesAndSessions } from "../../resources/cohub_history.mjs";

test("historical Space references keep their groups without an account-wide runtime fanout", async () => {
  const calls = [];
  const sessions = Array.from({ length: 501 }, (_, i) => ({
    id: `s${i}`, spaceId: `old-${i}`, space: { name: `Old ${i}` },
  }));
  const client = {
    spaces: {
      async list({ cursor }) {
        return cursor
          ? { items: [{ id: "offline" }] }
          : { items: [{ id: "link" }], pageInfo: { hasMore: true, nextCursor: "next" } };
      },
      async getDefault() { return { space: { id: "default" } }; },
    },
    space(id) {
      return { async getRuntime() {
        calls.push(id);
        if (id === "offline") throw Object.assign(new Error("private"), { status: 403 });
        return id === "link" ? { kind: "local", runtimeId: "machine", online: true } : null;
      } };
    },
    user: {
      async listSessions({ cursor, limit }) {
        const offset = cursor ?? 0;
        const nextCursor = offset + limit;
        return {
          sessions: sessions.slice(offset, nextCursor), forks: [],
          pageInfo: { hasMore: nextCursor < sessions.length, nextCursor },
        };
      },
    },
  };
  for (const archived of [false, true]) {
    calls.length = 0;
    const page = await listSpacesAndSessions({ runtimeId: "account", archived }, client);
    assert.deepEqual(calls.sort(), ["default", "link", "offline"]);
    assert.equal(page.conversations.length, sessions.length);
    assert.equal(page.projects.length, sessions.length + 3);
    assert.equal(page.assignments["account:old-500/s500"], "old-500");
    const projects = new Map(page.projects.map((p) => [p.id, p.kind]));
    assert.equal(projects.get("old-500").runtime, null);
    assert.equal(projects.get("default").runtime.kind, "cloud");
    assert.equal(projects.get("link").runtime.runtimeId, "machine");
    assert.equal(projects.get("offline").runtime.reason, "accessDenied");
  }
});

test("a failed account session request does not retry an auth failure as a legacy fork request", async () => {
  let calls = 0;
  const client = {
    spaces: { list: async () => ({ items: [] }), getDefault: async () => null },
    user: { async listSessions() {
      calls++;
      throw Object.assign(new Error("denied"), { status: 401 });
    } },
  };
  await assert.rejects(listSpacesAndSessions({ runtimeId: "account" }, client));
  assert.equal(calls, 1);
});

test("Cohub read version is the same native turn content in directory and transcript", async () => {
  const answer = {id:"answer", sequence:7, status:"completed", userText:"Question", assistantText:"Answer"};
  const internal = {id:"summary", sequence:8, status:"completed", intent:"compact", assistantText:"Summary"};
  const queued = {id:"queued", sequence:9, status:"queued", userText:"Queued"};
  const version = cohubContentVersion([answer, internal, queued]);
  assert.deepEqual(version, {messageId:"cohub-assistant:answer", sequence:30, legacyUnixMs:null});
  assert.deepEqual(cohubContentVersion([answer, internal, queued], [
    {id:"cohub-assistant:answer"}, {id:"cohub-assistant:summary"},
  ]), version);
  const failure = {id:"failure", sequence:10, status:"failed", errorMessage:"Synthetic error", completedAt:"2020-01-01T00:00:00Z"};
  assert.equal(cohubContentVersion([answer, failure]).sequence, 43);
  const client = {
    spaces: {list: async () => ({items: []}), getDefault: async () => null},
    user: {listSessions: async () => ({sessions:[{id:"session", spaceId:"space", lastMessageId:"native-id"}], forks:[]})},
    space: () => ({session: () => ({turns:{listPaginated: async () => ({turns:[answer, internal, queued], hasMore:false})}})}),
  };
  const directory = await listSpacesAndSessions({runtimeId:"cohub"}, client);
  assert.deepEqual(directory.conversations[0].contentVersion, version);
});
