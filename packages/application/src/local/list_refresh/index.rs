use super::*;

#[cfg(test)]
pub(crate) static SLOW_LOOKUP: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);

impl HistoryIndexRead {
    pub(super) fn with_local_index(mut self, core: &CoreRuntime) -> Self {
        if self.preparation.is_ok()
            && let Some(source) = &self.source
            && source.kind() == RuntimeKind::Codex166
            && let Reader::Native(config) = source.reader()
            && ActiveListIndex::supports(config)
        {
            let storage_path =
                codex_active_index_path(&core.options.home_directory, source.runtime_id());
            let mut indexes = core.codex_active_indexes.borrow_mut();
            let entry = indexes
                .entry(source.runtime_id().to_owned())
                .or_insert_with(|| CodexActiveIndex {
                    source: source.clone(),
                    index: Arc::new(ActiveListIndex::with_storage(storage_path.clone())),
                });
            if entry.source != *source {
                entry.source = source.clone();
                entry.index = Arc::new(ActiveListIndex::with_storage(storage_path));
            }
            self.codex_active_index = Some(entry.index.clone());
        }
        if let Some(source) = &self.source
            && source.kind() == RuntimeKind::ClaudeCode
        {
            self.claude_stamp = core.claude_index_stamp(source);
        }
        self
    }

    pub(super) fn warm(
        self,
        known_resources: &BTreeSet<runtime_execution::RemoteResourcesKey>,
    ) -> Result<(), RuntimeError> {
        let Self {
            source,
            preparation,
            codex_active_index,
            ..
        } = self;
        let _ = preparation
            .and_then(|preparation| preparation.prepare_with_known_resources(known_resources))?;
        if let (Some(source), Some(index)) = (source.as_ref(), codex_active_index.as_deref())
            && let Reader::Native(config) = source.reader()
        {
            codex_projects::warm_active_index(config, index)
                .map_err(|error| RuntimeError::native_history("Codex 项目读取失败", error))?;
        }
        Ok(())
    }

    pub(super) fn load(
        self,
        telemetry: Option<&Arc<velune_telemetry::ClientTelemetry>>,
        known_resources: &BTreeSet<runtime_execution::RemoteResourcesKey>,
    ) -> LoadedHistoryIndex {
        let Self {
            runtime,
            archived,
            source,
            preparation,
            codex_active_index,
            claude_stamp,
            ..
        } = self;
        #[cfg(test)]
        if runtime.id == "owner-stalls-slow" {
            let entered = SLOW_LOOKUP.lock().unwrap().take();
            if let Some(entered) = entered {
                let _ = entered.send(());
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
        let mut acp_capabilities = None;
        let (prepared_resources, index) = match preparation
            .and_then(|preparation| preparation.prepare_with_known_resources(known_resources))
        {
            Ok(prepared_resources) => {
                let reader = source
                    .as_ref()
                    .expect("prepared source")
                    .reader()
                    .with_prepared_resources(prepared_resources.as_ref());
                let index = if archived {
                    read_archive(&runtime, reader.as_ref())
                } else {
                    read_index(
                        &runtime,
                        reader.as_ref(),
                        telemetry,
                        &mut acp_capabilities,
                        codex_active_index.as_deref(),
                        claude_stamp.as_deref(),
                    )
                };
                if let Some(store) = self.store
                    && let Ok(NativeIndex::Entries(entries) | NativeIndex::FileEntries(entries, ..)) =
                        &index
                {
                    let _ = store.prune(entries);
                }
                (prepared_resources, index)
            }
            Err(error) => (None, Err(error)),
        };
        LoadedHistoryIndex {
            runtime,
            archived,
            source,
            prepared_resources,
            acp_capabilities,
            index,
        }
    }
}

impl LoadedHistoryIndex {
    pub(crate) fn runtime_id(&self) -> &str {
        &self.runtime.id
    }

    pub(crate) fn is_preview(&self) -> bool {
        matches!(self.index, Ok(NativeIndex::Preview(_)))
    }

    pub(crate) fn is_archive(&self) -> bool {
        self.archived
    }

    pub(super) fn matches(&self, core: &CoreRuntime, runtime: &RuntimeInstance) -> bool {
        match (&self.source, core.list_source_key(runtime)) {
            (Some(source), Ok(current)) => *source == current,
            (None, Err(_)) => self.runtime == *runtime,
            _ => false,
        }
    }

    pub(super) fn install(self, core: &CoreRuntime) -> Result<(), RuntimeError> {
        let Some(source) = self.source else {
            return self.index.map(|_| ());
        };
        if !source.is_current(core) {
            return Err(RuntimeError::invalid("运行时历史来源已改变，请刷新后重试"));
        }
        if matches!(source.reader(), Reader::Acp(_)) {
            core.note_acp_list(&self.runtime.id, &source, self.index.as_ref().err());
        }
        if let Some(key) = self.prepared_resources {
            core.prepared_remote_resources.borrow_mut().insert(key);
        }
        if let Some(capabilities) = self.acp_capabilities {
            core.acp_capability_cache
                .borrow_mut()
                .insert(self.runtime.id.clone(), capabilities);
        }
        if self.archived {
            let summaries = match self.index {
                Ok(NativeIndex::Summaries(summaries)) => shared_summaries(summaries),
                Ok(NativeIndex::Projects(listing)) => {
                    core.store_native_projects(source.clone(), listing?.0, true)?
                }
                Ok(_) => unreachable!("archives are not indexed"),
                Err(error) => {
                    if !browsing::cage_outage(&crate::Failure::from(&error).code) {
                        core.archived_listing.borrow_mut().remove(&self.runtime.id);
                    }
                    return Err(error);
                }
            };
            core.archived_listing.borrow_mut().insert(
                self.runtime.id.clone(),
                super::super::browsing::HistoryArchive { source, summaries },
            );
            return Ok(());
        }
        let (entries, claude_stamp, positions) = match self.index.inspect_err(|error| {
            if !browsing::cage_outage(&crate::Failure::from(error).code) {
                core.invalidate_scanned_coverage(&source);
            }
        })? {
            NativeIndex::Preview(entries) => {
                return core.install_preview_index(source, entries);
            }
            NativeIndex::Entries(entries) => (entries, None, None),
            NativeIndex::FileEntries(entries, stamp, positions) => {
                (entries, stamp, Some(positions))
            }
            NativeIndex::Unchanged => return Ok(()),
            NativeIndex::Summaries(summaries) => (
                index_summaries(shared_summaries(summaries), &BTreeSet::new()),
                None,
                None,
            ),
            NativeIndex::Projects(listing) => {
                let (listing, pins) = listing.inspect_err(|_| core.forget_index(&self.runtime))?;
                let entries = index_summaries(
                    core.store_native_projects(source.clone(), listing, false)?,
                    &pins,
                );
                (entries, None, None)
            }
        };
        core.install_scanned_index(ScannedHistoryIndex {
            source,
            entries,
            claude_stamp,
            positions,
        })
    }
}

type ScannedParts = (
    RuntimeSourceKey,
    Vec<IndexedConversation>,
    Option<Arc<ClaudeStamp>>,
    Option<HashMap<String, usize>>,
);

impl ScannedHistoryIndex {
    pub(in crate::local) fn into_parts(self) -> ScannedParts {
        (self.source, self.entries, self.claude_stamp, self.positions)
    }
}

pub(super) fn file_entry(id: &str, entry: history::IndexedSession) -> IndexedConversation {
    let initiator = entry.initiator();
    IndexedConversation {
        id: format!("{id}:{}", entry.native_id),
        identity: entry.revision,
        hint: ConversationHint {
            native_pin: entry.native_pin,
            initiator,
            parent_conversation_id: None,
            fork_parent_id: None,
            session_id: None,
            file_path: entry.path,
            cwd: entry.cwd,
            activity_unix_ms: entry.modified_at_unix_ms,
            created_unix_ms: entry.created_at_unix_ms,
        },
        state: EntryState::Unread,
    }
}

fn read_index(
    runtime: &RuntimeInstance,
    reader: &Reader,
    telemetry: Option<&Arc<velune_telemetry::ClientTelemetry>>,
    acp_capabilities: &mut Option<crate::AcpCapabilities>,
    codex_active_index: Option<&ActiveListIndex>,
    previous_claude_stamp: Option<&ClaudeStamp>,
) -> Result<NativeIndex, RuntimeError> {
    let id = &runtime.id;
    Ok(match reader {
        Reader::Acp(config) => {
            let (session, capabilities) = acp_composition::connect_acp(config.clone(), telemetry)?;
            *acp_capabilities = Some(capabilities);
            let (rows, pins) = acp_composition::list_acp_sessions(session, id)?;
            NativeIndex::Entries(index_summaries(shared_summaries(rows), &pins))
        }
        Reader::Pi(config) => {
            let listing = history::list_pi(config, &[]).map_err(|error| {
                RuntimeError::native_history(
                    "Pi 历史无法读取；请检查实例路径与 SDK 配置后重试",
                    error,
                )
            })?;
            let references = listing.references(id);
            let reference = |path: String| {
                references
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| format!("{id}:{path}"))
            };
            NativeIndex::Entries(
                listing
                    .files
                    .into_iter()
                    .map(|file| IndexedConversation {
                        id: references[&file.path].clone(),
                        identity: file.identity(&references),
                        hint: ConversationHint {
                            native_pin: None,
                            initiator: None,
                            parent_conversation_id: file.parent_path.map(reference),
                            fork_parent_id: file.fork_parent_path.map(reference),
                            session_id: file.session_id,
                            file_path: Some(PathBuf::from(file.path)),
                            cwd: file.cwd,
                            activity_unix_ms: file.modified_at_unix_ms,
                            created_unix_ms: file.created_at_unix_ms,
                        },
                        state: EntryState::Unread,
                    })
                    .collect(),
            )
        }
        Reader::Native(config) => match runtime.type_id {
            RuntimeKind::Codex166 => {
                let listing = codex_projects::list_active_with_pins(config, id, codex_active_index);
                NativeIndex::Projects(
                    listing
                        .map_err(|error| RuntimeError::native_history("Codex 项目读取失败", error)),
                )
            }
            RuntimeKind::ClaudeCode | RuntimeKind::DeepSeek => {
                let stamp = (runtime.type_id == RuntimeKind::ClaudeCode
                    && config.execution.is_local())
                .then(|| ClaudeStamp::read_with_jobs(&config.root, &config.home))
                .flatten();
                if let Some(current) = stamp.as_ref()
                    && previous_claude_stamp == Some(current)
                {
                    return Ok(NativeIndex::Unchanged);
                }
                let entries: Vec<_> = history::index(config)
                    .map_err(|error| history_failure(runtime, error))?
                    .into_iter()
                    .map(|entry| file_entry(id, entry))
                    .collect();
                let positions = entries
                    .iter()
                    .enumerate()
                    .map(|(at, entry)| (entry.id.clone(), at))
                    .collect();
                NativeIndex::FileEntries(entries, stamp.map(Arc::new), positions)
            }
            RuntimeKind::Pi | RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::Cohub => {
                unreachable!("not a native reader")
            }
        },
        Reader::Cohub(config) => NativeIndex::Projects(
            velune_agent_runtime::cohub::list_projects(config, id, false)
                .map(|listing| (listing, BTreeSet::new()))
                .map_err(|error| RuntimeError::native_history("Cohub Spaces 读取失败", error)),
        ),
    })
}

fn read_archive(runtime: &RuntimeInstance, reader: &Reader) -> Result<NativeIndex, RuntimeError> {
    let id = &runtime.id;
    match reader {
        Reader::Native(config) if runtime.type_id == RuntimeKind::Codex166 => {
            Ok(NativeIndex::Projects(
                codex_projects::list_projects(config, id, true)
                    .map(|listing| (listing, BTreeSet::new()))
                    .map_err(|error| RuntimeError::native_history("Codex 归档读取失败", error)),
            ))
        }
        Reader::Native(config) => Ok(NativeIndex::Summaries(
            history::list_archived(config, id).map_err(|error| history_failure(runtime, error))?,
        )),
        Reader::Cohub(config) => Ok(NativeIndex::Projects(
            velune_agent_runtime::cohub::list_projects(config, id, true)
                .map(|listing| (listing, BTreeSet::new()))
                .map_err(|error| RuntimeError::native_history("Cohub Spaces 读取失败", error)),
        )),
        Reader::Acp(_) | Reader::Pi(_) => Err(RuntimeError::invalid("此类运行时不提供原生归档")),
    }
}

fn codex_active_index_path(home: &Path, runtime_id: &str) -> PathBuf {
    let key = format!("{:x}", Sha256::digest(runtime_id.as_bytes()));
    home.join("codex-active-index").join(format!("{key}.json"))
}

fn index_summaries(
    summaries: Vec<SharedSummary>,
    pins: &BTreeSet<String>,
) -> Vec<IndexedConversation> {
    summaries
        .into_iter()
        .map(|summary| IndexedConversation {
            id: summary.id.clone(),
            identity: String::new(),
            hint: ConversationHint {
                native_pin: pins.contains(&summary.id).then_some(true),
                ..Default::default()
            },
            state: EntryState::Read(summary),
        })
        .collect()
}
