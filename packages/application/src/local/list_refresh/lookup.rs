// Point lookups use the same index and summary readers as the browser. Only
// capture/installation and rendering of the selected row run on the owner.
use super::*;
use crate::local::organization::{ListedSource, archives_natively, lookup_failure};
use crate::service::WorkerContext;
use crate::{Failure, ListedConversation};
use std::collections::VecDeque;

pub(crate) enum LookupStep {
    Ready(Box<Result<Option<ListedConversation>, RuntimeError>>),
    Read(Box<LookupRead>),
}

struct Target {
    runtime: RuntimeInstance,
    id: String,
}

struct Lookup {
    requested: String,
    link: Option<crate::config::ConversationLink>,
    remaining: VecDeque<Target>,
    results: Vec<Option<ListedSource>>,
    sources: Vec<RuntimeSourceKey>,
}

pub(crate) struct LookupRead {
    lookup: Lookup,
    target: Target,
    work: Work,
    point_failure: Option<RuntimeError>,
}

enum Work {
    Point {
        source: RuntimeSourceKey,
        preparation: Box<Result<ExecutionPreparation, RuntimeError>>,
        known: BTreeSet<runtime_execution::RemoteResourcesKey>,
    },
    Index {
        read: Box<HistoryIndexRead>,
        telemetry: Option<Arc<velune_telemetry::ClientTelemetry>>,
        known: BTreeSet<runtime_execution::RemoteResourcesKey>,
    },
    Summary(ListWindowRead),
}

pub(crate) struct LookupLoaded {
    lookup: Lookup,
    target: Target,
    result: Loaded,
    point_failure: Option<RuntimeError>,
}

enum Loaded {
    Point {
        source: RuntimeSourceKey,
        prepared: Option<runtime_execution::RemoteResourcesKey>,
        result: Result<Option<ListedSource>, RuntimeError>,
    },
    Index(Box<LoadedHistoryIndex>),
    Summary(LoadedListWindow),
}

impl CoreRuntime {
    pub(crate) fn prepare_find_conversation(&self, id: String) -> LookupStep {
        let plan = (|| {
            let link = self.conversation_link(&id).cloned();
            let mut remaining = VecDeque::new();
            if let Some(link) = &link {
                let mut live = link.segments.iter().filter(|segment| !segment.deleted);
                if let Some(origin) = live.next() {
                    for segment in std::iter::once(origin).chain(live.next_back()) {
                        let runtime = self
                            .resolve_runtime_address(&segment.runtime_instance_id)
                            .configured_instance()
                            .map_err(|error| {
                                lookup_failure(
                                    error,
                                    &segment.runtime_instance_id,
                                    &segment.native_conversation_id,
                                )
                            })?;
                        remaining.push_back(Target {
                            runtime: runtime.clone(),
                            id: segment.native_conversation_id.clone(),
                        });
                    }
                }
            } else {
                let owner = self.runtime_instances.iter().find(|runtime| {
                    id.strip_prefix(&runtime.id)
                        .is_some_and(|suffix| suffix.starts_with(':'))
                });
                if !owner.is_some_and(archives_natively)
                    && let Some(source) = self.cached_lookup(&id)
                {
                    return Ok(LookupStep::Ready(Box::new(Ok(Some(self.listed(&source))))));
                }
                if let Some(runtime) = owner {
                    remaining.push_back(Target {
                        runtime: runtime.clone(),
                        id: id.clone(),
                    });
                }
            }
            Ok(Lookup {
                requested: id,
                link,
                remaining,
                results: Vec::new(),
                sources: Vec::new(),
            }
            .next(self))
        })();
        plan.unwrap_or_else(|error| LookupStep::Ready(Box::new(Err(error))))
    }
}

impl Lookup {
    fn next(mut self, core: &CoreRuntime) -> LookupStep {
        if !self.current(core) {
            return changed();
        }
        let Some(target) = self.remaining.pop_front() else {
            let source = if let Some(link) = self.link {
                let origin = self.results.first().and_then(Option::as_ref);
                let tail = self.results.last().and_then(Option::as_ref);
                origin.or(tail).map(|source| ListedSource {
                    summary: source.summary.clone().project_link(
                        &link.id,
                        tail.map(|source| &source.summary),
                        link.segments.len().saturating_sub(1),
                        false,
                    ),
                    archived_natively: false,
                    provisional: false,
                })
            } else {
                self.results.pop().flatten()
            };
            return LookupStep::Ready(Box::new(Ok(source
                .as_ref()
                .map(|source| core.listed(source)))));
        };
        let result = (|| {
            if !core.runtime_execution_enabled(&target.runtime) {
                return Err(Failure::new(
                    velune_application_api::FailureClass::Unavailable,
                    "会话所属的代理或运行环境已停用",
                )
                .with_code("runtime_disabled")
                .into());
            }
            let source = core.runtime_source_key(&target.runtime)?;
            self.sources.push(source.clone());
            if archives_natively(&target.runtime) {
                let preparation = core.history_preparation(&target.runtime, source.reader());
                Ok(Work::Point {
                    source,
                    preparation: Box::new(preparation),
                    known: core.prepared_remote_resources.borrow().clone(),
                })
            } else {
                Ok(index_work(core, &target, false))
            }
        })();
        match result {
            Ok(work) => LookupStep::Read(Box::new(LookupRead {
                lookup: self,
                target,
                work,
                point_failure: None,
            })),
            Err(error) => failed(&target, error),
        }
    }

    fn current(&self, core: &CoreRuntime) -> bool {
        core.conversation_link(&self.requested) == self.link.as_ref()
            && self.sources.iter().all(|source| source.is_current(core))
    }

    fn found(mut self, core: &CoreRuntime, source: Option<ListedSource>) -> LookupStep {
        self.results.push(source);
        self.next(core)
    }
}

fn index_work(core: &CoreRuntime, target: &Target, archive: bool) -> Work {
    let read = if archive {
        core.prepare_archive_read(&target.runtime)
    } else {
        core.prepare_history_index(&target.runtime)
            .with_local_index(core)
    };
    Work::Index {
        read: Box::new(read),
        telemetry: core.telemetry.clone(),
        known: core.prepared_remote_resources.borrow().clone(),
    }
}

fn changed() -> LookupStep {
    LookupStep::Ready(Box::new(Err(Failure::new(
        velune_application_api::FailureClass::Unavailable,
        "运行时历史来源已改变，请刷新后重试",
    )
    .with_code("history_source_changed")
    .into())))
}

fn failed(target: &Target, error: RuntimeError) -> LookupStep {
    LookupStep::Ready(Box::new(Err(lookup_failure(
        error,
        &target.runtime.id,
        &target.id,
    ))))
}

fn listed(summary: SharedSummary, archived_natively: bool) -> ListedSource {
    ListedSource {
        summary,
        archived_natively,
        provisional: false,
    }
}

impl LookupRead {
    pub(crate) fn load(self, _worker: &WorkerContext) -> LookupLoaded {
        let Self {
            lookup,
            target,
            work,
            point_failure,
        } = self;
        let result = match work {
            Work::Point {
                source,
                preparation,
                known,
            } => {
                let mut prepared = None;
                let result = (|| {
                    prepared = (*preparation)?.prepare_with_known_resources(&known)?;
                    let reader = source.reader().with_prepared_resources(prepared.as_ref());
                    let Some(native_id) =
                        target.id.strip_prefix(&format!("{}:", target.runtime.id))
                    else {
                        return Ok(None);
                    };
                    let summary = match reader.as_ref() {
                        Reader::Native(config) => {
                            history::read_summary(config, &target.runtime.id, native_id).map_err(
                                |error| RuntimeError::native_history("Codex 会话摘要读取", error),
                            )?
                        }
                        Reader::Cohub(config) => velune_agent_runtime::cohub::read_summary(
                            config,
                            &target.runtime.id,
                            native_id,
                        )
                        .map_err(|error| {
                            RuntimeError::native_history("Cohub 会话摘要读取", error)
                        })?,
                        _ => return Ok(None),
                    };
                    Ok(summary.map(|summary| {
                        let (summary, archived) =
                            summary.split_map(|(summary, archived)| (summary, archived));
                        listed(SharedSummary::retained(summary), *archived)
                    }))
                })();
                Loaded::Point {
                    source,
                    prepared,
                    result,
                }
            }
            Work::Index {
                read,
                telemetry,
                known,
            } => Loaded::Index(Box::new(read.load(telemetry.as_ref(), &known))),
            Work::Summary(read) => Loaded::Summary(read.load()),
        };
        LookupLoaded {
            lookup,
            target,
            result,
            point_failure,
        }
    }
}

impl LookupLoaded {
    pub(crate) fn requested(&self) -> &str {
        &self.lookup.requested
    }

    pub(crate) fn install(self, core: &CoreRuntime) -> LookupStep {
        let Self {
            lookup,
            target,
            result,
            point_failure,
        } = self;
        if !lookup.current(core) {
            return changed();
        }
        match result {
            Loaded::Point {
                source,
                prepared,
                result,
            } => {
                if let Some(key) = prepared {
                    core.prepared_remote_resources.borrow_mut().insert(key);
                }
                match result {
                    Ok(value) => {
                        if let Some(value) = &value {
                            core.reached.borrow_mut().insert(
                                target.id.clone(),
                                browsing::CachedSource {
                                    source,
                                    value: value.clone(),
                                },
                            );
                        }
                        lookup.found(core, value)
                    }
                    Err(error) => {
                        let work = index_work(core, &target, false);
                        LookupStep::Read(Box::new(LookupRead {
                            lookup,
                            target,
                            work,
                            point_failure: Some(error),
                        }))
                    }
                }
            }
            Loaded::Index(read) => {
                let archived = read.is_archive();
                let result = read.install(core);
                core.observe_history_read(
                    &target.runtime,
                    if archived {
                        HistoryReadStage::Archive
                    } else {
                        HistoryReadStage::Index
                    },
                    result.as_ref().err(),
                );
                if let Some(error) = point_failure {
                    if result.is_ok() {
                        if archived {
                            let summary = core
                                .archived_listing
                                .borrow()
                                .get(&target.runtime.id)
                                .and_then(|archive| {
                                    archive
                                        .summaries
                                        .iter()
                                        .find(|summary| summary.id == target.id)
                                })
                                .cloned();
                            if let Some(summary) = summary {
                                return lookup.found(core, Some(listed(summary, true)));
                            }
                        } else if let Some(summary) = core
                            .cached_index_entries(&target.runtime)
                            .and_then(|entries| {
                                entries.iter().find_map(|entry| match &entry.state {
                                    EntryState::Read(summary) if entry.id == target.id => {
                                        Some(summary.clone())
                                    }
                                    _ => None,
                                })
                            })
                        {
                            return lookup.found(core, Some(listed(summary, false)));
                        }
                    }
                    if archived {
                        return failed(&target, error);
                    }
                    let work = index_work(core, &target, true);
                    return LookupStep::Read(Box::new(LookupRead {
                        lookup,
                        target,
                        work,
                        point_failure: Some(error),
                    }));
                }
                if let Err(error) = result {
                    return failed(&target, error);
                }
                let entry = core
                    .cached_index_entries(&target.runtime)
                    .and_then(|entries| {
                        entries.iter().find(|entry| entry.id == target.id).cloned()
                    });
                match entry.map(|entry| entry.state) {
                    None => lookup.found(core, None),
                    Some(EntryState::Read(summary)) => {
                        lookup.found(core, Some(listed(summary, false)))
                    }
                    Some(_) => {
                        let ids = vec![target.id.clone()];
                        let (source, reader) = match core.summary_reader(&target.runtime) {
                            Ok(Some(value)) => value,
                            Ok(None) => return missing(&target),
                            Err(error) => return failed(&target, error),
                        };
                        let stage = HistoryReadStage::Summary;
                        let work = Work::Summary(ListWindowRead {
                            reads: vec![WindowRead {
                                runtime: target.runtime.clone(),
                                preparation: core
                                    .history_preparation(&target.runtime, source.reader()),
                                request: core.summary_request(&target.runtime, &source, &ids, 1),
                                source,
                                stage,
                                reader,
                                ids,
                            }],
                            known_resources: core.prepared_remote_resources.borrow().clone(),
                        });
                        LookupStep::Read(Box::new(LookupRead {
                            lookup,
                            target,
                            work,
                            point_failure: None,
                        }))
                    }
                }
            }
            Loaded::Summary(read) => {
                let failure = read
                    .0
                    .iter()
                    .flat_map(|read| &read.diagnostics)
                    .next()
                    .map(|failure| failure.failure.clone());
                core.install_list_window(read);
                if let Some(summary) = core.listed_summary(&target.runtime, &target.id) {
                    lookup.found(core, Some(listed(summary, false)))
                } else if let Some(failure) = failure {
                    failed(&target, failure.into())
                } else {
                    missing(&target)
                }
            }
        }
    }
}

fn missing(target: &Target) -> LookupStep {
    failed(
        target,
        Failure::invalid("历史来源未返回所请求的会话摘要")
            .with_code("history_summary_missing")
            .into(),
    )
}
