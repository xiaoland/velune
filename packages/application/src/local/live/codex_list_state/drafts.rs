use super::*;
use crate::native_draft::{DATABASE, read_codex_drafts};

pub(super) struct DraftSource {
    home: PathBuf,
    runtime_id: String,
    config: HistoryConfig,
    known: BTreeSet<String>,
}

#[derive(Clone)]
pub(super) struct DraftSample {
    stamp: [Stamp; 2],
    entries: BTreeMap<String, DraftEntry>,
    known: BTreeSet<String>,
}

#[derive(Clone)]
struct DraftEntry {
    text: Option<String>,
    eligible: bool,
    title: Option<String>,
}

pub(super) fn home_key(home: &Path) -> PathBuf {
    std::fs::canonicalize(home).unwrap_or_else(|_| home.to_owned())
}

fn stamp(database: &Path) -> Stamp {
    ["", "-wal"].map(|suffix| {
        let file = crate::read_only_database::sidecar(database, suffix);
        let metadata = file.metadata().ok()?;
        Some((metadata.len(), metadata.modified().ok()?))
    })
}

pub(super) fn sample(
    sources: Vec<DraftSource>,
    before: &BTreeMap<PathBuf, DraftSample>,
    force: bool,
) -> BTreeMap<PathBuf, DraftSample> {
    sample_entries(sources, before, force, |source, id, text| {
        match history::read_codex_draft_summary(&source.config, &source.runtime_id, id) {
            Ok(Some(summary)) => {
                let (summary, archived) = summary.as_ref();
                Some(DraftEntry {
                    text,
                    eligible: !archived && summary.parent_conversation_id.is_none(),
                    title: summary.title.display_text_if_named().map(str::to_owned),
                })
            }
            Ok(None) => Some(DraftEntry {
                text: None,
                eligible: false,
                title: None,
            }),
            Err(_) => None,
        }
    })
}

fn sample_entries(
    sources: Vec<DraftSource>,
    before: &BTreeMap<PathBuf, DraftSample>,
    force: bool,
    mut read_entry: impl FnMut(&DraftSource, &str, Option<String>) -> Option<DraftEntry>,
) -> BTreeMap<PathBuf, DraftSample> {
    sources
        .into_iter()
        .map(|source| {
            let home = &source.home;
            let stamps = [
                stamp(&home.join(DATABASE)),
                state_database(home).map_or([None; 2], |database| stamp(&database)),
            ];
            if let Some(previous) = before.get(home).filter(|previous| {
                !force && previous.stamp == stamps && source.known.is_subset(&previous.known)
            }) {
                return (home.clone(), previous.clone());
            }
            // Even a partial or failed read records the attempted stamps.
            // Missing observations leave the shared input unchanged.
            let mut entries = BTreeMap::new();
            if let Some(drafts) = read_codex_drafts(home) {
                let ids: BTreeSet<_> = drafts.keys().chain(source.known.iter()).cloned().collect();
                for id in ids {
                    let text = drafts
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| Some(String::new()));
                    if let Some(entry) = read_entry(&source, &id, text) {
                        entries.insert(id, entry);
                    }
                }
            }
            (
                home.clone(),
                DraftSample {
                    stamp: stamps,
                    entries,
                    known: source.known,
                },
            )
        })
        .collect()
}

impl CoreRuntime {
    pub(super) fn draft_sources(
        &self,
        homes: &[(String, PathBuf)],
        existing: Vec<(String, String)>,
    ) -> Vec<DraftSource> {
        let mut sources = BTreeMap::<PathBuf, DraftSource>::new();
        for (runtime_id, home) in homes {
            if sources.contains_key(home) {
                continue;
            }
            let Ok(runtime) = self
                .resolve_runtime_address(runtime_id)
                .configured_instance()
            else {
                continue;
            };
            let Ok(config) = self.history_configuration(runtime) else {
                continue;
            };
            sources.insert(
                home.clone(),
                DraftSource {
                    home: home.clone(),
                    runtime_id: runtime_id.clone(),
                    config,
                    known: BTreeSet::new(),
                },
            );
        }
        for (runtime, conversation) in existing {
            let native = self
                .conversation_links
                .iter()
                .find(|link| link.id == conversation)
                .and_then(|link| link.segments.last())
                .map(|tail| tail.native_conversation_id.as_str())
                .unwrap_or(&conversation);
            let Some(id) = native.rsplit_once(':').map(|(_, id)| id) else {
                continue;
            };
            if let Some((_, home)) = homes.iter().find(|(candidate, _)| candidate == &runtime)
                && let Some(source) = sources.get_mut(home)
            {
                source.known.insert(id.to_owned());
            }
        }
        sources.into_values().collect()
    }

    pub(super) fn draft_observations(
        &self,
        samples: &BTreeMap<PathBuf, DraftSample>,
        known: &[(String, String)],
    ) -> Vec<NativeDraftObservation> {
        let homes = self.external_turn_sources();
        let mut result = Vec::new();
        for (home, sample) in samples {
            let runtimes: Vec<_> = homes
                .iter()
                .filter(|(_, store)| {
                    store.format == SessionFormat::Codex && &home_key(&store.agent_dir) == home
                })
                .map(|(runtime, _)| runtime)
                .collect();
            let Some(first) = runtimes.first() else {
                continue;
            };
            for (id, draft) in &sample.entries {
                let matches = |segment: &crate::config::ConversationSegmentReference| {
                    runtimes.contains(&&segment.runtime_instance_id)
                        && segment.native_conversation_id
                            == format!("{}:{id}", segment.runtime_instance_id)
                };
                let linked = self.conversation_links.iter().find_map(|link| {
                    let tail = link.segments.last()?;
                    matches(tail).then_some((link, tail))
                });
                let superseded = linked.is_none()
                    && self
                        .conversation_links
                        .iter()
                        .any(|link| link.segments.iter().any(matches));
                let (runtime_id, conversation_id, deleted) = if let Some((link, tail)) = linked {
                    (
                        tail.runtime_instance_id.clone(),
                        link.id.clone(),
                        tail.deleted,
                    )
                } else {
                    // Runtime order is the list's source order. Keep an already
                    // assigned native conversation when that source still exists.
                    let owner = known
                        .iter()
                        .find(|(runtime, conversation)| {
                            runtimes.contains(&runtime)
                                && conversation == &format!("{runtime}:{id}")
                        })
                        .map(|(runtime, _)| runtime)
                        .unwrap_or(first);
                    (owner.clone(), format!("{owner}:{id}"), false)
                };
                for (runtime, conversation) in known {
                    if runtimes.contains(&runtime)
                        && conversation != &conversation_id
                        && conversation == &format!("{runtime}:{id}")
                    {
                        result.push(NativeDraftObservation {
                            conversation_id: conversation.clone(),
                            runtime_id: runtime.clone(),
                            title: None,
                            text: None,
                            eligible: false,
                        });
                    }
                }
                let eligible = draft.eligible
                    && !deleted
                    && !superseded
                    && !self
                        .archived_conversation_ids()
                        .any(|archived| archived == conversation_id);
                let title = draft.title.clone().or_else(|| {
                    self.organization
                        .generated_titles
                        .get(&conversation_id)
                        .cloned()
                });
                result.push(NativeDraftObservation {
                    conversation_id,
                    runtime_id,
                    title,
                    text: draft.text.clone(),
                    eligible,
                });
            }
        }
        result
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn failed_summary_is_retried_only_after_stamp_known_or_subscription_changes() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_owned();
        let db = rusqlite::Connection::open(home.join(DATABASE)).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE settings (scope TEXT, key TEXT, value TEXT);",
        )
        .unwrap();
        let id = "00000000-0000-7000-8000-000000000001";
        let known_id = "00000000-0000-7000-8000-000000000002";
        let value = serde_json::json!({format!("local:{id}"): {"prompt": "draft"}});
        db.execute(
            "INSERT INTO settings VALUES ('atom', 'composer-prompt-drafts-v2', ?1)",
            [value.to_string()],
        )
        .unwrap();
        let sources = |known: BTreeSet<String>| {
            vec![DraftSource {
                home: home.clone(),
                runtime_id: "codex".into(),
                config: HistoryConfig {
                    kind: RuntimeKind::Codex166,
                    execution: velune_agent_runtime::execution::ExecutionTarget::Local,
                    environment_settings: Default::default(),
                    os_home: None,
                    binary: PathBuf::new(),
                    node_binary: PathBuf::new(),
                    resources_directory: home.clone(),
                    root: home.clone(),
                    home: home.clone(),
                },
                known,
            }]
        };
        let reads = Cell::new(0);
        let failed_read = |_: &DraftSource, _: &str, _: Option<String>| {
            reads.set(reads.get() + 1);
            None
        };
        let first = sample_entries(
            sources(BTreeSet::new()),
            &BTreeMap::new(),
            false,
            failed_read,
        );
        assert_eq!(reads.get(), 1);
        assert!(first[&home].entries.is_empty());
        let unchanged = sample_entries(sources(BTreeSet::new()), &first, false, failed_read);
        assert_eq!(
            reads.get(),
            1,
            "unchanged stamp must not retry failed summary"
        );
        let forced = sample_entries(sources(BTreeSet::new()), &unchanged, true, failed_read);
        assert_eq!(reads.get(), 2, "new subscription retries the failed read");
        let known = BTreeSet::from([known_id.to_owned()]);
        let expanded = sample_entries(sources(known.clone()), &forced, false, failed_read);
        assert_eq!(reads.get(), 4, "new known conversation triggers a read");
        let unchanged = sample_entries(sources(known.clone()), &expanded, false, failed_read);
        assert_eq!(reads.get(), 4);
        db.execute(
            "UPDATE settings SET value = ?1",
            [serde_json::json!({format!("local:{id}"): {"prompt": "changed"}}).to_string()],
        )
        .unwrap();
        let _ = sample_entries(sources(known), &unchanged, false, failed_read);
        assert_eq!(reads.get(), 6, "WAL change retries failed summaries");
    }
}
