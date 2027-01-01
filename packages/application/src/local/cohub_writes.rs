use super::{
    conversations::{native_management_error, rename_effect},
    *,
};
use velune_agent_runtime::cohub::{self, CohubConfig};
use velune_agent_runtime::creation::{DataRetention, Retained};
use velune_application_api::{
    ConversationListing, ConversationRenameEffect, ConversationRenameReceipt,
};

enum CohubChange {
    Rename(String),
    Archive(bool),
}

pub(crate) struct CohubWrite {
    source: runtime_source::RuntimeSourceKey,
    preparation: runtime_execution::ExecutionPreparation,
    id: String,
    native_id: String,
    change: CohubChange,
}

pub(crate) struct CohubWriteResult {
    source: runtime_source::RuntimeSourceKey,
    id: String,
    write: Result<Result<(ConversationSummary, bool), RuntimeError>, RuntimeError>,
}

impl CohubWrite {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn run(self) -> CohubWriteResult {
        let Self {
            mut source,
            preparation,
            id,
            native_id,
            change,
        } = self;
        let write = (|| {
            let resources = preparation.prepare()?;
            source = source.clone().with_prepared_resources(resources.as_ref());
            let config = captured_config(&source);
            let (label, result) = match &change {
                CohubChange::Rename(title) => (
                    "Cohub 会话重命名",
                    cohub::rename_session(config, &native_id, title),
                ),
                CohubChange::Archive(archive) => (
                    "修改 Cohub 会话归档状态",
                    cohub::set_archived(config, &native_id, *archive),
                ),
            };
            result.map_err(|error| {
                if matches!(error.code(), "timeout" | "probe_timeout" | "transport") {
                    return RuntimeError::operation_indeterminate(format!(
                        "{label}的结果待确认：{error}"
                    ));
                }
                native_management_error(label, error.into())
            })?;
            Ok(
                read_cohub_summary(&source, &native_id, &id).and_then(|summary| {
                    summary
                        .filter(|(summary, archived)| match &change {
                            CohubChange::Rename(title) => summary.title.display_text() == title,
                            CohubChange::Archive(expected) => archived == expected,
                        })
                        .ok_or_else(|| RuntimeError::invalid("Cohub 已接受修改，目录尚未反映更新"))
                }),
            )
        })();
        CohubWriteResult { source, id, write }
    }
}

pub(in crate::local) struct CohubSummaryRead {
    source: runtime_source::RuntimeSourceKey,
    preparation: runtime_execution::ExecutionPreparation,
    native_id: String,
    id: String,
}

impl CohubSummaryRead {
    pub(in crate::local) fn load(
        self,
    ) -> Result<(runtime_source::RuntimeSourceKey, ConversationSummary, bool), RuntimeError> {
        let resources = self.preparation.prepare()?;
        let source = self.source.with_prepared_resources(resources.as_ref());
        let (summary, archived) = read_cohub_summary(&source, &self.native_id, &self.id)?
            .ok_or_else(|| RuntimeError::not_found("会话", &self.id))?;
        Ok((source, summary, archived))
    }
}

fn captured_config(source: &runtime_source::RuntimeSourceKey) -> &CohubConfig {
    let runtime_source::Reader::Cohub(config) = source.reader() else {
        unreachable!("Cohub write requires a Cohub source");
    };
    config
}

fn read_cohub_summary(
    source: &runtime_source::RuntimeSourceKey,
    native_id: &str,
    id: &str,
) -> Result<Option<(ConversationSummary, bool)>, RuntimeError> {
    cohub::read_summary(captured_config(source), source.runtime_id(), native_id)
        .map(|summary| {
            summary
                .map(|value| value.into_parts().0)
                .filter(|(summary, _)| summary.id == id)
        })
        .map_err(|error| RuntimeError::runtime_operation("读取 Cohub 会话摘要", error.into()))
}

impl CoreRuntime {
    pub(crate) fn prepare_cohub_rename(
        &mut self,
        runtime_id: &str,
        id: &str,
        title: &str,
    ) -> Result<Option<CohubWrite>, RuntimeError> {
        let link = self.management_link(runtime_id, id)?;
        let (runtime_id, id) = match link.as_ref() {
            Some(link) => {
                let segment = &link.segments[0];
                if !self.segment_available(segment) {
                    return Err(RuntimeError::invalid("关联会话的原生来源不可用"));
                }
                (
                    segment.runtime_instance_id.as_str(),
                    segment.native_conversation_id.as_str(),
                )
            }
            None => (runtime_id, id),
        };
        let address = self.conversation_source_address(runtime_id, id)?;
        let runtime = self
            .resolve_runtime_address(&address.source_runtime_id)
            .configured_instance()?
            .clone();
        if runtime.type_id != RuntimeKind::Cohub {
            return Ok(None);
        }
        self.ensure_writer_reaped(runtime_id, id)?;
        if !self.runtime_execution_enabled(&runtime) {
            return Err(RuntimeError::invalid("此代理已停用，请先启用"));
        }
        let title = title.trim();
        if title.is_empty() {
            return Err(RuntimeError::rejected_input("会话名称", "会话名称不能为空"));
        }
        let read = self.prepare_cohub_summary(&runtime, id)?;
        Ok(Some(read.into_write(CohubChange::Rename(title.into()))))
    }

    pub(in crate::local) fn prepare_cohub_summary(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Result<CohubSummaryRead, RuntimeError> {
        let native_id = id
            .strip_prefix(&format!("{}:", runtime.id))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| RuntimeError::invalid_conversation_id(id, &runtime.id))?;
        let source = self.capture_cohub_source(runtime)?;
        let preparation = self.history_preparation(runtime, source.reader())?;
        Ok(CohubSummaryRead {
            source,
            preparation,
            id: id.into(),
            native_id: native_id.into(),
        })
    }

    pub(in crate::local) fn prepare_cohub_archive(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
        archived: bool,
    ) -> Result<CohubWrite, RuntimeError> {
        Ok(self
            .prepare_cohub_summary(runtime, id)?
            .into_write(CohubChange::Archive(archived)))
    }

    pub(in crate::local) fn finish_cohub_archive(
        &mut self,
        result: CohubWriteResult,
    ) -> Result<Result<(), RuntimeError>, RuntimeError> {
        let CohubWriteResult { source, id, write } = result;
        Ok(write?.and_then(|(summary, archived)| {
            self.install_cohub_summary(source, &id, summary, archived)
        }))
    }

    pub(crate) fn finish_cohub_rename(
        &mut self,
        result: CohubWriteResult,
    ) -> (ConversationRenameReceipt, Option<String>) {
        let CohubWriteResult { source, id, write } = result;
        let confirmed = match write {
            Ok(confirmed) => confirmed,
            Err(error) => {
                return (
                    ConversationRenameReceipt {
                        effect: rename_effect(error),
                        listing: ConversationListing::NotAttempted,
                    },
                    None,
                );
            }
        };
        let runtime_id = source.runtime_id().to_owned();
        let installed = confirmed.and_then(|(summary, archived)| {
            self.install_cohub_summary(source, &id, summary, archived)
        });
        let (listing, refresh) = match installed {
            Ok(()) => (ConversationListing::NotAttempted, Some(runtime_id)),
            Err(error) => (
                ConversationListing::Failed {
                    failure: crate::conversation_stage_failure("listing", error),
                },
                None,
            ),
        };
        (
            ConversationRenameReceipt {
                effect: ConversationRenameEffect::Applied,
                listing,
            },
            refresh,
        )
    }

    pub(in crate::local) fn install_cohub_summary(
        &mut self,
        source: runtime_source::RuntimeSourceKey,
        id: &str,
        mut summary: ConversationSummary,
        archived: bool,
    ) -> Result<(), RuntimeError> {
        if !source.is_current(self) {
            return Err(RuntimeError::invalid("Cohub 账号来源已改变，请刷新目录"));
        }
        self.observe_cohub_source(&source);
        let runtime = self
            .resolve_runtime_address(source.runtime_id())
            .configured_instance()?;
        let source = self.runtime_source_key(runtime)?;
        self.set_management_capabilities(&mut summary);
        self.reached.borrow_mut().remove(id);
        if archived {
            self.forget_indexed_conversation(source.runtime_id(), id);
        } else {
            self.remember_indexed_summary(source.clone(), summary.clone().into())?;
        }
        let mut archives = self.archived_listing.borrow_mut();
        if archived {
            let archive = archives
                .entry(source.runtime_id().to_owned())
                .or_insert_with(|| browsing::HistoryArchive {
                    source: source.clone(),
                    summaries: Vec::new(),
                });
            if archive.source != source {
                *archive = browsing::HistoryArchive {
                    source,
                    summaries: Vec::new(),
                };
            }
            archive.summaries.retain(|previous| previous.id != id);
            archive.summaries.push(summary.clone().into());
        } else if let Some(archive) = archives.get_mut(source.runtime_id()) {
            archive.summaries.retain(|previous| previous.id != id);
        }
        drop(archives);
        self.for_each_session(|core| {
            if let Some(projection) = &mut core.session.logical_projection
                && projection.link.segments.first().is_some_and(|segment| {
                    segment.native_conversation_id == id
                        && segment.runtime_instance_id == summary.runtime_id
                })
            {
                projection.origin.title = summary.title.clone();
            }
            if !core.session.presents(id) {
                return Ok(());
            }
            let title = summary.title.clone();
            match &mut core.session.active_state {
                ActiveState::History(history) if history.snapshot.conversation.id == id => {
                    history.snapshot.conversation.title = title;
                    history.revision = history.revision.saturating_add(1);
                    core.session.invalidate_history_cache_weight();
                }
                state => {
                    if let Some(live) = state.live_mut()
                        && let Some(snapshot) = live.snapshot()
                        && snapshot.conversation.id == id
                    {
                        let mut conversation = snapshot.conversation.clone();
                        conversation.title = title;
                        live.set_conversation(Retained::from_parts(
                            conversation,
                            DataRetention::default(),
                        ));
                        core.sync_projection()?;
                    }
                }
            }
            Ok(())
        })
    }
}

impl CohubSummaryRead {
    fn into_write(self, change: CohubChange) -> CohubWrite {
        let Self {
            source,
            preparation,
            native_id,
            id,
        } = self;
        CohubWrite {
            source,
            preparation,
            native_id,
            id,
            change,
        }
    }
}
