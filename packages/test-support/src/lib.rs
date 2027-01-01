use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(unix)]
pub mod cloudflare;
#[cfg(unix)]
mod pi;
#[cfg(unix)]
pub use pi::{pi_fixture_header, pi_fixture_session_id, write_pi_fixture};

pub const COHUB_PYTHON_NODE: &str = include_str!("../fixtures/cohub/python_node.sh");
pub const CODEX_MCP_SCRIPT: &str = include_str!("../fixtures/codex_mcp.py");

pub const HUNG_CAGE_PROBE: &str = include_str!("../fixtures/remote/hung_cage.sh");
pub const BOOTSTRAP_SSH: &str = include_str!("../fixtures/remote/bootstrap_ssh.sh");
pub const HUNG_SSH_PREPARATION: &str = include_str!("../fixtures/remote/hung_ssh.py");

mod temp_root;
pub use temp_root::TempRoot;

pub fn write_pi_three_turn_session(agent: &Path, workspace: &Path, model_url: &str) -> PathBuf {
    use serde_json::{Value, json};

    let (header, entries) = include_str!("../fixtures/pi/three-turns.jsonl")
        .split_once('\n')
        .unwrap();
    let mut header: Value = serde_json::from_str(header).unwrap();
    header["cwd"] = json!(workspace);
    let sessions = agent.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let source = sessions.join("three-turns.jsonl");
    fs::write(&source, format!("{header}\n{entries}")).unwrap();
    let provider = json!({
        "baseUrl": model_url, "api": "openai-completions", "apiKey": "synthetic",
        "models": [{"id": "alpha", "name": "Synthetic", "reasoning": false, "input": ["text"],
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
            "contextWindow": 32768, "maxTokens": 4096}]
    });
    fs::write(
        agent.join("models.json"),
        json!({"providers": {"synthetic": provider}}).to_string(),
    )
    .unwrap();
    source
}

pub fn wait_until(timeout: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if ready() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "invalid JSONL record")]
    fn jsonl_reader_rejects_partial_rows() {
        let root = TempRoot::new("partial-log");
        fs::write(root.join("test.jsonl"), b"{}\n{").unwrap();
        jsonl_records(root.path());
    }

    #[test]
    fn root_is_unique_canonical_and_removed_on_drop() {
        let first = TempRoot::new("support");
        let second = TempRoot::new("support");
        assert_ne!(first.path(), second.path());
        assert_eq!(first.path(), first.path().canonicalize().unwrap());
        let path = first.path().to_owned();
        drop(first);
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "no GUI host here; the fixture crate cannot depend on agent-runtime"
    )]
    fn executable_runs_and_markers_gate_waits() {
        let root = TempRoot::new("support-exec");
        let script = root.executable("bin/fake", "#!/bin/sh\nprintf ready > \"$1\"\n");
        assert!(!root.wait_for("marker", Duration::from_millis(20)));
        let status = std::process::Command::new(&script)
            .arg(root.join("marker"))
            .status()
            .unwrap();
        assert!(status.success());
        assert!(root.wait_for("marker", Duration::from_secs(1)));
        assert_eq!(root.read("marker"), "ready");
    }
}

/// Call after a durable barrier or shutdown. Panics on I/O errors, invalid
/// UTF-8 or invalid JSON on any line, including a malformed final line.
pub fn jsonl_records(directory: &Path) -> Vec<serde_json::Value> {
    let mut files = fs::read_dir(directory)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "jsonl"))
        .collect::<Vec<_>>();
    files.sort();
    let mut rows = Vec::new();
    for file in files {
        for line in fs::read_to_string(file).unwrap().lines() {
            rows.push(serde_json::from_str(line).expect("invalid JSONL record"));
        }
    }
    rows
}

#[path = "../../agent-runtime/src/execution/bootstrap/program.rs"]
mod bootstrap_program;
pub use bootstrap_program::PROGRAM as REMOTE_BOOTSTRAP;

pub fn cohub_resources() -> impl Iterator<Item = &'static str> {
    include_str!("../../agent-runtime/resource-scripts.txt")
        .lines()
        .filter(|name| name.starts_with("cohub_"))
}
