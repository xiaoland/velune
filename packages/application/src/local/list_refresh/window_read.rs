use super::*;
use crate::local::browsing::summary_diagnostics;

pub(crate) struct ListWindowRead {
    pub(super) reads: Vec<WindowRead>,
    pub(super) known_resources: BTreeSet<runtime_execution::RemoteResourcesKey>,
}

pub(super) struct WindowRead {
    pub(super) runtime: RuntimeInstance,
    pub(super) source: RuntimeSourceKey,
    pub(super) stage: HistoryReadStage,
    pub(super) preparation: Result<ExecutionPreparation, RuntimeError>,
    pub(super) reader: SummaryReader,
    pub(super) request: browsing::SummaryRequest,
    pub(super) ids: Vec<String>,
}

pub(crate) struct LoadedListWindow(pub(super) Vec<LoadedWindowRead>);

pub(super) struct LoadedWindowRead {
    pub(super) runtime: RuntimeInstance,
    pub(super) source: RuntimeSourceKey,
    pub(super) stage: HistoryReadStage,
    pub(super) ids: Vec<String>,
    pub(super) prepared_resources: Option<runtime_execution::RemoteResourcesKey>,
    pub(super) read: Result<IndexedSummaryUpdates, RuntimeError>,
    pub(super) diagnostics: Vec<crate::HistoryFailure>,
}

impl ListWindowRead {
    pub(crate) fn is_empty(&self) -> bool {
        self.reads.is_empty()
    }

    pub(crate) fn merge(&mut self, other: Self) {
        for read in other.reads {
            match self
                .reads
                .iter_mut()
                .find(|existing| existing.source == read.source && existing.stage == read.stage)
            {
                Some(existing) => {
                    let known: std::collections::HashSet<_> =
                        existing.ids.iter().map(String::as_str).collect();
                    let additional: Vec<_> = read
                        .ids
                        .into_iter()
                        .filter(|id| !known.contains(id.as_str()))
                        .collect();
                    existing.ids.extend(additional);
                    existing.request.merge(read.request);
                }
                None => self.reads.push(read),
            }
        }
        self.known_resources.extend(other.known_resources);
    }

    pub(crate) fn load(self) -> LoadedListWindow {
        let mut known = self.known_resources;
        LoadedListWindow(
            self.reads
                .into_iter()
                .map(|read| {
                    let started = std::time::Instant::now();
                    let mut prepared_resources = None;
                    let result = read
                        .preparation
                        .and_then(|preparation| preparation.prepare_with_known_resources(&known))
                        .and_then(|prepared| {
                            if let Some(key) = &prepared {
                                known.insert(key.clone());
                            }
                            let mut reader = read.reader;
                            reader.use_prepared_resources(prepared.as_ref());
                            prepared_resources = prepared;
                            read.request.read(&reader, &read.runtime, &read.ids)
                        });
                    let diagnostics =
                        summary_diagnostics(&read.runtime, read.stage, &read.ids, result.as_ref());
                    tracing::info!(target: "velune_application", event = "list_window_read",
                        phase = "worker", runtime_id = %read.runtime.id,
                        conversations = read.ids.len(), ok = diagnostics.is_empty(),
                        failed = diagnostics.len(), code = diagnostics.first().map(|d| d.failure.code.as_str()),
                        elapsed_ms = started.elapsed().as_millis() as u64);
                    let result = result.map(|summaries| summaries.into_updates(&read.ids));
                    LoadedWindowRead {
                        runtime: read.runtime,
                        source: read.source,
                        stage: read.stage,
                        ids: read.ids,
                        prepared_resources,
                        read: result,
                        diagnostics,
                    }
                })
                .collect(),
        )
    }
}
