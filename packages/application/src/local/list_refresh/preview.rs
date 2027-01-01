use super::*;

pub(super) struct ClaudePreview {
    limit: usize,
    included: Vec<String>,
    excluded: Vec<String>,
}

impl HistoryIndexRead {
    pub(super) fn prepare_preview(&mut self, core: &CoreRuntime) {
        let Some(source) = &self.source else { return };
        if self.archived
            || self.preparation.is_err()
            || source.kind() != RuntimeKind::ClaudeCode
            || !matches!(source.reader(), Reader::Native(config) if config.execution.is_local())
            || core.cached_index_entries(&self.runtime).is_some()
        {
            return;
        }
        let marked = core.locally_archived_ids();
        let segments = core.link_segment_ids(Some(&marked));
        let prefix = format!("{}:", self.runtime.id);
        let native = |id: &str| id.strip_prefix(&prefix).map(str::to_owned);
        let included = marked
            .iter()
            .chain(&segments)
            .filter_map(|id| native(id))
            .collect();
        let excluded = marked.iter().filter_map(|id| native(id)).collect();
        self.preview = Some(ClaudePreview {
            limit: core
                .conversation_browser_limits
                .page
                .min(core.conversation_browser_limits.total) as usize,
            included,
            excluded,
        });
    }

    pub(super) fn read_preview(&self) -> Option<LoadedHistoryIndex> {
        let preview = self.preview.as_ref()?;
        let source = self.source.as_ref()?;
        let Reader::Native(config) = source.reader() else {
            return None;
        };
        let (included, excluded) = (&preview.included[..], &preview.excluded[..]);
        let summaries = history::preview_claude_index(
            config,
            &self.runtime.id,
            preview.limit,
            included,
            excluded,
        )
        .ok()?;
        if summaries.is_empty() {
            return None;
        }
        let entries = summaries
            .into_iter()
            .map(|(file, summary)| {
                let mut entry = index::file_entry(&self.runtime.id, file);
                entry.state = EntryState::Read(summary.into());
                entry
            })
            .collect();
        Some(LoadedHistoryIndex {
            runtime: self.runtime.clone(),
            archived: false,
            source: Some(source.clone()),
            prepared_resources: None,
            acp_capabilities: None,
            index: Ok(NativeIndex::Preview(entries)),
        })
    }
}
