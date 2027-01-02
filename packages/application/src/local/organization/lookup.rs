use super::*;
use crate::{Failure, HistoryReadStage};
use velune_application_api::FailureClass;

impl CoreRuntime {
    pub(in crate::local) fn conversation_lookup_runtime(&self, id: &str) -> Option<&str> {
        self.conversation_link(id)
            .and_then(|link| link.segments.iter().find(|segment| !segment.deleted))
            .map(|segment| segment.runtime_instance_id.as_str())
            .or_else(|| {
                self.runtime_instances
                    .iter()
                    .find(|runtime| {
                        id.strip_prefix(&runtime.id)
                            .is_some_and(|suffix| suffix.starts_with(':'))
                    })
                    .map(|runtime| runtime.id.as_str())
            })
    }

    pub(crate) fn find_conversation(
        &self,
        id: String,
    ) -> Result<Option<ListedConversation>, RuntimeError> {
        Ok(self
            .resolve_listed_conversation(&id)?
            .as_ref()
            .map(|source| self.listed(source)))
    }

    pub(in crate::local) fn resolve_listed_conversation(
        &self,
        id: &str,
    ) -> Result<Option<ListedSource>, RuntimeError> {
        if let Some(link) = self.conversation_link(id) {
            let mut segments = link.segments.iter().filter(|segment| !segment.deleted);
            let Some(origin) = segments.next() else {
                return Ok(None);
            };
            let tail = segments.next_back().unwrap_or(origin);
            let read = |segment: &crate::config::ConversationSegmentReference| {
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
                self.resolve_native_conversation(runtime, &segment.native_conversation_id)
            };
            let origin_source = read(origin)?;
            let tail_source = if tail == origin {
                origin_source.clone()
            } else {
                read(tail)?
            };
            let Some(source) = origin_source.as_ref().or(tail_source.as_ref()) else {
                return Ok(None);
            };
            return Ok(Some(ListedSource {
                summary: source.summary.clone().project_link(
                    &link.id,
                    tail_source.as_ref().map(|source| &source.summary),
                    link.segments
                        .iter()
                        .position(|segment| segment == tail)
                        .unwrap_or_default(),
                    false,
                ),
                archived_natively: false,
                provisional: false,
            }));
        }
        let owner = self.runtime_instances.iter().find(|runtime| {
            id.strip_prefix(&runtime.id)
                .is_some_and(|suffix| suffix.starts_with(':'))
        });
        if !owner.is_some_and(archives_natively)
            && let Some(source) = self.cached_lookup(id)
        {
            return Ok(Some(source));
        }
        let Some(owner) = owner else { return Ok(None) };
        self.resolve_native_conversation(owner, id)
    }

    pub(in crate::local) fn cached_lookup(&self, id: &str) -> Option<ListedSource> {
        if let Some(source) = self
            .listed_sources()
            .get(id)
            .filter(|source| !source.provisional)
        {
            return Some(source.clone());
        }
        std::iter::once(&self.session)
            .chain(&self.parked)
            .filter_map(|session| session.projected())
            .find(|snapshot| snapshot.conversation.id == id)
            .map(|snapshot| ListedSource {
                summary: snapshot.conversation.clone().into(),
                archived_natively: false,
                provisional: false,
            })
    }

    fn resolve_native_conversation(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Result<Option<ListedSource>, RuntimeError> {
        if !self.runtime_execution_enabled(runtime) {
            let failure = Failure::new(FailureClass::Unavailable, "会话所属的代理或运行环境已停用")
                .with_code("runtime_disabled");
            return Err(lookup_failure(failure.into(), &runtime.id, id));
        }
        if archives_natively(runtime) {
            return match self.reach(runtime, id) {
                Ok(result) => Ok(result),
                Err(error) => {
                    // A directory can verify a hit. Its omission does not overrule an
                    // authoritative point read that failed.
                    if self.index_history(runtime).is_ok()
                        && let Some(summary) =
                            self.indexed(runtime)
                                .into_iter()
                                .find_map(|entry| match entry.state {
                                    browsing::EntryState::Read(summary) if entry.id == id => {
                                        Some(summary)
                                    }
                                    _ => None,
                                })
                    {
                        return Ok(Some(ListedSource {
                            summary,
                            archived_natively: false,
                            provisional: false,
                        }));
                    }
                    let archive =
                        self.natively_archived_where(|candidate| candidate.id == runtime.id);
                    let native_archive = archive
                        .get(&runtime.id)
                        .and_then(|archive| {
                            archive.summaries.iter().find(|summary| summary.id == id)
                        })
                        .cloned();
                    if let Some(summary) = native_archive {
                        Ok(Some(ListedSource {
                            summary,
                            archived_natively: true,
                            provisional: false,
                        }))
                    } else {
                        Err(error)
                    }
                }
            };
        }
        let read = || {
            self.index_history(runtime)?;
            let Some(entry) = self
                .indexed(runtime)
                .into_iter()
                .find(|entry| entry.id == id)
            else {
                return Ok(None);
            };
            if !matches!(entry.state, browsing::EntryState::Read(_)) {
                self.read_indexed(runtime, &[id.to_owned()])?;
            }
            if let Some(summary) = self.listed_summary(runtime, id) {
                return Ok(Some(ListedSource {
                    summary,
                    archived_natively: false,
                    provisional: false,
                }));
            }
            let failure = Failure::invalid("历史来源未返回所请求的会话摘要")
                .with_code("history_summary_missing");
            Err(failure.into())
        };
        read().map_err(|error| lookup_failure(error, &runtime.id, id))
    }

    pub(in crate::local) fn reach(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Result<Option<ListedSource>, RuntimeError> {
        let Some(native_id) = id.strip_prefix(&format!("{}:", runtime.id)) else {
            return Ok(None);
        };
        if !archives_natively(runtime) {
            return Ok(None);
        }
        let result = (|| {
            let source = self.runtime_source_key(runtime)?;
            let summary = if runtime.type_id == RuntimeKind::Cohub {
                self.ensure_cohub_prepared(runtime).and_then(|config| {
                    velune_agent_runtime::cohub::read_summary(&config, &runtime.id, native_id)
                        .map_err(|error| RuntimeError::native_history("Cohub 会话摘要读取", error))
                })?
            } else {
                history::read_summary(&self.history_config(runtime)?, &runtime.id, native_id)
                    .map_err(|error| RuntimeError::native_history("Codex 会话摘要读取", error))?
            };
            if !source.is_current(self) {
                let failure = Failure::new(
                    FailureClass::Unavailable,
                    "运行时历史来源已改变，请刷新后重试",
                )
                .with_code("history_source_changed");
                return Err(failure.into());
            }
            Ok(summary.map(|summary| {
                let (summary, archived) =
                    summary.split_map(|(summary, archived)| (summary, archived));
                let listed = ListedSource {
                    summary: browsing::SharedSummary::retained(summary),
                    archived_natively: *archived,
                    provisional: false,
                };
                self.reached.borrow_mut().insert(
                    id.to_owned(),
                    browsing::CachedSource {
                        source,
                        value: listed.clone(),
                    },
                );
                listed
            }))
        })();
        result.map_err(|error| lookup_failure(error, &runtime.id, id))
    }
}

pub(in crate::local) fn lookup_failure(
    error: RuntimeError,
    runtime: &str,
    id: &str,
) -> RuntimeError {
    let failure = error.history_failure(runtime.into(), HistoryReadStage::Lookup, Some(id.into()));
    tracing::warn!(target: "velune_application", event = "runtime_history_read_failed",
        runtime_id = %runtime, phase = %failure.failure.phase, code = %failure.failure.code);
    failure.failure.into()
}
