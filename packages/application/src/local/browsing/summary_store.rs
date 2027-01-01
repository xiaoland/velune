//! Derived, disposable list metadata. Only a freshly enumerated native file can
//! authorize a hit. A point lookup without such a revision always asks the source.
use super::*;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

#[derive(Clone)]
pub(in crate::local) struct SummaryStore(PathBuf);
pub(in crate::local) struct SummaryRequest {
    store: Option<SummaryStore>,
    batch_size: usize,
    revisions: HashMap<String, String>,
    hints: HashMap<String, ConversationHint>,
}

impl SummaryStore {
    pub(in crate::local) fn for_source(
        home: &Path,
        source: &runtime_source::RuntimeSourceKey,
    ) -> Option<Self> {
        use runtime_source::Reader;
        let (target, os_home, agent, root) = match source.reader() {
            Reader::Native(config)
                if matches!(config.kind, RuntimeKind::ClaudeCode | RuntimeKind::DeepSeek) =>
            {
                (
                    &config.execution,
                    &config.os_home,
                    Some(&config.home),
                    Some(&config.root),
                )
            }
            Reader::Pi(config) => (
                &config.execution,
                &config.os_home,
                config.agent_dir.as_ref(),
                config.session_dir.as_ref(),
            ),
            _ => return None,
        };
        let scope = serde_json::to_vec(&(
            source.runtime_id(),
            source.kind(),
            target,
            os_home,
            agent,
            root,
        ))
        .ok()?;
        let key = format!("{:x}", Sha256::digest(scope));
        Some(Self(
            home.join("summary-index-v1").join(format!("{key}.sqlite3")),
        ))
    }

    pub(in crate::local) fn exists(&self) -> bool {
        self.0.is_file()
    }

    fn open(&self) -> rusqlite::Result<Connection> {
        let db = Connection::open(&self.0)?;
        db.busy_timeout(std::time::Duration::ZERO)?;
        Ok(db)
    }

    // Never treat rows on disk as evidence that a conversation still exists.
    pub(in crate::local) fn prune(&self, entries: &[IndexedConversation]) -> rusqlite::Result<()> {
        if !self.exists() {
            return Ok(());
        }
        let live = entries
            .iter()
            .map(|row| row.id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let mut db = self.open()?;
        let tx = db.transaction()?;
        {
            let mut ids = tx.prepare("SELECT id FROM summaries")?;
            let stale = ids
                .query_map([], |row| row.get::<_, String>(0))?
                .filter(|id| id.as_ref().is_ok_and(|id| !live.contains(id.as_str())))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for id in stale {
                tx.execute("DELETE FROM summaries WHERE id=?1", [id])?;
            }
        }
        tx.commit()
    }

    fn save(&self, read: &IndexedSummaries) -> rusqlite::Result<()> {
        if read.identities.is_empty() {
            return Ok(());
        }
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        if builder
            .recursive(true)
            .create(self.0.parent().unwrap())
            .is_err()
        {
            return Ok(());
        }
        let mut db = self.open()?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS summaries (
            id TEXT PRIMARY KEY, revision TEXT NOT NULL, summary BLOB NOT NULL, cursor BLOB)",
        )?;
        {
            let mut write = tx.prepare("INSERT OR REPLACE INTO summaries VALUES (?1,?2,?3,?4)")?;
            for (id, summary) in &read.summaries {
                let Some(revision) = read.identities.get(id).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let Ok(bytes) = serde_json::to_vec(summary.as_ref()) else {
                    continue;
                };
                let cursor = read
                    .cursors
                    .get(id)
                    .and_then(|c| serde_json::to_vec(c).ok());
                write.execute(params![id, revision, bytes, cursor])?;
            }
        }
        tx.commit()
    }
}

impl CoreRuntime {
    pub(in crate::local) fn summary_request(
        &self,
        runtime: &RuntimeInstance,
        source: &runtime_source::RuntimeSourceKey,
        ids: &[String],
        batch_size: usize,
    ) -> SummaryRequest {
        let mut request = SummaryRequest::new(
            SummaryStore::for_source(&self.options.home_directory, source),
            batch_size,
        );
        if let Some(listing) = self.cached_history_listing(runtime) {
            if let Some(positions) = &listing.positions {
                for at in ids.iter().filter_map(|id| positions.get(id)) {
                    request.add(&listing.entries[*at]);
                }
            } else {
                let requested = ids.iter().collect::<std::collections::HashSet<_>>();
                for entry in &listing.entries {
                    if requested.contains(&entry.id) {
                        request.add(entry)
                    }
                }
            }
        }
        request
    }
}

impl SummaryRequest {
    fn new(store: Option<SummaryStore>, batch_size: usize) -> Self {
        Self {
            store,
            batch_size,
            revisions: HashMap::new(),
            hints: HashMap::new(),
        }
    }

    pub(in crate::local) fn add(&mut self, entry: &IndexedConversation) {
        if !entry.identity.is_empty() {
            self.revisions
                .insert(entry.id.clone(), entry.identity.clone());
            if entry.hint.file_path.is_some() {
                self.hints.insert(entry.id.clone(), entry.hint.clone());
            }
        }
    }

    pub(in crate::local) fn merge(&mut self, other: Self) {
        self.batch_size = self.batch_size.min(other.batch_size);
        self.revisions.extend(other.revisions);
        self.hints.extend(other.hints);
    }

    fn restore(
        &self,
        runtime: &RuntimeInstance,
        hit: &mut IndexedSummaries,
        seeds: &mut HashMap<String, history::SummarySeed>,
    ) -> rusqlite::Result<()> {
        let Some(store) = self.store.as_ref().filter(|s| s.exists()) else {
            return Ok(());
        };
        let db = store.open()?;
        let mut query = db.prepare("SELECT revision,summary,cursor FROM summaries WHERE id=?1")?;
        let prefix = format!("{}:", runtime.id);
        for (id, revision) in &self.revisions {
            let Ok((prior, data, cursor)) = query.query_row([id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Option<Vec<u8>>>(2)?,
                ))
            }) else {
                continue;
            };
            let Ok(summary) = serde_json::from_slice::<ConversationSummary>(&data) else {
                continue;
            };
            if summary.runtime_id != runtime.id || summary.id != *id {
                continue;
            }
            if &prior == revision {
                hit.summaries.insert(id.clone(), summary.into());
            } else if let Some(native) = id.strip_prefix(&prefix)
                && let Some(cursor) = cursor.and_then(|c| serde_json::from_slice(&c).ok())
            {
                seeds.insert(native.to_owned(), history::SummarySeed { summary, cursor });
            }
        }
        Ok(())
    }

    pub(in crate::local) fn read(
        self,
        reader: &SummaryReader,
        runtime: &RuntimeInstance,
        ids: &[String],
    ) -> Result<IndexedSummaries, RuntimeError> {
        let mut result = IndexedSummaries::default();
        let mut seeds = HashMap::new();
        if let Err(error) = self.restore(runtime, &mut result, &mut seeds) {
            if matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
            ) && let Some(store) = &self.store
            {
                // Only the derived database, never the native source.
                let _ = std::fs::remove_file(&store.0);
            }
            tracing::warn!(target:"velune_application", event="summary_index_miss", runtime_id=%runtime.id, %error);
        }
        let missing: Vec<_> = ids
            .iter()
            .filter(|id| !result.summaries.contains_key(*id))
            .cloned()
            .collect();
        // Search and linked histories may span many pages. A large search
        // must not become one unbounded bridge call with one shared timeout.
        let prefix = format!("{}:", runtime.id);
        for batch in missing.chunks(self.batch_size) {
            let checkpoints = batch
                .iter()
                .filter_map(|id| {
                    let key = id.strip_prefix(&prefix)?;
                    Some((key.to_owned(), seeds.remove(key)?))
                })
                .collect();
            let fresh = match reader.read(runtime, batch, &checkpoints, &self.hints) {
                Ok(fresh) => fresh,
                Err(error) if result.summaries.is_empty() => return Err(error),
                Err(error) => {
                    result.page_error = Some(error);
                    break;
                }
            };
            if let Some(store) = &self.store
                && let Err(error) = store.save(&fresh)
            {
                tracing::warn!(target:"velune_application", event="summary_index_write_failed", runtime_id=%runtime.id, %error);
            }
            result.summaries.extend(fresh.summaries);
            result.identities.extend(fresh.identities);
        }
        result.expected = self.revisions;
        Ok(result)
    }
}
