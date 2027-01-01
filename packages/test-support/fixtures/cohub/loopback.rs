use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Stdio},
};

pub struct MockServer {
    child: Child,
    pub base_url: String,
    pub ws_url: String,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn node_binary() -> PathBuf {
    if let Ok(path) = std::env::var("VELUNE_TEST_NODE") {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "VELUNE_TEST_NODE 指向的 Node 不存在：{}",
            path.display()
        );
        return path;
    }
    for candidate in [
        "/opt/homebrew/bin/node",
        "/usr/local/bin/node",
        "/usr/bin/node",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return p;
        }
    }
    let output = velune_process::command("which")
        .arg("node")
        .output()
        .unwrap();
    PathBuf::from(String::from_utf8_lossy(&output.stdout).trim())
}

pub fn start_mock_server(node: &Path) -> MockServer {
    let script = include_str!("loopback.mjs");
    let mut child = velune_process::command(node)
        .args(["--input-type=module", "--eval", script])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let info: serde_json::Value = serde_json::from_str(&line).unwrap();
    MockServer {
        child,
        base_url: info["baseUrl"].as_str().unwrap().to_owned(),
        ws_url: info["wsUrl"].as_str().unwrap().to_owned(),
    }
}

pub fn stage_synthetic_cohub_sdk(resources: &Path, source: &Path) {
    for name in velune_test_support::cohub_resources() {
        fs::copy(source.join(name), resources.join(name)).unwrap();
    }
    let sdk_dir = resources.join("node_modules/@neta-art/cohub");
    fs::create_dir_all(sdk_dir.join("dist")).unwrap();

    fs::write(
        sdk_dir.join("package.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "name": "@neta-art/cohub",
            "version": "13.32.0",
            "type": "module",
            "exports": { ".": { "import": "./dist/index.js" } }
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        sdk_dir.join("dist/index.js"),
        r#"
import { appendFileSync, existsSync, readFileSync, watch } from "node:fs";

const connectionEvents = new URL("../../../../connection-events", import.meta.url);
const subscriptionLog = new URL("../../../../subscriptions", import.meta.url);

export function supportedThinkingLevels(model) {
  if (model?.reasoning !== true) return ["off"];
  return ["off", "low", "medium", "high"];
}

export function createCohubClient({ baseUrl, getAccessToken }) {
  async function request(path, init = {}) {
    const token = await getAccessToken();
    const res = await fetch(`${baseUrl}${path}`, {
      ...init,
      headers: {
        ...(init.headers || {}),
        Authorization: `Bearer ${token}`,
      },
    });
    if (!res.ok) {
      const err = new Error(`HTTP ${res.status}`);
      err.status = res.status;
      throw err;
    }
    return res.json();
  }
  return {
    user: {
      getMe: () => request("/api/me"),
      listSessions: ({ archived } = {}) => request(`/api/me/sessions?archived=${archived || "exclude"}`),
      getSession: (id) => request(`/api/sessions/${id}`),
    },
    spaces: {
      list: () => request("/api/spaces"),
      getDefault: () => request("/api/spaces/default"),
      ensureHome: () => request("/api/me/spaces/home", { method: "POST" }),
      getOwnedBySlug: (slug) => request(`/api/me/spaces/by-slug/${slug}`),
    },
    models: {
      list: ({ spaceId }) => request(`/api/models?spaceId=${spaceId}`),
    },
    publicAssets: {
      uploadChatAttachment: async () => ({ publicUrl: "https://public.cohub.live/img.webp" }),
    },
    space(spaceId) {
      return {
        sessions: {
          list: ({ ids, includeForks, archived }) => request(`/api/spaces/${spaceId}/sessions?${new URLSearchParams({
            ids: ids.join(","), includeForks: includeForks ? "1" : "0", archived,
          })}`),
        },
        prompt: (body) => request(`/api/spaces/${spaceId}/prompt`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
        }),
        session(sessionId) {
          return {
            get: () => request(`/api/sessions/${sessionId}`),
            turn: (turnId) => ({
              fork: (body) => request(`/api/sessions/${sessionId}/turns/${turnId}/fork`, {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(body),
              }),
            }),
            rename: (title) => request(`/api/sessions/${sessionId}`, {
              method: "PATCH",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ title }),
            }),
            archive: () => request(`/api/sessions/${sessionId}/archive`, { method: "PUT" }),
            unarchive: () => request(`/api/sessions/${sessionId}/archive`, { method: "DELETE" }),
            steerTurn: (id) => request(`/api/spaces/${spaceId}/sessions/${sessionId}/turns/${id}/steer`, { method: "POST" }),
            cancelTurn: (id) => request(`/api/spaces/${spaceId}/sessions/${sessionId}/turns/${id}/cancel`, { method: "POST" }),
            abort: (body) => request(`/api/sessions/${sessionId}/abort`, {
              method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
            }),
            subscribeGeneration(handlers, options) {
              if (existsSync(connectionEvents)) appendFileSync(subscriptionLog, JSON.stringify(options) + "\n");
              globalThis.__cohubMockHandlers = handlers;
              return () => { globalThis.__cohubMockHandlers = null; };
            },
            turns: {
              listPaginated: ({ cursor } = {}) => request(`/api/sessions/${sessionId}/turns` +
                (cursor == null ? "" : `?cursor=${encodeURIComponent(cursor)}`)),
              get: (id) => request(`/api/sessions/${sessionId}/turns/${id}`),
              streamSnapshot: async () => ({ snapshot: null }),
              intermediate: {
                get: async (turnId, key) => {
                  const { urls } = await request(`/api/sessions/${sessionId}/turns/${turnId}/signed-urls`, { method: "POST" });
                  const r = await fetch(urls[key]);
                  return r.json();
                },
                listToolCalls: async (turnId, messages) => {
                  const map = new Map();
                  const { urls } = await request(`/api/sessions/${sessionId}/turns/${turnId}/signed-urls`, { method: "POST" });
                  for (const msg of messages) {
                    if (msg.toolCallsObjectKey) {
                      const r = await fetch(urls[msg.toolCallsObjectKey]);
                      map.set(msg.id, await r.json());
                    }
                  }
                  return map;
                },
              },
            },
          };
        },
      };
    },
    onConnection(handler) {
      if (!existsSync(connectionEvents)) return () => {};
      let previous = readFileSync(connectionEvents, "utf8");
      // Watch the directory: TempRoot::write replaces the file by rename, which ends a file watch.
      const watcher = watch(new URL("./", connectionEvents), (_, name) => {
        if (name !== "connection-events") return;
        const next = readFileSync(connectionEvents, "utf8");
        if (!next || next === previous) return;
        previous = next;
        handler({ state: "closed" });
        handler({ state: "open" });
      });
      queueMicrotask(() => handler({ state: "open" }));
      return () => watcher.close();
    },
    async disconnect() {},
  };
}
"#,
    )
    .unwrap();
}

impl MockServer {
    pub fn testing(&self, action: &str) -> serde_json::Value {
        let output = velune_process::command(node_binary())
            .args([
                "-e",
                "fetch(process.argv[1], {method:'POST', headers:{Authorization:'Bearer refreshed-token'}}).then(async r => {if (!r.ok) throw Error(r.status); console.log(await r.text())})",
                &format!("{}/api/testing/{action}", self.base_url),
            ])
            .output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}
