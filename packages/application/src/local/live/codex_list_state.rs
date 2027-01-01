//! Notices changes to Codex conversation listing state and composer drafts.
//!
//! Codex keeps these in its state database and leaves the transcript alone, so
//! the transcript watch never sees them. The database stays open in WAL mode,
//! and macOS reports no file event for writes through an open file. While a
//! client subscribes to changes, a timer compares database stamps and reads
//! the database only after it moves. Running turns also move it, so only
//! changed list state refreshes the list.

use super::*;
use crate::composer::NativeDraftObservation;
mod drafts;
use drafts::DraftSample;
use rusqlite::types::ValueRef;
use sha2::{Digest, Sha256};
use std::time::SystemTime;

const LIST_STATE_INTERVAL: Duration = Duration::from_secs(3);

type Stamp = [Option<(u64, SystemTime)>; 2];

#[derive(Clone, PartialEq, Eq)]
struct ListState {
    home: PathBuf,
    stamp: Stamp,
    digest: Option<[u8; 32]>,
}

type CodexListSample = (BTreeMap<String, ListState>, BTreeMap<PathBuf, DraftSample>);

#[derive(Default)]
pub(in crate::local) struct CodexListWatch {
    known: BTreeMap<String, ListState>,
    pending: Option<owner_events::Background<CodexListSample>>,
    drafts: BTreeMap<PathBuf, DraftSample>,
    next: Option<Instant>,
}

impl CoreRuntime {
    /// Collect completed samples and start a new one only with change subscribers.
    pub(crate) fn changed_codex_lists(
        &mut self,
        now: Instant,
        subscribed: bool,
        known_drafts: Vec<(String, String)>,
    ) -> (BTreeSet<String>, Vec<NativeDraftObservation>) {
        let mut observations = Vec::new();
        let mut changed = BTreeSet::new();
        if let Some(result) = self.codex_lists.pending.as_ref().and_then(|job| job.take()) {
            self.codex_lists.pending = None;
            if self.codex_lists.next.is_some() {
                self.codex_lists.next = Some(now + LIST_STATE_INTERVAL);
            }
            if let Ok((sample, drafts)) = result {
                changed = moved(&self.codex_lists.known, &sample);
                self.codex_lists.known = sample;
                self.codex_lists.drafts = drafts;
                observations = self.draft_observations(&self.codex_lists.drafts, &known_drafts);
            }
        }
        if !subscribed {
            return (changed, observations);
        }
        if self.codex_lists.pending.is_none() && self.codex_lists.next.is_none_or(|at| at <= now) {
            let homes: Vec<_> = self
                .external_turn_sources()
                .into_iter()
                .filter(|(_, store)| store.format == SessionFormat::Codex)
                .map(|(runtime, store)| (runtime, drafts::home_key(&store.agent_dir)))
                .collect();
            let force = self.codex_lists.next.is_none();
            self.codex_lists.next = Some(now + LIST_STATE_INTERVAL);
            if homes.is_empty() {
                self.codex_lists.known.clear();
            } else {
                let known = self.codex_lists.known.clone();
                let drafts = self.codex_lists.drafts.clone();
                let sources = self.draft_sources(&homes, known_drafts);
                self.codex_lists.pending = owner_events::Background::spawn(
                    "velune-codex-list-state",
                    self.owner_waker(OwnerEvent::Changes),
                    move || {
                        (
                            sample(homes, &known),
                            drafts::sample(sources, &drafts, force),
                        )
                    },
                )
                .ok();
            }
        }
        (changed, observations)
    }

    pub(crate) fn request_codex_sample(&mut self) {
        self.codex_lists.next = None;
    }

    pub(crate) fn codex_list_deadline(&self) -> Option<Instant> {
        self.codex_lists
            .pending
            .is_none()
            .then_some(self.codex_lists.next)
            .flatten()
    }
}

fn moved(
    known: &BTreeMap<String, ListState>,
    sample: &BTreeMap<String, ListState>,
) -> BTreeSet<String> {
    sample
        .iter()
        .filter(|(runtime, state)| {
            known
                .get(*runtime)
                .is_some_and(|before| before.home == state.home && before.digest != state.digest)
        })
        .map(|(runtime, _)| runtime.clone())
        .collect()
}

fn sample(
    homes: Vec<(String, PathBuf)>,
    known: &BTreeMap<String, ListState>,
) -> BTreeMap<String, ListState> {
    homes
        .into_iter()
        .filter_map(|(runtime, home)| {
            let database = state_database(&home)?;
            // Taken before the read: a write during it is seen again next time.
            let stamp = ["", "-wal"].map(|suffix| {
                let file = crate::read_only_database::sidecar(&database, suffix);
                let metadata = file.metadata().ok()?;
                Some((metadata.len(), metadata.modified().ok()?))
            });
            let before = known.get(&runtime).filter(|before| before.home == home);
            if let Some(before) = before.filter(|before| before.stamp == stamp) {
                return Some((runtime, before.clone()));
            }
            // A failed read keeps the old stamp, so the next sample retries it.
            let state = match (digest(&database), before) {
                (None, Some(before)) => before.clone(),
                (digest, _) => ListState {
                    home,
                    stamp,
                    digest,
                },
            };
            Some((runtime, state))
        })
        .collect()
}

/// Codex numbers its state database by schema generation and uses the newest.
fn state_database(home: &Path) -> Option<PathBuf> {
    std::fs::read_dir(home)
        .ok()?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let generation: u32 = path
                .file_name()?
                .to_str()?
                .strip_prefix("state_")?
                .strip_suffix(".sqlite")?
                .parse()
                .ok()?;
            Some((generation, path))
        })
        .max()
        .map(|(_, path)| path)
}

const LIST_STATE: [&str; 4] = [
    "SELECT thread_id, revision, first_unread_turn FROM thread_read_receipts ORDER BY thread_id",
    "SELECT id, name, is_pinned, thread_section_id, section_position, project_id, archived
     FROM threads ORDER BY id",
    "SELECT id, name, appearance FROM thread_sections ORDER BY id",
    "SELECT id, name, position FROM projects ORDER BY id",
];

fn digest(database: &Path) -> Option<[u8; 32]> {
    crate::read_only_database::read(database, |db| {
        let mut hash = Sha256::new();
        for (index, query) in LIST_STATE.iter().enumerate() {
            hash.update([index as u8]);
            // Older Codex versions lack some of these tables and columns.
            let Ok(mut statement) = db.prepare(query) else {
                continue;
            };
            let columns = statement.column_count();
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                for column in 0..columns {
                    match row.get_ref(column)? {
                        ValueRef::Null => hash.update([0]),
                        ValueRef::Integer(value) => hash.update(value.to_le_bytes()),
                        ValueRef::Real(value) => hash.update(value.to_le_bytes()),
                        ValueRef::Text(value) | ValueRef::Blob(value) => {
                            hash.update(value.len().to_le_bytes());
                            hash.update(value);
                        }
                    }
                }
            }
        }
        Ok(hash.finalize().into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn only_list_state_changes_report_the_runtime() {
        let home = tempfile::tempdir().unwrap();
        // An older generation left behind by an upgrade must not be read.
        Connection::open(home.path().join("state_4.sqlite")).unwrap();
        let codex = Connection::open(home.path().join("state_5.sqlite")).unwrap();
        codex
            .execute_batch(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE threads (id TEXT, tokens_used INTEGER, name TEXT, is_pinned INTEGER,
                    thread_section_id TEXT, section_position INTEGER, project_id TEXT, archived INTEGER);
                 INSERT INTO threads VALUES ('thread', 0, NULL, 0, NULL, NULL, NULL, 0);
                 CREATE TABLE thread_read_receipts (thread_id TEXT PRIMARY KEY NOT NULL,
                    first_unread_turn TEXT, revision TEXT NOT NULL, last_published_turn TEXT);
                 INSERT INTO thread_read_receipts VALUES ('thread', 'turn', '1', 'turn');",
            )
            .unwrap();
        let homes = || vec![("codex".to_owned(), home.path().to_owned())];
        let first = sample(homes(), &BTreeMap::new());
        assert!(
            moved(&BTreeMap::new(), &first).is_empty(),
            "the first sample is a baseline, not a change"
        );
        // The desktop app keeps the database open, as this connection does.
        codex
            .execute("UPDATE threads SET tokens_used = 9", [])
            .unwrap();
        let busy = sample(homes(), &first);
        assert!(busy["codex"].stamp != first["codex"].stamp);
        assert!(
            moved(&first, &busy).is_empty(),
            "a running turn changes no list state"
        );
        codex
            .execute(
                "UPDATE thread_read_receipts SET first_unread_turn = NULL, revision = '2'",
                [],
            )
            .unwrap();
        let read = sample(homes(), &busy);
        assert_eq!(moved(&busy, &read), BTreeSet::from(["codex".to_owned()]));
        assert!(moved(&read, &sample(homes(), &read)).is_empty());
        let mut before = read;
        for change in [
            "name = 'Renamed'",
            "is_pinned = 1",
            "project_id = 'project'",
        ] {
            codex
                .execute(&format!("UPDATE threads SET {change}"), [])
                .unwrap();
            let after = sample(homes(), &before);
            assert_eq!(
                moved(&before, &after),
                BTreeSet::from(["codex".to_owned()]),
                "{change}"
            );
            before = after;
        }
    }
}
