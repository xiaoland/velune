use std::{collections::BTreeMap, path::Path};

#[cfg(unix)]
use serde_json::Value;

pub(crate) const DATABASE: &str = ".codex-global-state.sqlite";

#[cfg(not(unix))]
pub(crate) fn read_codex_drafts(_home: &Path) -> Option<BTreeMap<String, Option<String>>> {
    None
}

/// Missing or unrepresentable entries are distinct from a confirmed empty draft.
#[cfg(unix)]
pub(crate) fn read_codex_drafts(home: &Path) -> Option<BTreeMap<String, Option<String>>> {
    let value: String = crate::read_only_database::read(&home.join(DATABASE), |db| {
        db.query_row(
            "SELECT value FROM settings WHERE scope = 'atom' AND key = 'composer-prompt-drafts-v2'",
            [],
            |row| row.get(0),
        )
    })?;
    let value: Value = serde_json::from_str(&value).ok()?;
    Some(
        value
            .as_object()?
            .iter()
            .filter_map(|(key, value)| {
                let id = key.strip_prefix("local:")?;
                crate::local::agent_uri::uuid(id).then(|| (id.to_ascii_lowercase(), decode(value)))
            })
            .collect(),
    )
}

#[cfg(all(test, unix))]
fn read_codex(home: &Path, id: &str) -> Option<String> {
    read_codex_drafts(home)?
        .remove(id)
        .unwrap_or_else(|| Some(String::new()))
}

#[cfg(unix)]
fn decode(value: &Value) -> Option<String> {
    let value = value.get("draft").unwrap_or(value);
    if let Some(draft) = value.as_object() {
        // Other fields may carry mentions, pull requests or other structured context.
        if !draft.iter().all(|(key, value)| {
            key == "prompt"
                || (key == "pullRequestChecks" && value.as_array().is_some_and(Vec::is_empty))
        }) {
            return None;
        }
    }
    let prompt = value.get("prompt").unwrap_or(value);
    let text = if let Some(text) = prompt.as_str() {
        text.to_owned()
    } else {
        text_document(prompt.get("document")?)?
    };
    Some(if text.trim().is_empty() {
        String::new()
    } else {
        text
    })
}

#[cfg(unix)]
fn text_document(doc: &Value) -> Option<String> {
    if doc["type"] != "doc" {
        return None;
    }
    let mut paragraphs = Vec::new();
    for block in doc["content"].as_array()? {
        if block["type"] != "paragraph" {
            return None;
        }
        let mut line = String::new();
        if let Some(content) = block.get("content") {
            for span in content.as_array()? {
                if span.get("marks").is_some() {
                    return None;
                }
                match span["type"].as_str()? {
                    "text" => line.push_str(span["text"].as_str()?),
                    "hard_break" => line.push('\n'),
                    _ => return None,
                }
            }
        }
        paragraphs.push(line);
    }
    Some(paragraphs.join("\n"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rusqlite::Connection;

    const THREAD: &str = "01910000-0000-7000-8000-000000000001";
    const OTHER: &str = "01910000-0000-7000-8000-000000000002";

    #[test]
    fn codex_reads_only_the_selected_local_thread_and_sees_wal_updates() {
        let root = tempfile::tempdir().unwrap();
        let db = Connection::open(root.path().join(".codex-global-state.sqlite")).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE settings (scope TEXT, key TEXT, value TEXT, PRIMARY KEY (scope, key));",
        )
        .unwrap();
        db.execute(
            "INSERT INTO settings VALUES ('atom', 'composer-prompt-drafts-v2', ?1)",
            [serde_json::json!({
                format!("client-new-thread:{THREAD}"): {"prompt":"new thread"},
                format!("local:{OTHER}"): {"prompt":"other thread"},
                format!("local:{THREAD}"): {
                    "prompt": {"plainTextMode":true,"document":{"type":"doc","content":[
                        {"type":"paragraph","content":[{"type":"text","text":"first"}]},
                        {"type":"paragraph","content":[{"type":"text","text":"second"}]}
                    ]}},
                    "pullRequestChecks":[]
                },
            })
            .to_string()],
        )
        .unwrap();
        assert_eq!(
            read_codex(root.path(), THREAD).as_deref(),
            Some("first\nsecond")
        );
        db.execute("UPDATE settings SET value = '{}'", []).unwrap();
        assert_eq!(
            read_codex(root.path(), THREAD).as_deref(),
            Some(""),
            "a cleared draft is told apart from an unreadable one"
        );
    }

    #[test]
    fn codex_closed_wal_database_needs_no_sidecars_and_refreshes_the_fingerprint() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(DATABASE);
        let write = |text: &str| {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE IF NOT EXISTS settings (scope TEXT, key TEXT, value TEXT);
                 DELETE FROM settings;",
            )
            .unwrap();
            db.execute(
                "INSERT INTO settings VALUES ('atom', 'composer-prompt-drafts-v2', ?1)",
                [serde_json::json!({format!("local:{THREAD}"): {"prompt": text}}).to_string()],
            )
            .unwrap();
        };
        let read = || read_codex(root.path(), THREAD).unwrap();
        write("old");
        let first = read();
        assert_eq!(read(), first);
        assert_eq!(
            std::fs::read_dir(root.path()).unwrap().count(),
            1,
            "the reader must not create agent sidecars"
        );
        let orphaned_index = root.path().join(format!("{DATABASE}-shm"));
        std::fs::write(&orphaned_index, []).unwrap();
        assert_eq!(read_codex(root.path(), THREAD), None);
        assert!(!root.path().join(format!("{DATABASE}-wal")).exists());
        std::fs::remove_file(orphaned_index).unwrap();
        write("updated");
        let updated = read();
        assert_eq!(updated, "updated");
        assert_ne!(updated, first);
    }

    #[test]
    fn missing_settings_key_is_not_a_confirmed_clear() {
        let root = tempfile::tempdir().unwrap();
        let db = Connection::open(root.path().join(DATABASE)).unwrap();
        db.execute_batch("CREATE TABLE settings (scope TEXT, key TEXT, value TEXT);")
            .unwrap();
        assert_eq!(read_codex(root.path(), THREAD), None);
        db.execute(
            "INSERT INTO settings VALUES ('atom', 'composer-prompt-drafts-v2', '{}')",
            [],
        )
        .unwrap();
        assert_eq!(read_codex(root.path(), THREAD).as_deref(), Some(""));
    }

    #[test]
    fn codex_skips_blank_or_partial_structured_prompts() {
        assert_eq!(
            decode(&serde_json::json!({"prompt": " \n "})).as_deref(),
            Some("")
        );
        assert!(
            decode(&serde_json::json!({"prompt": "context", "pullRequestChecks": [{}]})).is_none()
        );
        assert!(
            decode(&serde_json::json!({
                "prompt": {"document":{"type":"doc","content":[{"type":"paragraph","content":[
                    {"type":"text","text":"context"},
                    {"type":"image"}
                ]}]}}
            }))
            .is_none()
        );
    }
}
